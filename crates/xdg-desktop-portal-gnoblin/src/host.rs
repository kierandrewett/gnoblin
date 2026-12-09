//! The privileged IPC connection: offers out, answers and settings observations in.
//!
//! The plan gives the portal one connection, "and it is the capability to capture and inject
//! input." The services role passes it when it starts the portal; a bus activation has none,
//! and then [`NoPlugin`] takes its place. This module is that
//! connection's whole life. One thread owns it ([`IpcLoop`]), because a [`Client`] is a
//! single reader: the answers to our prompts and the settings object's property diffs
//! arrive on the same socket, and two readers would split a frame stream.
//!
//! # Two channels, one reader
//!
//! A method that needs consent is a D-Bus handler, and the offer has to leave from the
//! thread that owns the client. So [`IpcHost`] is a handle: it sends the prompt to the loop
//! and waits for the offer's identity. That wait is microseconds (one round trip on a local
//! socket), and it is over before the handler starts waiting for the user's answer, which
//! is the long wait and happens on the handler's own future.
//!
//! The loop sleeps in `poll(2)` on its socket and on a wake descriptor that a handler pokes when it queues a command, so an
//! idle portal makes no system calls and a pending offer is served as soon as it is queued. Each pass drains every command
//! that has already arrived. Only work that found the portal's lock held is retried on a short clock
//! ([`READ_TIMEOUT`]), since letting go of the lock wakes nobody.
//!
//! # Why the provider's identity is a constant
//!
//! `gnoblin-authority` records who may answer a prompt and refuses any other answerer. Over
//! D-Bus that check is what stops one client answering another's dialogue; over the IPC the
//! request broker performs exactly the same check before a byte leaves the compositor
//! (`RequestBroker::answer` refuses a connection that does not own the request), and a
//! client of the IPC is never told which connection holds the slot. So the identity this
//! host reports is [`crate::consent::OFFERER`], documented where it is defined: the check
//! has already happened, and inventing a per-connection number would be a number that means
//! nothing.
//!
//! # The answer's encoding
//!
//! The prompt is offered here, so the question is this backend's and so is the answer's
//! shape: `allow` or `deny`. A provider that answers anything else, or declines the
//! request, refuses — an unreadable answer never consents.

use std::collections::{HashMap, VecDeque};
use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;

use futures_channel::{mpsc, oneshot};
use gnoblin_client::wire::{CastSource, CastStream, PortalRequest, VerifiedCaller};
use gnoblin_client::{Client, ClientError, Event, PortalOutcome, PortalTicket, Transport};
use gnoblin_model::{Fields, Filter, Observation, Value};
use gnoblin_types::{RequestId, Version};
use zeroize::Zeroizing;

use crate::backends::{ScreenshotError, Unavailable};
use crate::consent::{Host, OFFERER, Offer, Prompt, Refusal, SECRET_DERIVE};

use crate::log;
use crate::picture;

/// The slot consent prompts are offered to.
const SLOT: &str = crate::consent::PORTAL_UI;

/// The title a secret read is offered under. The services role answers without drawing it,
/// so it is what a provider that does draw would show.
const SECRET_TITLE: &str = "Application secret";

/// How long the loop waits before it looks again at work that found the portal's lock held, and the bound on a read made
/// after the socket was seen to hold bytes.
///
/// It is not a poll of the socket: an idle loop sleeps until the compositor sends something or a handler queues a command.
const READ_TIMEOUT: Duration = Duration::from_millis(20);

/// A one-byte poke from a handler to the loop's `poll(2)`: the handler queues its command and writes, the loop wakes, drains
/// the pokes and looks at the queue.
#[derive(Clone)]
struct Wake(Option<Arc<UnixStream>>);

