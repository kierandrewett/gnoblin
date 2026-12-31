//! The connection every service offers through, and the seam a linked agent serves from.
//!
//! The services role adopts one privileged connection, and every agent it serves (polkit,
//! GeoClue, ScreenSaver, and any agent a build links in) offers its requests over that same
//! connection. [`Host`] is that connection behind a lock, and [`LinkedAgent`] is what the
//! role asks of an agent it starts.

use std::io;
use std::ops::{Deref, DerefMut};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use rustix::event::{EventfdFlags, PollFd, PollFlags, eventfd, poll};

use gnoblin_client::unix::UnixTransport;
use gnoblin_client::{Client, ClientError};

use gnoblin_model::{
    Fields, Filter, Observation, OperationId, OperationOutcome, RequestId, RequestOutcome, Snapshot, Tick, TypeKey,
};
use gnoblin_types::ObjectId;

use crate::agent::{Offerer, Proposition, Refusal};

use crate::log;

/// The offerer the agents share: one privileged connection, one frame stream.
///
/// The trait the agents use takes `&mut self`, which is why the connection is behind a
/// lock: the traits are the agents' seam and their signatures are not this crate's to
/// change, and one connection is what keeps an offer and its answer on the same socket.
#[derive(Clone, Debug)]
pub struct Host {
    client: Arc<Mutex<Client<UnixTransport>>>,
    deadline: Duration,
    /// The compositor's `session` object, once [`Host::session_object`] found it.
    session: Arc<OnceLock<ObjectId>>,
    /// What [`Host::wait_input`] sleeps on besides the socket.
    waking: Arc<Waking>,
}

/// What lets the pump sleep without a clock: a second handle on the connection's socket, which it can wait on without the
/// lock, and a descriptor that a call made by another thread signals when it left events in the connection's queue. Such a
/// call reads the socket for its own reply and queues the events that arrive on the way, so the socket says nothing about
/// them any more.
#[derive(Debug)]
struct Waking {
    socket: Option<OwnedFd>,
    queued: Option<OwnedFd>,
}

impl Waking {
    fn of(client: &Client<UnixTransport>) -> Waking {
        Waking {
            socket: client.wait_fd().and_then(|fd| fd.try_clone_to_owned().ok()),
            queued: eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).ok(),
        }
    }

    fn signal(&self) {
        if let Some(queued) = &self.queued {
            let _ = rustix::io::write(queued, &1_u64.to_ne_bytes());
        }
    }

    fn settle(&self) {
        if let Some(queued) = &self.queued {
            let mut counter = [0_u8; 8];
            let _ = rustix::io::read(queued, &mut counter);
        }
    }
}

/// The connection, locked. When it is let go with an event still queued for the pump, the pump is woken.
struct Connection<'a> {
    client: MutexGuard<'a, Client<UnixTransport>>,
    waking: &'a Waking,
    /// The pump's own lock: it takes the events, so it has no one to wake.
    pump: bool,
}

impl Deref for Connection<'_> {
    type Target = Client<UnixTransport>;

    fn deref(&self) -> &Self::Target {
        &self.client
    }
}

impl DerefMut for Connection<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.client
    }
}

impl Drop for Connection<'_> {
    fn drop(&mut self) {
        if !self.pump && self.client.has_input() {
            self.waking.signal();
        }
    }
}

/// How [`Host::wait_input`] ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Waited {
    /// The connection has something to read, or an event is queued.
    Input,
    /// The descriptor the caller gave for stopping became readable.
    Stop,
}

impl Host {
    /// A host that offers over `client`.
    pub fn new(client: Client<UnixTransport>, deadline: Duration) -> Host {
        let waking = Arc::new(Waking::of(&client));
        Host {
            client: Arc::new(Mutex::new(client)),
            deadline,
            session: Arc::new(OnceLock::new()),
            waking,
        }
    }