impl Wake {
    /// The sending end, and the end the loop waits on.
    fn pair() -> (Wake, Option<UnixStream>) {
        let Ok((tx, rx)) = UnixStream::pair() else {
            log::warn!("a wake pair for the IPC loop could not be made; it will look at its queue on a clock");
            return (Wake(None), None);
        };
        // A full pair is a loop that has pokes to read already, so a poke never waits.
        if tx.set_nonblocking(true).is_err() || rx.set_nonblocking(true).is_err() {
            return (Wake(None), None);
        }
        (Wake(Some(Arc::new(tx))), Some(rx))
    }

    fn poke(&self) {
        if let Some(tx) = &self.0 {
            let _ = (&**tx).write(&[1]);
        }
    }
}

/// The loop that serves commands has ended.
struct LoopGone;

/// One thing the connection's thread has to do.
enum Command {
    /// Offer a prompt and answer with its identity.
    Offer {
        prompt: Prompt,
        timeout: Duration,
        reply: oneshot::Sender<Result<Offer, Refusal>>,
    },
    /// Offer a secret read to the `secret.derive` provider. `reply` says whether it was
    /// offered; `answer` then carries the provider's bytes, or nothing if it never came.
    OfferSecret {
        app_id: String,
        timeout: Duration,
        answer: oneshot::Sender<Option<Zeroizing<Vec<u8>>>>,
        reply: oneshot::Sender<Result<(), Refusal>>,
    },
    /// Withdraw an offer that can no longer be answered.
    Decline(RequestId),
    /// Ask the compositor for one still picture of the screen and answer with its PNG bytes.
    Capture {
        reply: oneshot::Sender<Result<Vec<u8>, ScreenshotError>>,
    },
    /// Make one consent call of the compositor, and answer with what it said.
    Consent {
        call: ConsentCall,
        reply: oneshot::Sender<Result<ConsentAnswer, Unavailable>>,
    },
}

/// One call the portal makes of the compositor about the user's answer. The compositor enforces
/// the answer; the portal only reports it and asks for what it unlocks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConsentCall {
    /// The user approved a remote desktop session for these device types.
    RemoteGrant {
        /// The portal's session handle, which the compositor holds the answer under.
        session: String,
        /// The RemoteDesktop portal's device mask: 1 keyboard, 2 pointer, 4 touch screen.
        devices: u32,
    },
    /// The user refused a remote desktop session.
    RemoteRefuse {
        /// The portal's session handle.
        session: String,
    },
    /// Open the EIS socket of an approved remote desktop session.
    RemoteConnect {
        /// The portal's session handle.
        session: String,
    },
    /// A remote desktop session ended.
    RemoteEnd {
        /// The portal's session handle.
        session: String,
    },
    /// The user approved a screen cast of one source, an output or a View.
    CastGrant {
        /// The portal's session handle.
        session: String,
        /// What the user approved.
        source: CastSource,
    },
    /// Start the stream of an approved screen cast.
    CastStart {
        /// The portal's session handle.
        session: String,
    },
    /// A screen cast session ended.
    CastEnd {
        /// The portal's session handle.
        session: String,
    },
}

/// What the compositor answered a [`ConsentCall`] with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConsentAnswer {
    /// It did what was asked and has nothing to report.
    Done,
    /// The path of the one-shot EIS socket of an approved remote desktop session.
    Socket(String),
    /// The stream it started for an approved screen cast.
    Stream(CastStream),
}

/// The `portal.ui` host, as a handler sees it.
#[derive(Clone)]
pub struct IpcHost {
    commands: mpsc::UnboundedSender<Command>,
    wake: Wake,
}

impl std::fmt::Debug for IpcHost {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("IpcHost")
    }
}

impl IpcHost {
    /// The handle half of a connection, and the loop that must be started with the other.
    ///
    /// The two are made together so a handle can never exist without a loop: an offer sent
    /// into a channel nobody reads is a handler that waits for ever, which is the failure
    /// this shape removes.
    #[must_use]
    pub fn pair<T: Transport>(client: Client<T>) -> (IpcHost, IpcLoop<T>) {
        let (commands, queue) = mpsc::unbounded();
        let (wake, wake_rx) = Wake::pair();
        (
            IpcHost {
                commands,
                wake: wake.clone(),
            },
            IpcLoop {
                client,
                queue,
                wake_rx,
                _wake_tx: wake,
                pending: HashMap::new(),
                next_request: 0,
                secrets: HashMap::new(),
                deferred: VecDeque::new(),
            },
        )
    }

    /// Queue a command for the loop and wake it from its sleep. `LoopGone` when the loop has ended.
    fn send(&self, command: Command) -> Result<(), LoopGone> {
        self.commands.unbounded_send(command).map_err(|_| LoopGone)?;
        self.wake.poke();
        Ok(())
    }

    /// One still picture of the screen, as the PNG bytes the compositor sent. The loop's
    /// client makes the call, so the connection is still read by one thread.
    ///
    /// # Errors
    ///
    /// A refusal the session gave by name, or a capture that never got an answer.
    pub fn capture_screen(&self) -> Result<Vec<u8>, ScreenshotError> {
        let (reply, answer) = oneshot::channel();
        if self.send(Command::Capture { reply }).is_err() {
            return Err(capture_closed());
        }
        match futures_lite::future::block_on(answer) {
            Ok(outcome) => outcome,
            Err(_) => Err(capture_closed()),
        }
    }

    /// Tell the compositor what the user answered, or ask it to act on an answer, and wait for
    /// its reply. The loop's client makes the call, so the connection is still read by one thread.
    ///
    /// # Errors
    ///
    /// The compositor's refusal, with its code, or a connection that closed before the answer.
    pub fn consent(&self, call: ConsentCall) -> Result<ConsentAnswer, Unavailable> {
        let (reply, answer) = oneshot::channel();
        if self.send(Command::Consent { call, reply }).is_err() {
            return Err(consent_closed());
        }
        futures_lite::future::block_on(answer).unwrap_or_else(|_| Err(consent_closed()))
    }
}

impl Host for IpcHost {
    fn offer(&mut self, prompt: &Prompt, timeout: Duration) -> Result<Offer, Refusal> {
        let (reply, offered) = oneshot::channel();
        let command = Command::Offer {
            prompt: prompt.clone(),
            timeout,
            reply,
        };
        if self.send(command).is_err() {
            // The loop is gone, which means the connection is: nothing will ever draw a
            // prompt, so this is the same answer as a slot nobody claims.
            return Err(Refusal::NoProvider { slot: SLOT });
        }
        match futures_lite::future::block_on(offered) {
            Ok(offer) => offer,
            Err(_) => Err(Refusal::NoProvider { slot: SLOT }),
        }
    }

    fn withdraw(&mut self, request: RequestId) {
        // The loop owns the connection, so the decline goes through the same queue as an
        // offer. A queued decline for a request the provider already answered is refused
        // by the compositor and logged there; the guard has already released the caller, so
        // nothing waits on it.
        let _ = self.send(Command::Decline(request));
    }

    fn offer_secret(
        &mut self,
        app_id: &str,
        timeout: Duration,
    ) -> Result<oneshot::Receiver<Option<Zeroizing<Vec<u8>>>>, Refusal> {
        let (answer, received) = oneshot::channel();
        let (reply, offered) = oneshot::channel();
        let command = Command::OfferSecret {
            app_id: app_id.to_owned(),
            timeout,
            answer,
            reply,
        };
        if self.send(command).is_err() {
            return Err(Refusal::NoProvider { slot: SECRET_DERIVE });
        }
        match futures_lite::future::block_on(offered) {
            Ok(Ok(())) => Ok(received),
            Ok(Err(refusal)) => Err(refusal),
            Err(_) => Err(Refusal::NoProvider { slot: SECRET_DERIVE }),
        }
    }
}

/// The host of a session with no compositor IPC: no plugin can draw a prompt.
///
/// Every offer is refused before it is made, naming `portal.ui` as the missing slot, which
/// is the same answer [`IpcHost`] gives once its connection has gone. The portal
/// still serves what needs no prompt, such as `Settings`, and refuses what does.
#[derive(Debug, Default)]
pub struct NoPlugin;