    /// The connection, with a poisoned lock recovered rather than propagated.
    fn lock(&self) -> Connection<'_> {
        Connection {
            client: self.client.lock().unwrap_or_else(PoisonError::into_inner),
            waking: &self.waking,
            pump: false,
        }
    }

    /// Sleeps until [`Host::next_event`] has something to deliver, or `stop` is readable: no timer, no wakeups while the
    /// compositor says nothing. The wait holds no lock, so the agents' calls go on while it sleeps.
    ///
    /// # Errors
    ///
    /// The kernel refused the wait.
    pub fn wait_input(&self, stop: &impl AsFd) -> io::Result<Waited> {
        let (Some(socket), Some(queued)) = (&self.waking.socket, &self.waking.queued) else {
            // A transport with no descriptor to wait on: look again after a moment.
            std::thread::sleep(Duration::from_millis(100));
            return Ok(Waited::Input);
        };
        loop {
            // Settled before the queue is looked at, so a call that queues an event after the look signals the wait below.
            self.waking.settle();
            if self.client.lock().unwrap_or_else(PoisonError::into_inner).has_input() {
                return Ok(Waited::Input);
            }
            let mut fds = [
                PollFd::new(socket, PollFlags::IN),
                PollFd::new(queued, PollFlags::IN),
                PollFd::new(stop, PollFlags::IN),
            ];
            match poll(&mut fds, None) {
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(error) => return Err(error.into()),
            }
            if fds[2].revents().intersects(PollFlags::IN | PollFlags::HUP) {
                return Ok(Waited::Stop);
            }
            if !fds[0].revents().is_empty() {
                return Ok(Waited::Input);
            }
        }
    }

    /// Give the connection the pump's read deadline, so an idle read is "nothing yet".
    pub fn set_read_timeout(&self, timeout: Option<Duration>) {
        let _ = self.lock().set_read_timeout(timeout);
    }

    /// The next event the connection delivered.
    pub fn next_event(&self) -> Result<gnoblin_client::Event, ClientError> {
        let mut pump = self.lock();
        pump.pump = true;
        pump.next_event()
    }

    /// A snapshot of the compositor's objects, which the screensaver service reads.
    pub fn snapshot(&self) -> Result<Snapshot, ClientError> {
        self.lock().subscribe(Filter::All)
    }

    /// Attach to the tree as an observer and read the lock node, so [`Host::lock_state`] answers and
    /// [`gnoblin_client::Event::Lock`] follows every change.
    pub fn watch_lock(&self) -> Result<gnoblin_client::SessionLock, ClientError> {
        self.lock().watch_lock()
    }

    /// The lock node's state as of the last event the pump read, or `None` before [`Host::watch_lock`].
    pub fn lock_state(&self) -> Option<gnoblin_client::SessionLock> {
        self.lock().lock_state()
    }

    /// Take the session lock. The confirmation is the lock node reaching `locked`; see
    /// [`gnoblin_client::Client::lock_session`].
    pub fn lock_session(&self) -> Result<(), ClientError> {
        self.lock().lock_session()
    }

    /// The configuration the compositor has accepted this session, with its revision, or `None`
    /// while it has accepted none. The document is the JSON the compositor evaluated.
    pub fn configuration(&self) -> Result<Option<(u64, Vec<u8>)>, ClientError> {
        self.lock().configuration()
    }

    /// Calls a declared method on an object and waits for the operation's outcome.
    pub fn call_operation(&self, object: ObjectId, method: &str) -> Result<OperationOutcome, ClientError> {
        self.call_operation_with(object, method, &Fields::new())
    }

    /// Calls a declared method with `arguments` and waits for the operation's outcome.
    pub fn call_operation_with(
        &self,
        object: ObjectId,
        method: &str,
        arguments: &Fields,
    ) -> Result<OperationOutcome, ClientError> {
        let mut client = self.lock();
        let operation = client.call(object, method, arguments)?;
        client.await_operation(operation)
    }

    /// Calls a declared method with `arguments` and returns its operation without waiting: the completion arrives through
    /// [`Host::next_event`] as an [`Observation::Finished`], once a subscription covers the object.
    pub fn call(&self, object: ObjectId, method: &str, arguments: &Fields) -> Result<OperationId, ClientError> {
        self.lock()
            .call(object, method, arguments)
            .map(|operation| operation.id())
    }

    /// The compositor's `session` object. The first call finds it with a subscription to the whole graph, which stays: it is
    /// what brings the completions of the calls made on the object to [`Host::next_event`]. `None` when the compositor
    /// publishes no session object, or the connection failed.
    pub fn session_object(&self) -> Option<ObjectId> {
        if let Some(session) = self.session.get() {
            return Some(*session);
        }
        let snapshot = match self.snapshot() {
            Ok(snapshot) => snapshot,
            Err(error) => {
                log::warn!(area = "services", %error, "cannot read the compositor's session object");
                return None;
            }
        };
        let session = snapshot
            .objects()
            .iter()
            .find(|view| view.ty() == &TypeKey::gnoblin("session"))?
            .id();
        Some(*self.session.get_or_init(|| session))
    }

    /// Claim a request this role was offered, so it can end it.
    pub fn claim(&self, request: RequestId) {
        if let Err(error) = self.lock().claim(request) {
            log::warn!(area = "services", %error, request = request.get(), "cannot claim an offer");
        }
    }

    /// Decline a request this role claimed: it draws nothing, so it cannot answer.
    pub fn decline(&self, request: RequestId) {
        if let Err(error) = self.lock().decline(request) {
            log::warn!(area = "services", %error, request = request.get(), "cannot decline an offer");
        }
    }

    /// Answer a request this role claimed, with the bytes its slot calls for. The bytes may be a
    /// secret, so nothing here logs them.
    pub fn answer(&self, request: RequestId, answer: &[u8]) {
        if let Err(error) = self.lock().answer(request, answer) {
            log::warn!(area = "services", %error, request = request.get(), "cannot answer an offer");
        }
    }

    /// Offer one request on `slot` to whoever provides it. `subject` is carried to the
    /// provider unread; see [`Proposition::subject`].
    pub fn offer(
        &self,
        slot: &str,
        title: &str,
        message: &str,
        subject: &[u8],
        deadline: Tick,
    ) -> Result<RequestId, OfferFailure> {
        // The agent's deadline is what it told the compositor to enforce; the role's own
        // default is the floor, because an agent with no deadline of its own must still
        // get one.
        let timeout = Duration::from_millis(deadline.get()).max(self.deadline);
        match self.lock().offer(slot, title, message, subject, timeout) {
            Ok(request) => Ok(request),
            Err(ClientError::Refused { code, message, .. }) if code == gnoblin_client::code::NO_PROVIDER => {
                Err(OfferFailure::NoProvider { reason: message })
            }
            Err(error) => Err(OfferFailure::Refused {
                reason: error.to_string(),
            }),
        }
    }
}