impl Host for NoPlugin {
    fn offer(&mut self, _prompt: &Prompt, _timeout: Duration) -> Result<Offer, Refusal> {
        Err(Refusal::NoProvider { slot: SLOT })
    }

    fn withdraw(&mut self, _request: RequestId) {}

    fn offer_secret(
        &mut self,
        _app_id: &str,
        _timeout: Duration,
    ) -> Result<oneshot::Receiver<Option<Zeroizing<Vec<u8>>>>, Refusal> {
        Err(Refusal::NoProvider { slot: SECRET_DERIVE })
    }
}

/// Build the `portal.ui` request that carries one consent prompt.
///
/// The compositor's consent screen takes the caller as a verified identity, so the app id
/// goes as the caller's label. This process does not know the caller's pid, so it goes as
/// zero; the compositor resolves the caller from the bus itself. The interface is the
/// portal interface name without its `org.freedesktop.impl.portal.` prefix, which is the
/// form the compositor parses. A prompt about one window names it in the `window` option: the compositor words
/// the question with that window's own title and records that the user was asked about it.
fn portal_request(prompt: &Prompt, timeout: Duration) -> PortalRequest {
    let mut options = Fields::new();
    if let Some(window) = prompt.window {
        options.insert(
            gnoblin_client::wire::PORTAL_OPTION_WINDOW.to_owned(),
            Value::Uint(window),
        );
    }
    PortalRequest {
        interface: prompt.interface.as_str().to_owned(),
        caller: VerifiedCaller::new(0, prompt.app_id.clone()),
        prompt: format!("{}\n\n{}", prompt.title, prompt.message),
        timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
        options,
        parent_window: prompt.parent_window.clone().unwrap_or_default(),
    }
}

/// The thread that owns the connection.
pub struct IpcLoop<T: Transport> {
    client: Client<T>,
    queue: mpsc::UnboundedReceiver<Command>,
    /// The end the handlers poke when they queue a command, which the loop sleeps on beside the socket. `None` when the
    /// socket pair could not be made, and the loop then looks at its queue every [`READ_TIMEOUT`].
    wake_rx: Option<UnixStream>,
    /// The loop holds a sender too, so the other end of the pair never reads as hung up while the loop runs.
    _wake_tx: Wake,
    /// The compositor's ticket for each prompt still awaiting an answer, and the request the guard knows it by.
    pending: HashMap<PortalTicket, RequestId>,
    /// The last request number this loop handed out.
    next_request: u64,
    /// Where each offered secret read delivers its answer, keyed by the request the
    /// compositor gave it. Only the offering connection receives the answer.
    secrets: HashMap<RequestId, oneshot::Sender<Option<Zeroizing<Vec<u8>>>>>,
    /// What this thread has read and not yet applied to the portal's state. See [`Deferred`].
    deferred: VecDeque<Deferred>,
}

/// Work for the portal's state that this thread read from the compositor.
///
/// The state is behind a lock a D-Bus handler holds while it offers a prompt, and the offer
/// is sent by this thread. So this thread never waits for that lock: it queues what it read,
/// and applies the queue at the end of each pass, when the lock is free.
enum Deferred {
    /// A change in the compositor's object graph, for the settings object.
    Observation(gnoblin_model::Observation),
    /// The user's answer to a prompt this connection offered.
    Answer {
        request: RequestId,
        answer: Option<Vec<u8>>,
    },
}

impl<T: Transport> std::fmt::Debug for IpcLoop<T> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("IpcLoop")
            .field("version", &self.client.version())
            .finish_non_exhaustive()
    }
}

impl<T: Transport> IpcLoop<T> {
    /// Make one consent call of the compositor. The loop's client makes it, so the connection
    /// is still read by one thread.
    fn consent(&mut self, call: ConsentCall) -> Result<ConsentAnswer, Unavailable> {
        let client = &mut self.client;
        match call {
            ConsentCall::RemoteGrant { session, devices } => {
                client.remote_grant(&session, devices).map(|()| ConsentAnswer::Done)
            }
            ConsentCall::RemoteRefuse { session } => client.remote_refuse(&session).map(|()| ConsentAnswer::Done),
            ConsentCall::RemoteConnect { session } => client.remote_connect(&session).map(ConsentAnswer::Socket),
            ConsentCall::RemoteEnd { session } => client.remote_end(&session).map(|()| ConsentAnswer::Done),
            ConsentCall::CastGrant { session, source } => {
                client.cast_grant(&session, source).map(|()| ConsentAnswer::Done)
            }
            ConsentCall::CastStart { session } => client.cast_start(&session).map(ConsentAnswer::Stream),
            ConsentCall::CastEnd { session } => client.cast_end(&session).map(|()| ConsentAnswer::Done),
        }
        .map_err(consent_failure)
    }

    /// The negotiated IPC version.
    #[must_use]
    pub fn version(&self) -> Version {
        self.client.version()
    }