/// Why an offer could not be made.
#[derive(Debug)]
pub enum OfferFailure {
    /// Nothing provides the slot.
    NoProvider {
        /// What the compositor said, which names the slot.
        reason: String,
    },
    /// The connection refused or failed.
    Refused {
        /// What went wrong.
        reason: String,
    },
}

impl Offerer for Host {
    fn offer(&mut self, proposition: &Proposition, deadline: Tick) -> Result<RequestId, Refusal> {
        // A polkit request has no title of its own: the action id is the one name polkitd
        // gives it, and the message is the sentence it wants shown.
        let title = proposition.request.action_id.clone();
        match Host::offer(
            self,
            proposition.slot.name(),
            &title,
            &proposition.request.message,
            &proposition.subject,
            deadline,
        ) {
            Ok(request) => Ok(request),
            Err(OfferFailure::NoProvider { reason }) => Err(Refusal::NoProvider {
                slot: proposition.slot,
                reason,
            }),
            Err(OfferFailure::Refused { reason }) => Err(Refusal::Connection { reason }),
        }
    }

    fn withdraw(&mut self, request: RequestId) {
        // The offerer's own decline is how the compositor learns nobody wants the request any more: it closes the
        // dialog and stops the helper behind it.
        Host::decline(self, request);
    }
}

/// An agent the caller links into the services role.
///
/// The role owns the privileged connection and the loop that pumps it. An agent owns one
/// bus registration and the work that serves it, and offers through the [`Host`] it is
/// started with. The caller decides which agents a build links, so this crate names none.
pub trait LinkedAgent {
    /// Start serving on `host`. Returns `false` when the agent's bus or name is
    /// unavailable, after logging why: the role serves what is left.
    fn start(&mut self, host: &Host, deadline: Tick) -> bool;

    /// Report how a request this agent offered ended. Other requests are not its own.
    fn answer(&self, request: RequestId, outcome: &RequestOutcome);

    /// Take an offer on a slot this agent provides. The role has already claimed `request`; the
    /// agent answers or declines it and returns `true`. Offers the agent does not provide return
    /// `false`, and the role offers them to the next agent, then declines what none takes.
    fn offer(&self, _host: &Host, _request: RequestId, _slot: &str, _subject: &[u8]) -> bool {
        false
    }

    /// Take one change of the compositor's object graph, in the order the connection read them. The connection delivers changes only
    /// once something has subscribed to the graph, so an agent that follows an object subscribes in [`LinkedAgent::start`] with
    /// [`Host::snapshot`], which also returns the state the changes continue from. The default ignores the change.
    fn observe(&mut self, _observation: &Observation) {}
}