    /// Serve the connection until it ends.
    ///
    /// `answer` is how the loop reaches the guard: the portal's handlers and this loop share
    /// one state, and a delivered answer or a settings diff is applied on the loop's thread
    /// rather than from a handler that is already waiting on something else.
    pub fn run(mut self, portal: crate::iface::Portal) {
        // A read is made only when the socket has bytes, so the timeout bounds the rest of a frame, and the wait inside
        // `next_event` for a reply to a ticket that no event follows: the loop then looks at the outcome that was stashed.
        if let Err(error) = self.client.set_read_timeout(Some(READ_TIMEOUT)) {
            log::warn!(%error, "the IPC socket has no read timeout; offers will wait for an event");
        }
        // The settings object exists before the portal connects, so the values the session started with are in the
        // snapshot the subscription starts from and in no later event. They are applied as the objects' openings,
        // through the same queue as every event, so the first pass publishes them.
        match self.client.subscribe(Filter::All) {
            Ok(snapshot) => {
                for view in snapshot.objects() {
                    self.deferred.push_back(Deferred::Observation(Observation::Opened {
                        view: view.clone(),
                        revision: snapshot.revision(),
                    }));
                }
            }
            // Without a subscription the settings interface publishes nothing, which is
            // visible and correct; the answers still work, so the loop continues.
            Err(error) => log::warn!(%error, "the portal cannot subscribe to the object graph"),
        }
        loop {
            while let Ok(command) = self.queue.try_recv() {
                match command {
                    Command::Offer {
                        prompt,
                        timeout,
                        reply: sender,
                    } => {
                        let request = self.mint_request();
                        let answered = match self.client.portal_ui(&portal_request(&prompt, timeout)) {
                            Ok(ticket) => {
                                self.pending.insert(ticket, request);
                                Ok(Offer {
                                    request,
                                    provider: OFFERER,
                                })
                            }
                            Err(ClientError::Refused { code, message, .. })
                                if code == gnoblin_client::code::NO_PROVIDER =>
                            {
                                // The compositor knows who provides the slot; a slot
                                // nobody provides is refused here rather than turned into a
                                // wait for a deadline that ends as "the app was cancelled".
                                log::warn!(%message, slot = SLOT, "nobody claims the consent slot");
                                Err(Refusal::NoProvider { slot: SLOT })
                            }
                            Err(error) => {
                                log::warn!(%error, "a consent prompt could not be offered");
                                Err(Refusal::NoProvider { slot: SLOT })
                            }
                        };
                        let _ = sender.send(answered);
                    }
                    Command::OfferSecret {
                        app_id,
                        timeout,
                        answer,
                        reply,
                    } => {
                        let offered = self.client.offer(
                            SECRET_DERIVE,
                            SECRET_TITLE,
                            &format!("{app_id} asks for its secret."),
                            app_id.as_bytes(),
                            timeout,
                        );
                        match offered {
                            Ok(request) => {
                                self.secrets.insert(request, answer);
                                let _ = reply.send(Ok(()));
                            }
                            Err(ClientError::Refused { code, message, .. })
                                if code == gnoblin_client::code::NO_PROVIDER =>
                            {
                                // Nobody claims the internal slot, so the read is refused here
                                // rather than left to wait for a deadline.
                                log::warn!(%message, slot = SECRET_DERIVE, "nobody claims the secret slot");
                                let _ = reply.send(Err(Refusal::NoProvider { slot: SECRET_DERIVE }));
                            }
                            Err(error) => {
                                log::warn!(%error, "a secret read could not be offered");
                                let _ = reply.send(Err(Refusal::NoProvider { slot: SECRET_DERIVE }));
                            }
                        }
                    }
                    Command::Decline(request) => {
                        let held = self
                            .pending
                            .iter()
                            .find(|(_, held)| **held == request)
                            .map(|(ticket, _)| *ticket);
                        if let Some(ticket) = held {
                            self.pending.remove(&ticket);
                            if let Err(error) = self.client.portal_cancel(ticket) {
                                log::debug!(%error, request = request.get(), "an abandoned prompt was already over");
                            }
                        }
                    }
                    Command::Capture { reply } => {
                        let _ = reply.send(capture_outcome(self.client.capture_screen()));
                    }
                    Command::Consent { call, reply } => {
                        let _ = reply.send(self.consent(call));
                    }
                }
            }
            match self.next_event_when_ready() {
                Ok(Event::Model(observation)) => {
                    self.deferred.push_back(Deferred::Observation(observation));
                }
                Ok(Event::RequestAnswered { request, answer }) => {
                    // Only the connection that offered a request receives its answer. A
                    // portal.ui prompt settles through its ticket, so its answer is not in
                    // `secrets` and is dropped here.
                    if let Some(answer_to) = self.secrets.remove(&request) {
                        let value = if answer.is_empty() { None } else { Some(answer) };
                        let _ = answer_to.send(value);
                    }
                }
                Ok(Event::RequestFinished { request, .. }) => {
                    // Dropping the sender tells a read still waiting that it ended without an
                    // answer, which the caller turns into a refusal. An answered read was
                    // already removed, so this does nothing for it.
                    self.secrets.remove(&request);
                }
                // The portal never attaches to the tree, so the lock node's changes never reach it.
                Ok(Event::Lock(_)) => {}
                Ok(Event::RequestOffered { .. }) => {
                    // A request this connection could claim is not its business: the portal
                    // offers, it does not draw.
                }
                Err(ClientError::Idle) => {}
                Err(error) => {
                    log::info!(%error, "the IPC connection ended; the portal serves D-Bus only from here");
                    return;
                }
            }
            self.settle_outcomes();
            self.apply_deferred(&portal);
        }
    }

    /// Apply the queued work to the portal's state, in order, for as long as the lock is free.
    ///
    /// The lock is only ever *tried*. A handler holds it across a consent offer, and the offer
    /// is sent by this thread, so a thread that waited for the lock could wait for ever on a
    /// handler that is waiting for it. Work that finds the lock held stays queued, in order,
    /// and this pass ends: the next one runs after the loop has served the offer, which is
    /// what makes the handler let go.
    ///
    /// An answer's request is one this connection offered, so a failure to apply it is a
    /// request that already expired or one the guard never offered; both are logged and
    /// neither wakes anything.
    fn apply_deferred(&mut self, portal: &crate::iface::Portal) {
        while let Some(work) = self.deferred.pop_front() {
            match work {
                Deferred::Observation(observation) => {
                    let Some(changes) = portal.try_apply(&observation) else {
                        self.deferred.push_front(Deferred::Observation(observation));
                        return;
                    };
                    futures_lite::future::block_on(portal.announce(changes));
                }
                Deferred::Answer { request, answer } => {
                    let Some(mut shared) = portal.try_lock() else {
                        self.deferred.push_front(Deferred::Answer { request, answer });
                        return;
                    };
                    let now = shared.now();
                    let outcome = shared.guard.answer(now, request, answer.as_deref());
                    drop(shared);
                    match outcome {
                        Ok(outcome) => {
                            log::info!(request = request.get(), ?outcome, "a consent answer arrived")
                        }
                        Err(error) => {
                            log::debug!(%error, request = request.get(), "an answer arrived for no prompt")
                        }
                    }
                }
            }
        }
    }

    /// The next event, or [`ClientError::Idle`] after the loop slept and was woken for something else.
    ///
    /// A read is made only when it will return at once: the socket holds bytes or the compositor hung up. Otherwise the
    /// thread sleeps in `poll(2)` on the socket and the wake descriptor until either has something, so an idle portal makes
    /// no system calls. A transport with no descriptor to wait on says it always has input and keeps the timed read.
    fn next_event_when_ready(&mut self) -> Result<Event, ClientError> {
        if self.client.has_input() {
            return self.client.next_event();
        }
        self.sleep();
        Err(ClientError::Idle)
    }

    /// Sleep until the compositor sends something, a handler queues a command, or, when applied work is waiting for the portal's
    /// lock, [`READ_TIMEOUT`] has passed.
    fn sleep(&mut self) {
        // Work that found the lock held is retried on a short clock, because letting go of the lock wakes nobody. With
        // none waiting the thread sleeps for good.
        let timeout = if self.deferred.is_empty() && self.wake_rx.is_some() {
            Duration::MAX
        } else {
            READ_TIMEOUT
        };
        let mut fds = Vec::with_capacity(2);
        fds.extend(self.client.wait_fd());
        fds.extend(self.wake_rx.as_ref().map(std::os::fd::AsFd::as_fd));
        if fds.is_empty() {
            std::thread::sleep(timeout);
            return;
        }
        if let Err(error) = gnoblin_client::wait_readable(&fds, timeout) {
            log::warn!(%error, "waiting for the IPC socket failed; the loop sleeps a moment instead");
            std::thread::sleep(READ_TIMEOUT);
        }
        // Everything queued so far is looked at on the next pass, so the poke that announced it is spent.
        if let Some(wake) = &mut self.wake_rx {
            let mut spent = [0_u8; 64];
            while wake.read(&mut spent).is_ok_and(|read| read > 0) {}
        }
    }

    /// Mint the identity the guard keys a prompt by. The compositor's ticket is its own
    /// handle and not a request id, so this loop numbers the prompts it offers.
    fn mint_request(&mut self) -> RequestId {
        self.next_request += 1;
        RequestId::new(self.next_request)
    }

    /// Queue every portal outcome that has settled since the last pass.
    ///
    /// A `Handled` outcome is an allow and a `Declined` one a deny. A cancelled or failed
    /// prompt has no answer, so the guard releases its caller as it does for a request that
    /// finished without one. The answer is queued, not applied: see [`Deferred`].
    fn settle_outcomes(&mut self) {
        let tickets: Vec<PortalTicket> = self.pending.keys().copied().collect();
        for ticket in tickets {
            let Some(outcome) = self.client.take_portal_outcome(ticket) else {
                continue;
            };
            let Some(request) = self.pending.remove(&ticket) else {
                continue;
            };
            let answer = match outcome {
                Ok(PortalOutcome::Handled(_)) => Some(b"allow".to_vec()),
                Ok(PortalOutcome::Declined) => Some(b"deny".to_vec()),
                Ok(PortalOutcome::Cancelled(reason)) => {
                    log::debug!(%reason, request = request.get(), "a consent prompt was cancelled");
                    None
                }
                Ok(PortalOutcome::Error(reason)) => {
                    log::warn!(%reason, request = request.get(), "a consent prompt failed");
                    None
                }
                Err(error) => {
                    log::warn!(%error, request = request.get(), "a consent outcome could not be read");
                    None
                }
            };
            self.deferred.push_back(Deferred::Answer { request, answer });
        }
    }
}

/// What `capture.screen` comes to for the portal: the PNG bytes, a refusal the session gave
/// by name, or a capture the compositor never answered.
fn capture_outcome(result: Result<Vec<u8>, ClientError>) -> Result<Vec<u8>, ScreenshotError> {
    match result {
        Ok(png) => Ok(png),
        Err(ClientError::Refused { code, message, .. }) => {
            Err(ScreenshotError::Refused(picture::refusal(&code, &message)))
        }
        Err(error) => Err(ScreenshotError::Unavailable(Unavailable {
            reason: format!("the compositor did not answer the capture: {error}"),
        })),
    }
}

/// The refusal for a capture whose connection closed before it was answered.
fn capture_closed() -> ScreenshotError {
    ScreenshotError::Unavailable(Unavailable {
        reason: "the compositor connection closed before the capture was answered".to_owned(),
    })
}

/// What a consent call the compositor refused, or never answered, comes to for the portal: the
/// reason, with the compositor's code in it so a log says which rule held.
fn consent_failure(error: ClientError) -> Unavailable {
    match error {
        ClientError::Refused { code, message, .. } => {
            Unavailable::refused(format!("the compositor refused the request ({code}): {message}"))
        }
        other => Unavailable::refused(format!("the compositor did not answer: {other}")),
    }
}

/// The refusal for a consent call whose connection closed before it was answered.
fn consent_closed() -> Unavailable {
    Unavailable::refused("the compositor connection closed before the request was answered")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consent::{Interface, PortalCapability};

    fn prompt(interface: Interface, capability: PortalCapability) -> Prompt {
        Prompt {
            capability,
            interface,
            app_id: "org.example.App".to_owned(),
            parent_window: None,
            window: None,
            title: "App wants to share your screen".to_owned(),
            message: "Share?".to_owned(),
        }
    }

    // The compositor parses the bare interface name. A full D-Bus name here is refused as
    // unknown, and a screenshot sent as ScreenCast asks the wrong question.
    #[test]
    fn screenshot_prompt_names_its_own_interface() {
        let request = portal_request(
            &prompt(Interface::Screenshot, PortalCapability::Capture),
            Duration::from_secs(1),
        );
        assert_eq!(request.interface, "Screenshot");
    }

    #[test]
    fn every_prompt_sends_a_bare_interface_name() {
        for interface in [
            Interface::ScreenCast,
            Interface::Screenshot,
            Interface::RemoteDesktop,
            Interface::InputCapture,
            Interface::GlobalShortcuts,
            Interface::Inhibit,
            Interface::Secret,
        ] {
            let request = portal_request(&prompt(interface, PortalCapability::Capture), Duration::from_secs(1));
            assert_eq!(request.interface, interface.as_str());
            assert!(!request.interface.contains('.'), "{}", request.interface);
        }
    }

    // A compositor refusal is a named refusal the portal answers as response 2: never a
    // picture, and never a wait for one.
    #[test]
    fn a_locked_capture_is_refused_by_name() {
        let refused = ClientError::Refused {
            member: "capture-screen".to_owned(),
            code: gnoblin_client::code::CAPTURE_LOCKED.to_owned(),
            message: "the session is locked".to_owned(),
        };
        match capture_outcome(Err(refused)) {
            Err(ScreenshotError::Refused(reason)) => assert!(reason.reason.contains("locked"), "{reason}"),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn a_picture_passes_through_unchanged() {
        let bytes = vec![0x89, b'P', b'N', b'G'];
        assert_eq!(capture_outcome(Ok(bytes.clone())).unwrap(), bytes);
    }

    #[test]
    fn a_dropped_connection_is_unavailable_not_a_refusal() {
        assert!(matches!(
            capture_outcome(Err(ClientError::Disconnected)),
            Err(ScreenshotError::Unavailable(_))
        ));
    }
}
