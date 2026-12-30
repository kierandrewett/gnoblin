//! One socket, one dispatcher, one reader thread per client.
//!
//! Design/rust-compositor.md, "One IPC": every client of the compositor — plugins,
//! `gnoblinctl`, the portal, the services role, the script runtime — speaks one
//! binary protocol on one socket, and the first frame is the fixed-layout
//! handshake. This module is that socket.
//!
//! # Why the threads are arranged this way
//!
//! A calloop loop and the backend it drives cannot move between threads, so the
//! Wayland session owns the thread that called [`crate::Compositor::run`]. The IPC
//! server therefore owns a thread of its own, and the two sides meet at two seams
//! and nowhere else:
//!
//! - the session publishes [`SessionSnapshot`]s, and an [`Observer`] queues one
//!   "look again" into this thread's channel;
//! - a `window.focus` call goes out as
//!   [`ControlHandle::focus`](gnoblin_wayland::ControlHandle::focus), which the
//!   loop answers in its next turn.
//!
//! Inside this thread there is exactly one owner of the graph: the dispatcher. It
//! alone subscribes, calls, completes and writes, so nothing above the socket layer
//! needs a lock and the model's ordering rule holds without one. Each connection's
//! reader has a thread of its own because a frame arrives when it arrives: a
//! subscription with nothing to say must not make the socket unreadable, and a
//! client that never sends must not stop another client's frame from being read.
//!
//! # Failure modes first
//!
//! 1. **A peer that dies mid-subscription stops the compositor.** Its reader sees the
//!    closed socket, the dispatcher drops the connection, its subscriptions and its
//!    writer, and every other client keeps being served:
//!    `an_ipc_peer_that_dies_does_not_stop_the_compositor`.
//! 2. **A silent peer blocks the session.** Its reader is the only thread that waits
//!    on it, and the handshake's own deadline ends a connection that never speaks:
//!    `a_silent_peer_does_not_block_the_session`.
//! 3. **A focus call answers before the diff it caused.** The dispatcher publishes
//!    the snapshot the loop published before it completes the operation, so a client
//!    that waits for the completion and then reads `focused` sees the new value:
//!    `focus_completes_after_the_diff_it_caused`.
//! 4. **A call on a dead object is accepted.** The graph refuses it with
//!    `object-unknown`, and a method this build does not serve with
//!    `unknown-member`, so neither can hang:
//!    `focus_on_a_closed_window_is_refused`.
//! 5. **A malformed frame is half-applied.** A payload the wire refuses is answered
//!    with an error frame and changes nothing, and the connection survives to send a
//!    frame that does decode: `a_malformed_frame_is_refused_and_the_connection_survives`.
//! 6. **A client's requests outlive its connection.** Leaving releases its
//!    subscriptions and closes its writer, so an identity it will never use again is
//!    not queued forever, and the connection that dies is the one case failure mode 1
//!    covers.
//! 7. **A client that is not privileged calls a privileged member.** The owner gate
//!    answers `denied` before the member is looked at, so a plain socket connection
//!    can neither offer a request, nor claim a slot, nor answer a prompt, nor commit a
//!    configuration. The session owner's connection may read the configuration and ask for a
//!    reload, which the runtime still performs:
//!    `slots_and_the_request_exchange_are_gated_on_the_owner_connection`.
//! 8. **An offer is routed to a connection that never answers.** The slot decides, a
//!    slot with no provider is refused with `no-provider` (`prompt.secret` is served by the
//!    compositor's own dialog instead, `ipc/secret.rs`), and both sides of a request
//!    always learn its one completion:
//!    `src/ipc/requests.rs`'s own tests.
//! 9. **A plugin replaces the portal dialogs and its answer is trusted.** The claimant's
//!    `allow` settles a request only after the arming window and only if it is exactly `allow`;
//!    every other outcome (a decline, a bad answer, a deadline, a claimant that left) hands the
//!    request to the dialog provider, and a requester that left or a lock ends the offer:
//!    `tests/portal_provider.rs`.

use std::collections::BTreeMap;
use std::io;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::str::FromStr as _;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use gnoblin_capture::still::{self, Refusal};
use gnoblin_client::wire;

use gnoblin_model::{ModelError, OBJECT_GONE, OperationOutcome, Subscription, Tick};
use gnoblin_proto::tree::tree::{AttachArgs, TransactArgs};
use gnoblin_proto::{Envelope, Handshake, HandshakeKind, Kind, privilege, read_frame};
use gnoblin_types::{ClientId, ErrorCode, Version, WindowId};
use gnoblin_wayland::{
    ControlHandle, KillRefusal, Observer, PresentAnswer, SessionSnapshot, WindowChange, WindowChangeRefusal,
    WindowProcess, WindowVisual, WindowVisualRefusal,
};

use super::applied::StartedDocuments;
use super::config_watch::{ConfigWatcher, DEBOUNCE, settle};
use super::consent::Consent;
use super::device_entries::DeviceEntries;
use super::outbox::{Dropped, Outbox};
use super::polkit::HelperPath;
use super::portal::{MALFORMED, PortalScope, PortalService, resolve_portal_scope};
use super::reload::{Reload, ReloadVerdict};
use super::requests::{BuiltinKind, FrameDelivery, OBSERVE_MS, Requests};
use super::secret::{SecretAction, SecretService};
use super::session::Relayed;
use super::sleep::SleepGate;
use super::tree::{AttachMode, TreeReply};
use super::tree_host::{self, TreeDelivery, TreeHostHandle, TreeMessage};
use super::{IpcError, Privileged, SessionSync, SocketPath};

use crate::config_source::{beneath, layer};
use crate::log;

/// How long a new connection gets to send its handshake.
///
/// A connection that speaks nothing is a stuck process this compositor must not
/// spend a thread on forever, and the handshake is one fixed 20-byte frame.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// How often the dispatcher looks at what cannot wake it, while there is something to look at.
///
/// The dispatcher sleeps on a channel. The dialog provider answers by message, the compositor's modal takes its keys by
/// polling, a polkit helper's steps are read by polling, and a client socket that was full says nothing when it is
/// writable again: none of those send an event. While one of them is live the dispatcher sweeps every tick; with none
/// live it sleeps until the earliest deadline, or until an event when nothing has one, so an idle session wakes it
/// never.
const POLL_TICK: Duration = Duration::from_millis(50);

/// One thing the IPC server has to do, in the order it arrived.
pub(crate) enum IpcEvent {
    /// A client finished the handshake and may be served.
    Accepted {
        /// Which connection it is.
        client: ClientId,
        /// The writing half the dispatcher writes frames to.
        writer: UnixStream,
        /// Whether the connection is the session owner's. The owner's members are gated on it.
        owner: bool,
    },
    /// One frame a client sent.
    Request { client: ClientId, envelope: Envelope },
    /// A privileged connection's stream ended. The connection keeps its identity, because it
    /// belongs to the role and not to the child that held the stream;
    /// only what that stream carried ends.
    Lost {
        /// Which connection it is.
        client: ClientId,
    },
    /// A client's connection ended, cleanly or otherwise.
    Closed { client: ClientId },
    /// The session's snapshot may have changed.
    Changed,
    /// The frame has something to tell a socket connection about the tree: a batch it applied, the outcome of a queued
    /// attach, or the answer to a queued transaction.
    Tree {
        /// The connection it is for.
        client: ClientId,
        /// What the frame says.
        delivery: TreeDelivery,
    },
    /// A file the configuration reads may have changed. The dispatcher reads the files again once they are quiet.
    ConfigChanged,
    /// The plugin thread went from idle to busy: its figures are to be read (`PluginControl::watch_figures`).
    PluginFigures,
    /// Stop serving.
    Shutdown,
    /// The plugin host ran a `plugin.call` (or found nothing to run): the answer for the connection that asked.
    PluginCalled {
        /// The connection that asked.
        client: ClientId,
        /// The request's namespace, member and id, which the answer carries back.
        namespace: String,
        member: String,
        request_id: u64,
        /// The export's answer in words, or why nothing ran or how it failed.
        outcome: Result<String, String>,
    },
}

/// The channel every producer of an [`Event`] shares.
pub(crate) fn events() -> (Sender<IpcEvent>, Receiver<IpcEvent>) {
    channel()
}

/// The observer that turns a published snapshot into one queued `Changed`.
///
/// It returns the flag the dispatcher must clear when it looks: the snapshot is
/// whole state, so two wake-ups between two looks are one look, and a queue of them
/// would make a busy session write the same diff twice.
pub(crate) fn wake(events: Sender<IpcEvent>) -> (Arc<dyn Observer>, Arc<AtomicBool>) {
    let pending = Arc::new(AtomicBool::new(false));
    let observer = Wake {
        events,
        pending: Arc::clone(&pending),
    };
    (Arc::new(observer), pending)
}

/// The observer handed to the Wayland session.
#[derive(Debug)]
struct Wake {
    events: Sender<IpcEvent>,
    pending: Arc<AtomicBool>,
}

impl Observer for Wake {
    fn published(&self, _snapshot: &SessionSnapshot) {
        // The swap is the whole coalescing rule: the first publisher since the last
        // look queues one wake-up, and the rest are already implied by it.
        if !self.pending.swap(true, Ordering::AcqRel) {
            let _ = self.events.send(IpcEvent::Changed);
        }
    }
}

/// How the dispatcher hears the session: the event channel the IPC threads and the observer share, the flag the observer
/// sets while a wake is queued, and the snapshot the session last published.
pub(crate) struct Channels {
    /// Where every IPC thread and the observer send their events.
    pub(crate) events: Sender<IpcEvent>,
    /// The dispatcher's end of [`Self::events`].
    pub(crate) received: Receiver<IpcEvent>,
    /// Set by the observer once it has queued a `Changed` wake.
    pub(crate) pending: Arc<AtomicBool>,
    /// The last published snapshot.
    pub(crate) observation: Arc<Mutex<SessionSnapshot>>,
}

/// Who reaches the owner's members other than through the socket's peer credentials: the privileged roles the guardian
/// hands over on its control socket, the uid whose connections are the owner's, and the EIS endpoint's consent gate.
pub(crate) struct PrivilegedInputs {
    /// The privileged roles this process serves.
    pub(crate) roles: Vec<Privileged>,
    /// The guardian's control socket, or [`None`] when no privileged connection can arrive.
    pub(crate) guardian: Option<UnixStream>,
    /// The owner's uid, or [`None`] for this process's own.
    pub(crate) owner_uid: Option<u32>,
    /// The gate every EIS connection waits on until the portal grants it input.
    pub(crate) eis: crate::eis::EisGate,
}

/// What the dispatcher serves and reaches beside the graph.
pub(crate) struct Services {
    /// The plugin's tree, served on the `tree` namespace.
    pub(crate) tree: TreeHostHandle,
    /// The X11 session the accepted document asks for, and the loop that runs it.
    pub(crate) xwayland: crate::xwayland::XwaylandReconciler,
    /// The power backend the power verbs reach; [`None`] refuses them `unavailable`.
    pub(crate) power: Option<Box<dyn gnoblin_model::PowerBackend>>,
    /// The accepted document the session started with.
    pub(crate) started_with: gnoblin_config::Config,
    /// The `config.kdl` the session reads its configuration from, or [`None`] for a session with none.
    pub(crate) config_source: Option<crate::ConfigSource>,
    /// Where each committed document is kept as the last accepted one, or [`None`] to keep nothing.
    pub(crate) last_good: Option<crate::DocumentHome>,
    /// The polkit helper the passphrase dialog runs, or [`None`] to look in the usual install paths.
    pub(crate) polkit_helper: Option<PathBuf>,
    /// The plugin host the compositor runs in its own process, if it runs one: one host, serving every plugin.
    pub(crate) plugin_host: Option<Arc<dyn crate::inproc_plugin::PluginControl>>,
    /// The providers registered through the C ABI.
    pub(crate) providers: crate::providers::ProviderSlots,
    /// The guardian's report descriptor: each accepted document is reported on it.
    pub(crate) reporter: Arc<Mutex<gnoblin_client::Reporter>>,
}

/// The IPC socket server of one compositor process.
pub(crate) struct IpcServer {
    events: Sender<IpcEvent>,
    path: PathBuf,
    stopping: Arc<AtomicBool>,
    acceptor: Option<JoinHandle<()>>,
    dispatcher: Option<JoinHandle<()>>,
    /// A duplicate of the guardian's control socket, so shutdown can end the control thread's
    /// blocking read. `None` when the session was started without a guardian.
    guardian: Option<UnixStream>,
    /// The thread that adopts the streams the guardian hands over.
    control: Option<JoinHandle<()>>,
}

impl IpcServer {
    /// Binds the socket and starts serving on two threads.
    ///
    /// The listener is bound before this returns, so a client that sees the file can
    /// connect at once and waits in the backlog until the dispatcher runs.
    ///
    /// # Errors
    ///
    /// [`IpcError::Bind`] when the socket cannot be bound or its mode cannot be set,
    /// and [`IpcError::Io`] when a thread cannot be created.
    pub fn start(
        prepared: SocketPath,
        store: SessionSync,
        control: ControlHandle,
        channels: Channels,
        privileged: PrivilegedInputs,
        services: Services,
    ) -> Result<IpcServer, IpcError> {
        let Channels {
            events,
            received,
            pending,
            observation,
        } = channels;
        let PrivilegedInputs {
            roles: privileged,
            guardian,
            owner_uid,
            eis,
        } = privileged;
        let Services {
            tree,
            xwayland,
            power,
            started_with,
            last_good,
            config_source,
            polkit_helper,
            plugin_host,
            providers,
            reporter,
        } = services;
        let path = prepared.path().to_path_buf();
        let listener = UnixListener::bind(&path).map_err(|source| IpcError::Bind {
            path: path.clone(),
            source,
        })?;
        prepared.restrict()?;

        let stopping = Arc::new(AtomicBool::new(false));
        let readers: Arc<Mutex<BTreeMap<ClientId, JoinHandle<()>>>> = Arc::new(Mutex::new(BTreeMap::new()));
        let clients = Arc::new(AtomicU64::new(1));
        let version = prepared.version();
        // The Wayland server adopts the guardian's `view` handovers, which are not owner connections.
        let wayland = control.clone();
        // The started document is applied, and kept, as an accepted one only when it is the file's own: read now, or the
        // file's last accepted document standing in for a broken one. A file that was never read leaves the session on the
        // plugin settings layer: it started from that layer's last good document or the defaults, and nothing is accepted until
        // the plugin host commits or the file is repaired, so a first commit is compared with the document the services role reads.
        let started = config_source
            .as_ref()
            .is_some_and(|source| source.accepted().is_some())
            .then(|| started_with.clone());
        let mut dispatcher = Dispatcher {
            store,
            observation,
            control,
            pending,
            requests: Requests::new(),
            reload: Reload::default(),
            applied: StartedDocuments::new(started_with),
            last_good,
            providers: providers.clone(),
            reporter,
            portal: PortalService::with_ui(Box::new(providers.ui_handle())),
            secret: SecretService::new().with_helper(polkit_helper.map(HelperPath::fixed).unwrap_or_default()),
            connections: BTreeMap::new(),
            readers: Arc::clone(&readers),
            start: Instant::now(),
            tree,
            xwayland,
            power,
            consent: Consent::new(eis),
            devices: DeviceEntries::default(),
            sleep: SleepGate::default(),
            plugin_host,
            file_config: config_source.map(|source| FileConfig::start(source, &events)),
            answers: events.clone(),
            figures_due: None,
        };
        if let Some(host) = &dispatcher.plugin_host {
            let wake = events.clone();
            host.watch_figures(Arc::new(move || {
                let _ = wake.send(IpcEvent::PluginFigures);
            }));
        }
        if let Some(started) = started {
            dispatcher.apply_started(started);
        }
        let dispatcher = spawn("gnoblin-ipc-dispatch", move || dispatcher.run(received), &path)?;
        // The guardian hands each privileged child's stream over the control socket, one
        // handover per spawn. Each role's identity is fixed here, before the dispatcher serves
        // anything, so every handover of a role is served as the same connection. A role the
        // guardian never hands over is simply idle.
        let mut roles = BTreeMap::new();
        for connection in privileged {
            let client = ClientId::new(clients.fetch_add(1, Ordering::Relaxed));
            roles.insert(connection.role, PrivilegedRole { client });
        }
        let (guardian_clone, control_thread) = match guardian {
            Some(guardian) => {
                // The clone is what shutdown uses to end the control thread's blocking read.
                let clone = guardian.try_clone().map_err(|source| IpcError::Io {
                    path: path.clone(),
                    source,
                })?;
                let served = events.clone();
                let thread = spawn(
                    "gnoblin-ipc-control",
                    move || serve_control(guardian, roles, served, version, wayland),
                    &path,
                )?;
                (Some(clone), Some(thread))
            }
            None => {
                // Without the guardian's socket no privileged child can be handed over, so the
                // roles stay unserved. Saying so keeps a missing handover from looking like a
                // crash of the child it was meant for.
                if !roles.is_empty() {
                    log::warn!(
                        area = "ipc",
                        "no guardian control socket, so privileged roles are not served"
                    );
                }
                (None, None)
            }
        };
        let acceptor = spawn(
            "gnoblin-ipc-accept",
            {
                let events = events.clone();
                let stopping = Arc::clone(&stopping);
                move || accept_loop(listener, events, stopping, readers, clients, version, owner_uid)
            },
            &path,
        )?;
        log::info!(area = "ipc", socket = %path.display(), "listening");
        Ok(IpcServer {
            events,
            path,
            stopping,
            acceptor: Some(acceptor),
            dispatcher: Some(dispatcher),
            guardian: guardian_clone,
            control: control_thread,
        })
    }

    /// Stops serving, joins both threads and removes the socket.
    ///
    /// It is idempotent in effect — the socket is gone afterwards either way — and it
    /// never blocks on a client: every connection is shut down so its reader returns.
    pub fn shutdown(mut self) {
        // The accept loop waits in `accept`, so it is woken with a connection of its
        // own; it then sees the flag and returns without serving it.
        self.stopping.store(true, Ordering::SeqCst);
        let _ = UnixStream::connect(&self.path);
        // Shutting the guardian's socket down is what ends the control thread's wait for
        // handovers, and with it the privileged streams it is serving. It must happen before
        // the join below, or the join would wait on a socket nothing closes.
        if let Some(guardian) = self.guardian.take() {
            let _ = guardian.shutdown(std::net::Shutdown::Both);
        }
        let _ = self.events.send(IpcEvent::Shutdown);
        if let Some(acceptor) = self.acceptor.take() {
            let _ = acceptor.join();
        }
        if let Some(control) = self.control.take() {
            let _ = control.join();
        }
        if let Some(dispatcher) = self.dispatcher.take() {
            let _ = dispatcher.join();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Accepts connections until the server stops.
fn accept_loop(
    listener: UnixListener,
    events: Sender<IpcEvent>,
    stopping: Arc<AtomicBool>,
    readers: Arc<Mutex<BTreeMap<ClientId, JoinHandle<()>>>>,
    clients: Arc<AtomicU64>,
    version: Version,
    owner_uid: Option<u32>,
) {
    loop {
        let stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                // A listener that cannot accept is a socket this process cannot serve
                // anyone on. Saying so and returning leaves the session running, which
                // is the only choice that does not end the desktop for an IPC fault.
                log::warn!(area = "ipc", %error, "accept failed, the IPC socket is no longer served");
                return;
            }
        };
        if stopping.load(Ordering::SeqCst) {
            return;
        }
        let client = ClientId::new(clients.fetch_add(1, Ordering::Relaxed));
        let served = events.clone();
        // Whether this connection is the session owner's is read from its kernel peer uid
        // before the stream leaves this thread, so nothing the client sends can change it.
        let owner = super::privileged::socket_is_owner(&stream, owner_uid);
        // Holding the lock across the spawn and the insert is what lets the dispatcher
        // join a reader it has just been told about: the handle is in the map before
        // the reader can report anything.
        let mut handles = lock(&readers);
        match std::thread::Builder::new()
            .name(format!("gnoblin-ipc-{}", client.get()))
            .spawn(move || {
                serve(
                    stream,
                    client,
                    version,
                    served,
                    ConnectionPolicy {
                        owner,
                        ending: ConnectionEnd::Closed,
                    },
                )
            }) {
            Ok(handle) => {
                handles.insert(client, handle);
            }
            Err(error) => log::warn!(area = "ipc", %error, "a client connection could not be served"),
        }
    }
}

/// Serves one client: the handshake, then its frames, until the socket ends.
///
/// `owner` says whether this connection is the session owner's. The handshake does not
/// carry it: a connection's authority is fixed by how it arrived, never by what it says.
///
/// `ending` says what the stream's end means to the dispatcher: a client is closed, and a
/// privileged stream is lost.
fn serve(stream: UnixStream, client: ClientId, version: Version, events: Sender<IpcEvent>, policy: ConnectionPolicy) {
    let ConnectionPolicy { owner, ending } = policy;
    let writer = match stream.try_clone() {
        Ok(writer) => writer,
        Err(error) => {
            log::debug!(area = "ipc", %error, "a connection could not be duplicated");
            return;
        }
    };
    if let Err(error) = stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT)) {
        log::debug!(area = "ipc", %error, "a connection could not be given a handshake deadline");
        return;
    }
    let mut reader = std::io::BufReader::new(stream);
    let hello = match read_handshake(&mut reader) {
        Some(hello) => hello,
        None => return,
    };
    let answer = match gnoblin_proto::check(version, hello.version) {
        Ok(()) => Handshake::accept(version),
        Err(mismatch) => {
            // The refusal names this compositor's version, so the client can name both
            // and say which side to upgrade.
            log::info!(area = "ipc", %mismatch, "refused a client version");
            let _ = write_handshake(&writer, &Handshake::refuse(version));
            return;
        }
    };
    if write_handshake(&writer, &answer).is_err() {
        return;
    }
    // An idle subscriber waits as long as its compositor lives, so the handshake's
    // deadline is the only one this socket has.
    if let Err(error) = reader.get_ref().set_read_timeout(None) {
        log::debug!(area = "ipc", %error, "a connection could not drop its handshake deadline");
        return;
    }
    if events.send(IpcEvent::Accepted { client, writer, owner }).is_err() {
        return;
    }
    loop {
        match read_frame(&mut reader) {
            Ok(Some(envelope)) => {
                if events.send(IpcEvent::Request { client, envelope }).is_err() {
                    break;
                }
            }
            Ok(None) => break,
            Err(error) => {
                // A peer's protocol error ends that connection, never the compositor.
                log::debug!(area = "ipc", %error, client = client.get(), "a client sent a frame that did not decode");
                break;
            }
        }
    }
    let _ = events.send(ending.event(client));
}

/// How a served connection ends, which decides the event the dispatcher hears last.
///
/// A client that goes away is closed. A privileged stream that goes away is lost: its role
/// belongs to the guardian, so the connection keeps its identity and only what the stream
/// carried ends.
#[derive(Clone, Copy)]
enum ConnectionEnd {
    Closed,
    Lost,
}

impl ConnectionEnd {
    /// The event that tells the dispatcher how the connection ended.
    fn event(self, client: ClientId) -> IpcEvent {
        match self {
            ConnectionEnd::Closed => IpcEvent::Closed { client },
            ConnectionEnd::Lost => IpcEvent::Lost { client },
        }
    }
}

/// The policy one served connection runs under: what it may do and how its end is reported.
struct ConnectionPolicy {
    /// Whether the connection is the session owner's.
    owner: bool,
    /// What the stream's end means to the dispatcher.
    ending: ConnectionEnd,
}

/// What the control thread knows about one privileged role, fixed before serving starts.
struct PrivilegedRole {
    /// The identity every handover of the role is served as.
    client: ClientId,
}

/// One privileged stream the control thread is serving, kept so a later handover of the same
/// role can replace it, and so shutdown can end it.
struct Serving {
    /// A duplicate of the stream, used to end it from the control thread.
    stream: UnixStream,
    /// The thread that reads it.
    handle: JoinHandle<()>,
}

/// Adopts every stream the guardian hands over until the control socket closes.
///
/// Each handover is a fresh pair for one spawn of a privileged child. The previous stream for the
/// role is ended and joined before the new one is served. Its `Lost` is then queued ahead of the
/// new connection's `Accepted`, so the dispatcher never mixes the two sessions, and the new peer
/// never reads a byte the old one had buffered, because it is a different socket.
fn serve_control(
    guardian: UnixStream,
    roles: BTreeMap<String, PrivilegedRole>,
    events: Sender<IpcEvent>,
    version: Version,
    wayland: ControlHandle,
) {
    let mut serving: BTreeMap<ClientId, Serving> = BTreeMap::new();
    super::privileged::receive_handovers(&guardian, |role, stream| {
        if role == privilege::VIEW_ROLE {
            // A Wayland connection the guardian made, served by the Wayland server with the capture-only `view`
            // role. It is not an owner connection and has no identity here.
            wayland.adopt_view(stream);
            return;
        }
        let Some(declared) = roles.get(&role) else {
            // A role this session does not configure has nothing to serve, so the stream is
            // dropped and whatever holds the other end sees its peer go.
            log::warn!(area = "ipc", %role, "a handover named a role this session does not serve");
            return;
        };
        let client = declared.client;
        if let Some(old) = serving.remove(&client) {
            let _ = old.stream.shutdown(std::net::Shutdown::Both);
            let _ = old.handle.join();
        }
        let shared = match stream.try_clone() {
            Ok(shared) => shared,
            Err(error) => {
                log::warn!(
                    area = "ipc",
                    role = %role,
                    %error,
                    "a privileged connection could not be duplicated"
                );
                return;
            }
        };
        let served = events.clone();
        match std::thread::Builder::new()
            .name(format!("gnoblin-ipc-{}", client.get()))
            .spawn(move || {
                serve(
                    stream,
                    client,
                    version,
                    served,
                    ConnectionPolicy {
                        owner: true,
                        ending: ConnectionEnd::Lost,
                    },
                )
            }) {
            Ok(handle) => {
                serving.insert(client, Serving { stream: shared, handle });
            }
            Err(error) => {
                log::warn!(
                    area = "ipc",
                    role = %role,
                    %error,
                    "a privileged connection could not be served"
                )
            }
        }
    });
    // The guardian closed its socket, so the session's privileged children are gone. Their streams
    // are ended here, because nothing else will close them.
    for (_, old) in serving {
        let _ = old.stream.shutdown(std::net::Shutdown::Both);
        let _ = old.handle.join();
    }
}

/// Reads the fixed-layout handshake, or nothing when the peer never sent one.
fn read_handshake(reader: &mut std::io::BufReader<UnixStream>) -> Option<Handshake> {
    let mut frame = [0u8; gnoblin_proto::HANDSHAKE_LEN];
    let mut filled = 0;
    while filled < frame.len() {
        match io::Read::read(reader, &mut frame[filled..]) {
            Ok(0) => return None,
            Ok(read) => filled += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => {
                log::debug!(area = "ipc", %error, "a client did not send its handshake");
                return None;
            }
        }
    }
    match Handshake::decode(&frame) {
        Ok(hello) if hello.kind == HandshakeKind::Hello => Some(hello),
        Ok(handshake) => {
            log::debug!(area = "ipc", kind = ?handshake.kind, "a connection did not start with a hello");
            None
        }
        Err(error) => {
            log::debug!(area = "ipc", %error, "a handshake did not decode");
            None
        }
    }
}

/// Writes one handshake frame.
fn write_handshake(writer: &UnixStream, handshake: &Handshake) -> io::Result<()> {
    let mut writer = writer;
    io::Write::write_all(&mut writer, &handshake.encode())?;
    io::Write::flush(&mut writer)
}

/// What the dispatcher holds for one client.
struct Connection {
    /// The socket this connection's frames are written to. It is written to without waiting, never with a blocking
    /// write: see [`Outbox`].
    writer: UnixStream,
    /// Whether this connection is the session owner's, which gates the owner's members.
    owner: bool,
    /// Diff streams this connection subscribed to. They end when the connection is dropped.
    subscriptions: Vec<Subscription>,
    /// Why the connection cannot be served, once it is known: it is dropped after this turn instead of being written to
    /// again.
    dropped: Option<Dropped>,
    /// The frames the socket has not taken yet.
    outbox: Outbox,
}

impl Connection {
    fn new(writer: UnixStream, owner: bool) -> Self {
        Self {
            writer,
            owner,
            subscriptions: Vec::new(),
            dropped: None,
            outbox: Outbox::new(Instant::now()),
        }
    }

    /// Queues one frame and gives the socket what it takes now. The connection is marked dropped when it cannot be
    /// served: the socket failed, the client has taken nothing for [`super::outbox::STALL_LIMIT`], or more than
    /// [`super::outbox::MAX_OUTBOX`] bytes would wait for it.
    fn send(&mut self, envelope: &Envelope) {
        if self.dropped.is_some() {
            return;
        }
        let now = Instant::now();
        let sent = self
            .outbox
            .push(envelope, now)
            .and_then(|()| self.outbox.drain(&self.writer, now));
        if let Err(reason) = sent {
            self.dropped = Some(reason);
        }
    }

    /// Offers the socket what a client that was slow to read still waits for. Called on every sweep, and the dispatcher
    /// sweeps every [`POLL_TICK`] while any outbox waits, so a client that starts reading again gets what was kept for
    /// it, in the order it was queued, and one that does not is dropped once the stall limit has passed.
    fn drain(&mut self) {
        if self.dropped.is_some() {
            return;
        }
        if let Err(reason) = self.outbox.drain(&self.writer, Instant::now()) {
            self.dropped = Some(reason);
        }
    }

    /// Whether the socket has not taken everything queued for this client, which only a later offer can finish.
    fn is_backed_up(&self) -> bool {
        self.outbox.waiting() > 0
    }
}

/// When the dispatcher last swept, from which it works out when the next sweep is owed. The sweep is owed at the
/// earliest deadline of anything held, and, while something is polled, a tick after the last sweep. Both are absolute
/// instants, so events that keep arriving do not postpone a sweep that is due.
struct SweepClock {
    last: Instant,
}

impl SweepClock {
    fn new(now: Instant) -> Self {
        Self { last: now }
    }

    /// When a sweep is owed: at `deadline`, if anything has one, and a [`POLL_TICK`] after the last sweep while
    /// `polling`. `None` when nothing is held and nothing is polled, which lets the dispatcher sleep until an event.
    fn owed(&self, deadline: Option<Instant>, polling: bool) -> Option<Instant> {
        let poll = polling.then(|| self.last + POLL_TICK);
        match (deadline, poll) {
            (Some(deadline), Some(poll)) => Some(deadline.min(poll)),
            (deadline, poll) => deadline.or(poll),
        }
    }

    /// Whether the sweep owed at `owed` is due at `now`; when it is, `now` is the last sweep.
    fn due(&mut self, owed: Option<Instant>, now: Instant) -> bool {
        if owed.is_none_or(|owed| now < owed) {
            return false;
        }
        self.last = now;
        true
    }
}

/// The one owner of the graph: everything a connection asks for runs here, in order.
struct Dispatcher {
    /// The graph owner: every mutation and every published diff goes through it.
    store: SessionSync,
    /// The last published snapshot, shared so observers can read it without entering the loop.
    observation: Arc<Mutex<SessionSnapshot>>,
    /// Hands control changes (focus, lock, idle holds) to the compositor's loop.
    control: ControlHandle,
    /// Set by an observer once it has queued a `Changed` wake, so it does not queue another
    /// while one is still pending.
    pending: Arc<AtomicBool>,
    /// The request layer: the broker, the slot registry and the last accepted
    /// configuration.
    requests: Requests,
    /// The `config.reload` requests waiting for the runtime to answer them.
    reload: Reload,
    /// What `plugin.list` reaches: the plugin host the compositor runs in its own process, if it runs one.
    plugin_host: Option<Arc<dyn crate::inproc_plugin::PluginControl>>,
    /// Where the plugin host's answers to `plugin.call` come back to this thread from.
    answers: Sender<IpcEvent>,
    /// The documents each commit is compared with, to name the settings it accepts without applying.
    applied: StartedDocuments,
    /// Where each committed document is kept as the last accepted one; [`None`] keeps nothing.
    last_good: Option<crate::DocumentHome>,
    /// The portal UI: admitted requests, their owners, and the open dialog.
    portal: PortalService,
    /// Where the providers registered through the C ABI are, and what they are told of an accepted document.
    providers: crate::providers::ProviderSlots,
    /// The guardian's report descriptor: each accepted document is reported on it.
    reporter: Arc<Mutex<gnoblin_client::Reporter>>,
    /// The compositor's own passphrase and polkit prompts: they serve a `prompt.secret` request no plugin claimed, and every
    /// `auth.polkit` request.
    secret: SecretService,
    /// Every connection that reached the socket, keyed by client.
    connections: BTreeMap<ClientId, Connection>,
    /// Reader threads, one per client, kept so shutdown can join them.
    readers: Arc<Mutex<BTreeMap<ClientId, JoinHandle<()>>>>,
    /// When this process started serving, which is the origin of every request
    /// deadline it measures. The compositor is the only party that needs a clock here:
    /// the broker takes its tick as an argument, so the model stays replayable.
    start: Instant,
    /// The plugin's tree, served on the `tree` namespace.
    tree: TreeHostHandle,
    /// The X11 session the accepted document asks for, and the loop that runs it.
    xwayland: crate::xwayland::XwaylandReconciler,
    /// The power backend the power verbs reach; [`None`] refuses them `unavailable`.
    power: Option<Box<dyn gnoblin_model::PowerBackend>>,
    /// What the portal told the compositor the user answered, and what each answer unlocked.
    consent: Consent,
    /// The per-device input settings the connections set on the `input_devices` object.
    devices: DeviceEntries,
    /// The `config.kdl` the session reads its configuration from, when it has one.
    file_config: Option<FileConfig>,
    /// The sleep delays the connections hold, and the announced sleep that waits for them.
    sleep: SleepGate,
    /// When the plugin thread's figures are read again, while they change with the clock (`PluginFigures::read_again`).
    figures_due: Option<Instant>,
}

/// How many times a reload reads `config.kdl` while the file is replaced during each read, before it gives up until the next
/// change: a save that deletes the file and writes it again is over long before the second read.
const STEADY_READS: usize = 8;

/// A session's `config.kdl`: where it is, what is laid under it, and what watches it.
struct FileConfig {
    /// The file, and the document it last had accepted.
    source: crate::ConfigSource,
    /// Whether the session is a `config.kdl` session now: the file has a document in force. A session starts as one when the
    /// file read at the start (or its last good document stands for it), becomes one when the file appears or is repaired
    /// and stops being one when it is deleted. The directory is watched all the while.
    active: bool,
    /// The plugin settings layer: what the plugin host last committed of the settings every plugin wrote (one layer for
    /// all plugins, written by the plugin host), else what was kept of it in earlier sessions. config.kdl's sections lie
    /// over it, section by section.
    plugin_settings: Option<gnoblin_config::Value>,
    /// What tells the dispatcher a file changed; [`None`] when the operating system's watcher cannot be started.
    watcher: Option<ConfigWatcher>,
    /// When a change that was seen is read: [`DEBOUNCE`] after the latest one.
    due: Option<Instant>,
}

impl FileConfig {
    fn start(source: crate::ConfigSource, events: &Sender<IpcEvent>) -> Self {
        let watcher = ConfigWatcher::start(events.clone(), source.watch());
        // What the plugins wrote in earlier sessions lies under the file until the plugin host commits.
        let plugin_settings = source.plugin_settings().cloned();
        Self {
            // A file that was never read (broken at the first start) is no `config.kdl` session yet: deleting it goes back to
            // nothing, and the plugin settings layer is not laid under it.
            active: source.accepted().is_some(),
            source,
            plugin_settings,
            watcher,
            // An edit made between the read the session started from and the watcher being in place was not seen, so the
            // files are read once more as soon as the dispatcher runs; an unchanged document applies nothing.
            due: Some(Instant::now()),
        }
    }
}

/// What accepting a document came to: the revision it was given and the settings it accepted without applying.
struct Accepted {
    revision: u64,
    notices: Vec<wire::ConfigNotice>,
}

impl Dispatcher {
    /// Serves events until the server is told to stop.
    fn run(mut self, events: Receiver<IpcEvent>) {
        let mut clock = SweepClock::new(Instant::now());
        loop {
            // The sweep is driven by the clock, not by a quiet queue: a client that keeps the loop busy must not
            // postpone every deadline it is owed. Nothing owed and no file change due: sleep until an event.
            let owed = clock.owed(self.next_deadline(), self.polling());
            let file_due = self.file_config.as_ref().and_then(|file| file.due);
            let wake = [owed, file_due, self.figures_due].into_iter().flatten().min();
            let event = match wake {
                Some(wake) => match events.recv_timeout(wake.saturating_duration_since(Instant::now())) {
                    Ok(event) => Some(event),
                    Err(RecvTimeoutError::Timeout) => None,
                    // Every sender is gone: nothing can ask for anything any more.
                    Err(RecvTimeoutError::Disconnected) => break,
                },
                None => match events.recv() {
                    Ok(event) => Some(event),
                    Err(_) => break,
                },
            };
            // The clocks the layers read are moved by the sweep, which an idle session runs rarely: move them
            // now, so a request that arrives after a long idle counts its time from the arrival.
            self.advance_clocks();
            if clock.due(owed, Instant::now()) {
                self.sweep_deadlines();
            }
            self.reload_changed_files();
            if self.figures_due.is_some_and(|due| Instant::now() >= due) {
                self.read_plugin_figures();
            }
            let Some(event) = event else { continue };
            match event {
                IpcEvent::Accepted { client, writer, owner } => {
                    self.connections.insert(client, Connection::new(writer, owner));
                }
                IpcEvent::Request { client, mut envelope } => {
                    self.request(client, &envelope);
                    // A sensitive frame's raw payload (a password) is overwritten once answered.
                    envelope.wipe_secret();
                }
                IpcEvent::Lost { client } => self.lost(client),
                IpcEvent::Closed { client } => self.close(client, false),
                IpcEvent::Tree { client, delivery } => self.tree_delivered(client, delivery),
                IpcEvent::Changed => {
                    self.pending.store(false, Ordering::Release);
                    self.sync();
                    // The lock is followed here and not only on a sweep, which an idle session does not run.
                    self.pump_portal();
                }
                IpcEvent::PluginFigures => self.read_plugin_figures(),
                IpcEvent::ConfigChanged => {
                    if let Some(file) = &mut self.file_config {
                        file.due = Some(Instant::now() + DEBOUNCE);
                    }
                }
                IpcEvent::PluginCalled {
                    client,
                    namespace,
                    member,
                    request_id,
                    outcome,
                } => self.plugin_called(client, namespace, member, request_id, outcome),
                IpcEvent::Shutdown => break,
            }
            self.flush();
        }
        for client in self.connections.keys().copied().collect::<Vec<_>>() {
            self.close(client, true);
        }
    }

    /// Reads what the plugin thread did in the last second into the `plugin_host` object, and says when to read again. While the
    /// thread is idle nothing is read: it wakes the dispatcher when it turns busy.
    fn read_plugin_figures(&mut self) {
        let Some(host) = &self.plugin_host else {
            self.figures_due = None;
            return;
        };
        let figures = host.figures();
        self.store.publish_plugin_host(&figures);
        self.figures_due = figures.read_again.map(|after| Instant::now() + after);
    }

    /// Moves the clocks the request layer and the compositor's own dialogs read to now.
    fn advance_clocks(&mut self) {
        let now = self.now();
        self.requests.advance(now);
        self.secret.tick(now);
    }

    /// The earliest moment a request or a reload is owed an end, or `None` when nothing held has a deadline.
    fn next_deadline(&self) -> Option<Instant> {
        let tick = [self.requests.next_deadline(), self.reload.next_deadline()]
            .into_iter()
            .flatten()
            .min()?;
        // A deadline too far off to be an instant is one that never comes.
        self.start.checked_add(Duration::from_millis(tick.get()))
    }

    /// Whether something live cannot wake the dispatcher, so it has to look every [`POLL_TICK`]: a dialog that is open
    /// or leaving, a prompt whose helper is read by polling, a client that has not taken what was written to it.
    fn polling(&self) -> bool {
        self.portal.wants_tick() || self.secret.wants_poll() || self.connections.values().any(Connection::is_backed_up)
    }

    /// Ends every request and reload whose deadline has passed, and delivers what that
    /// settles. A request that nobody answered within its deadline ends here, so the session
    /// never holds a prompt past the time its host asked for. Also looks at what is polled: the dialog, the modal's
    /// input, the clients' outboxes.
    fn sweep_deadlines(&mut self) {
        let now = self.now();
        let expired = self.requests.tick(now);
        self.secret.tick(now);
        self.settle_secret_prompts();
        let reloads = self.reload.expire(now);
        self.deliver_replies(reloads);
        let replies = self.portal.tick(now);
        self.deliver_replies(replies);
        self.pump_portal();
        self.publish_slots();
        self.deliver(expired);
        self.flush();
    }

    /// Decodes and answers one frame.
    fn request(&mut self, client: ClientId, envelope: &Envelope) {
        if envelope.namespace == tree_host::NAMESPACE {
            self.tree_request(client, envelope);
            return;
        }
        if envelope.namespace != wire::NAMESPACE {
            // No other namespace is served on this socket. A request is told so; anything else
            // has no one waiting for it.
            if matches!(envelope.kind, Some(Kind::Request(_))) {
                self.refuse(
                    client,
                    envelope,
                    wire::code::UNKNOWN_MEMBER,
                    &format!("no namespace `{}` is served here", envelope.namespace),
                );
            }
            return;
        }
        // The gate is before the member is looked at: a member this connection may not
        // call is `denied` whether or not this build serves it, so a client learns what
        // it is missing rather than that the member does not exist.
        if requires_owner(&envelope.member) && !self.is_owner(client) {
            self.refuse(
                client,
                envelope,
                wire::code::DENIED,
                &format!(
                    "`{}` needs the session owner's connection, which this connection is not",
                    envelope.member
                ),
            );
            return;
        }
        match envelope.member.as_str() {
            wire::member::SUBSCRIBE => self.subscribe(client, envelope),
            wire::member::CALL => self.call(client, envelope),
            wire::member::CLAIM => self.claim_request(client, envelope),
            wire::member::ANSWER => self.answer(client, envelope),
            wire::member::DECLINE => self.decline(client, envelope),
            wire::member::OFFER => self.offer(client, envelope),
            wire::member::SLOT_CLAIM => self.claim_slot(client, envelope),
            wire::member::SLOT_RELEASE => self.release_slot(client, envelope),
            wire::member::CONFIG_COMMIT => self.commit(client, envelope),
            wire::member::CONFIG_CURRENT => self.configuration(client, envelope),
            wire::member::CONFIG_RELOAD => self.reload(client, envelope),
            wire::member::CONFIG_REJECT => self.reject(client, envelope),
            wire::member::PLUGIN_LIST => self.plugin_list(client, envelope),
            wire::member::PLUGIN_CALL => self.plugin_call(client, envelope),
            wire::member::PORTAL_UI => self.portal_ui(client, envelope),
            wire::member::PORTAL_CANCEL => self.portal_cancel(client, envelope),
            wire::member::PORTAL_KEY => self.portal_key(client, envelope),
            wire::member::CAPTURE_SCREEN => self.capture_screen(client, envelope),
            wire::member::REMOTE_GRANT => self.remote_grant(client, envelope),
            wire::member::REMOTE_REFUSE => self.remote_refuse(client, envelope),
            wire::member::REMOTE_CONNECT => self.remote_connect(client, envelope),
            wire::member::REMOTE_END => self.remote_end(client, envelope),
            wire::member::CAST_GRANT => self.cast_grant(client, envelope),
            wire::member::CAST_START => self.cast_start(client, envelope),
            wire::member::CAST_END => self.cast_end(client, envelope),
            wire::member::OUTPUT_ADD => self.output_add(client, envelope),
            wire::member::OUTPUT_REMOVE => self.output_remove(client, envelope),
            wire::member::OUTPUT_LIST => self.output_list(client, envelope),
            _ => self.refuse(
                client,
                envelope,
                wire::code::UNKNOWN_MEMBER,
                "this connection does not serve that member",
            ),
        }
    }

    /// `portal.ui`: admit a request for the dialog provider. A request the session
    /// cannot take answers its verdict now; an admitted one answers when it settles.
    fn portal_ui(&mut self, client: ClientId, envelope: &Envelope) {
        let mut request = match wire::read_portal_ui(envelope.payload().unwrap_or(&[])) {
            Ok(request) => request,
            Err(reason) => {
                self.refuse(
                    client,
                    envelope,
                    MALFORMED,
                    &format!("the portal request did not decode: {reason}"),
                );
                return;
            }
        };
        // A screen cast of one window asks about that window: the compositor names it from its own state, and a
        // window it does not show is refused before the user is asked.
        let named = {
            let snapshot = match self.observation.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            PortalService::name_window(&mut request, &snapshot)
        };
        if let Err(refused) = named {
            self.refuse(client, envelope, refused.code, &refused.message);
            return;
        }
        let now = self.now();
        // Every portal dialog opens on the output. The parent is resolved only so the log
        // line can say what was found; no path places a dialog on a parent window.
        let scope = resolve_portal_scope(
            &request.caller,
            &request.parent_window,
            |handle| self.control.exported_window(handle),
            |window| self.control.window_process(window),
        );
        match &scope {
            PortalScope::Output { reason } => {
                log::warn!(area = "ipc", %reason, "a portal dialog opens on its output scope; the parent window is not used");
            }
        }
        if self.route_to_portal_claimant(client, envelope.request_id, &request, now) {
            return;
        }
        match self.portal.submit(client, envelope.request_id, &request, now) {
            Ok(replies) => self.deliver_replies(replies),
            Err(refused) => self.refuse(client, envelope, refused.code, &refused.message),
        }
    }

    /// Offer a `portal.ui` request to the plugin that claimed the slot, in place of the dialog
    /// provider, or to the plugin that observes the dialogs, before it. Returns whether it was offered.
    ///
    /// The claimant draws the dialog and answers. An observer only sees the request for a short window
    /// ([`OBSERVE_MS`]) and can refuse it; anything else it does leaves the request to the dialog provider.
    ///
    /// Nothing is offered, and the dialog provider serves the request, when no plugin holds either slot,
    /// the holder is the requester itself or is gone, the session is locked (the provider
    /// path refuses it as locked), or the request cannot be routed (an interface the compositor
    /// does not know, an id already held, a timeout too short to leave the provider a window).
    fn route_to_portal_claimant(
        &mut self,
        client: ClientId,
        envelope_id: u64,
        request: &wire::PortalRequest,
        now: Tick,
    ) -> bool {
        let (provider, observing) = match self.requests.portal_ui_claimant() {
            Some(provider) => (provider, false),
            None => match self.requests.dialogs_observer() {
                Some(provider) => (provider, true),
                None => return false,
            },
        };
        if provider == client || !self.connections.contains_key(&provider) || self.session_locked() {
            return false;
        }
        let Some((interface, window)) = self.portal.routable(envelope_id, request) else {
            return false;
        };
        // The subject is the app id the relay verified from the bus, the same identity the
        // dialog provider shows. The request body never supplies it.
        let subject = request.caller.app_id().as_bytes();
        let deliveries = if observing {
            let deadline = now.saturating_add(window.min(OBSERVE_MS));
            let (offer, deliveries) = self.requests.offer_observed_portal(
                client,
                provider,
                &request.interface,
                &request.prompt,
                subject,
                deadline,
            );
            self.portal
                .offered_to_observer(client, envelope_id, offer, request, interface, now);
            deliveries
        } else {
            let (offer, deliveries) = self.requests.offer_portal(
                client,
                provider,
                &request.interface,
                &request.prompt,
                subject,
                now.saturating_add(window),
            );
            self.portal
                .offered_to_claimant(client, envelope_id, offer, request, interface, now);
            deliveries
        };
        self.deliver(deliveries);
        true
    }

    /// `portal.cancel`: the connection withdraws the portal requests it holds. Each
    /// withdrawn request settles `cancelled(user)` to the requester before the ack.
    fn portal_cancel(&mut self, client: ClientId, envelope: &Envelope) {
        match self.portal.cancel(client) {
            Ok(replies) => {
                self.deliver_replies(replies);
                self.reply(client, envelope);
            }
            Err(refused) => self.refuse(client, envelope, refused.code, &refused.message),
        }
    }

    /// `portal.key`: one key for the open portal dialog.
    fn portal_key(&mut self, client: ClientId, envelope: &Envelope) {
        let (key, repeat) = match wire::read_portal_key(envelope.payload().unwrap_or(&[])) {
            Ok(key) => key,
            Err(reason) => {
                self.refuse(
                    client,
                    envelope,
                    MALFORMED,
                    &format!("the portal key did not decode: {reason}"),
                );
                return;
            }
        };
        match self.portal.key(&key, repeat, self.now()) {
            Ok(replies) => {
                self.reply(client, envelope);
                self.deliver_replies(replies);
            }
            Err(refused) => self.refuse(client, envelope, refused.code, &refused.message),
        }
    }

    /// Writes portal replies, each to the connection it is addressed to.
    fn deliver_replies(&mut self, replies: Vec<(ClientId, Envelope)>) {
        for (client, envelope) in replies {
            if let Some(connection) = self.connections.get_mut(&client) {
                connection.send(&envelope);
            }
        }
        self.end_abandoned_portal_offers();
    }

    /// End the `portal.ui` offers whose requester left, cancelled, or was locked out, so the claimant
    /// stops drawing a dialog nobody waits for.
    fn end_abandoned_portal_offers(&mut self) {
        for offer in self.portal.take_abandoned() {
            let deliveries = self.requests.abandon_portal(offer);
            self.deliver(deliveries);
        }
    }

    /// Turn how the claimant's `portal.ui` offers ended into the replies their requesters wait
    /// for, or to the dialog provider when the claimant could not settle them.
    fn settle_portal_offers(&mut self) {
        let outcomes = self.requests.take_portal_outcomes();
        if outcomes.is_empty() {
            return;
        }
        let now = self.now();
        for (offer, outcome) in outcomes {
            let replies = self.portal.provider_settled(offer, &outcome, now);
            self.deliver_replies(replies);
        }
    }

    /// Whether the session is locked, as the lock's own observation says.
    fn session_locked(&self) -> bool {
        match self.observation.lock() {
            Ok(guard) => guard.lock_active(),
            Err(poisoned) => poisoned.into_inner().lock_active(),
        }
    }

    /// Whether this connection is the session owner's.
    fn is_owner(&self, client: ClientId) -> bool {
        self.connections.get(&client).is_some_and(|connection| connection.owner)
    }

    /// The layer's clock, in the tick the model measures deadlines in.
    fn now(&self) -> Tick {
        Tick::new(u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX))
    }

    /// Write every frame the request layer produced, in order.
    fn deliver(&mut self, deliveries: Vec<FrameDelivery>) {
        for delivery in deliveries {
            if let Some(connection) = self.connections.get_mut(&delivery.client) {
                connection.send(&delivery.envelope);
            }
        }
        self.settle_secret_prompts();
        self.settle_portal_offers();
    }

    /// Publish the slot registry when a claim changed it.
    ///
    /// The properties are the schema's `session.slot_*`, and they are written only when
    /// the value changed: `Graph::set` publishes a diff for every write, so a repeat
    /// would wake every subscriber for nothing.
    fn publish_slots(&mut self) {
        let Some(fields) = self.requests.publication() else {
            return;
        };
        if let Err(error) = self.store.publish_session(&fields) {
            log::warn!(area = "ipc", %error, "the object graph refused a slot publication");
        }
    }

    /// `request.claim`: one owner takes an offered request.
    fn claim_request(&mut self, client: ClientId, envelope: &Envelope) {
        let request = match wire::read_claim(envelope.payload().unwrap_or(&[])) {
            Ok(request) => request,
            Err(reason) => {
                self.refuse(
                    client,
                    envelope,
                    wire::code::UNKNOWN_MEMBER,
                    &format!("the claim payload did not decode: {reason}"),
                );
                return;
            }
        };
        match self.requests.claim_request(client, request) {
            Ok(deliveries) => {
                self.reply(client, envelope);
                self.deliver(deliveries);
            }
            Err(refusal) => self.refuse(client, envelope, refusal.code, &refusal.message),
        }
    }

    /// `request.answer`: the provider decided, and here is what it decided.
    fn answer(&mut self, client: ClientId, envelope: &Envelope) {
        let (request, mut answer) = match wire::read_answer(envelope.payload().unwrap_or(&[])) {
            Ok(answer) => answer,
            Err(reason) => {
                self.refuse(
                    client,
                    envelope,
                    wire::code::UNKNOWN_MEMBER,
                    &format!("the answer payload did not decode: {reason}"),
                );
                return;
            }
        };
        // The store takes the bytes over, so the decoded wrapper is left empty.
        match self.requests.answer(client, request, std::mem::take(&mut *answer)) {
            Ok(deliveries) => {
                self.reply(client, envelope);
                self.deliver(deliveries);
            }
            Err(refusal) => self.refuse(client, envelope, refusal.code, &refusal.message),
        }
    }

    /// `request.decline`: the provider will not answer, which is its own outcome.
    fn decline(&mut self, client: ClientId, envelope: &Envelope) {
        let (request, reason) = match wire::read_decline(envelope.payload().unwrap_or(&[])) {
            Ok(decoded) => decoded,
            Err(reason) => {
                self.refuse(
                    client,
                    envelope,
                    wire::code::UNKNOWN_MEMBER,
                    &format!("the decline payload did not decode: {reason}"),
                );
                return;
            }
        };
        match self.requests.decline(client, request, reason) {
            Ok(deliveries) => {
                self.reply(client, envelope);
                self.deliver(deliveries);
            }
            Err(refusal) => self.refuse(client, envelope, refusal.code, &refusal.message),
        }
    }

    /// `request.offer`: a privileged host asks a provider to decide something.
    fn offer(&mut self, client: ClientId, envelope: &Envelope) {
        let (slot, title, message, subject, timeout) = match wire::read_offer(envelope.payload().unwrap_or(&[])) {
            Ok(offer) => offer,
            Err(reason) => {
                self.refuse(
                    client,
                    envelope,
                    wire::code::UNKNOWN_MEMBER,
                    &format!("the offer payload did not decode: {reason}"),
                );
                return;
            }
        };
        // The gate has already shown this is the session owner's connection. The relay's
        // `secret.derive` offer is still gated on the compositor's own consent below.
        // The relay asks for an app's secret, but only the compositor, which showed the
        // consent dialog, may say the user allowed it. Without a grant the offer never leaves.
        if slot == gnoblin_model::CapabilitySlot::SecretDerive.name() {
            let granted = std::str::from_utf8(&subject).is_ok_and(|app| self.portal.secret_granted(app));
            if !granted {
                self.refuse(
                    client,
                    envelope,
                    wire::code::DENIED,
                    "the user has not allowed this app its secret in this session",
                );
                return;
            }
        }
        let deadline = self.now().saturating_add(timeout);
        match self.requests.offer(client, &slot, &title, &message, &subject, deadline) {
            Ok((request, deliveries)) => {
                let request = request.get();
                if let Some(connection) = self.connections.get_mut(&client) {
                    connection.send(&Envelope::reply(
                        wire::NAMESPACE,
                        wire::member::OFFER,
                        envelope.request_id,
                        request.to_be_bytes().to_vec(),
                    ));
                }
                self.deliver(deliveries);
            }
            Err(refusal) => self.refuse(client, envelope, refusal.code, &refusal.message),
        }
    }

    /// `slot.claim`: a plugin takes a slot over, or the services role publishes its own.
    fn claim_slot(&mut self, client: ClientId, envelope: &Envelope) {
        let (slot, provider) = match wire::read_slot_claim(envelope.payload().unwrap_or(&[])) {
            Ok(claim) => claim,
            Err(reason) => {
                self.refuse(
                    client,
                    envelope,
                    wire::code::UNKNOWN_MEMBER,
                    &format!("the slot claim payload did not decode: {reason}"),
                );
                return;
            }
        };
        let slot = match gnoblin_model::CapabilitySlot::from_str(&slot) {
            Ok(slot) => slot,
            Err(error) => {
                self.refuse(client, envelope, wire::code::UNKNOWN_SLOT, &error.to_string());
                return;
            }
        };
        // Only the session owner may claim the internal `secret.derive` slot.
        let owner = self.is_owner(client);
        match self.requests.claim_slot(client, slot, provider, owner) {
            Ok(deliveries) => {
                self.reply(client, envelope);
                self.deliver(deliveries);
                self.publish_slots();
            }
            Err(refusal) => self.refuse(client, envelope, refusal.code, &refusal.message),
        }
    }

    /// `slot.release`: the claiming connection gives a slot back.
    fn release_slot(&mut self, client: ClientId, envelope: &Envelope) {
        let name = match wire::read_slot_release(envelope.payload().unwrap_or(&[])) {
            Ok(name) => name,
            Err(reason) => {
                self.refuse(
                    client,
                    envelope,
                    wire::code::UNKNOWN_MEMBER,
                    &format!("the slot release payload did not decode: {reason}"),
                );
                return;
            }
        };
        let slot = match gnoblin_model::CapabilitySlot::from_str(&name) {
            Ok(slot) => slot,
            Err(error) => {
                self.refuse(client, envelope, wire::code::UNKNOWN_SLOT, &error.to_string());
                return;
            }
        };
        match self.requests.release_slot(client, slot) {
            Ok(deliveries) => {
                self.reply(client, envelope);
                self.deliver(deliveries);
                self.publish_slots();
            }
            Err(refusal) => self.refuse(client, envelope, refusal.code, &refusal.message),
        }
    }

    /// `config.commit`: the runtime committed a validated document.
    fn commit(&mut self, client: ClientId, envelope: &Envelope) {
        let document = match wire::read_config_commit(envelope.payload().unwrap_or(&[])) {
            Ok(document) => document,
            Err(reason) => {
                self.refuse(
                    client,
                    envelope,
                    wire::code::UNKNOWN_MEMBER,
                    &format!("the configuration payload did not decode: {reason}"),
                );
                return;
            }
        };
        let decoded = gnoblin_config::Config::from_json_bytes(&document);
        let (config, document) = self.layered(decoded, document);
        // What lies under the file is kept for the next login once the commit is accepted.
        let settings = config
            .is_ok()
            .then(|| self.plugin_settings_beneath_the_file())
            .flatten();
        let keep = self.last_good.clone();
        match self.accept(config, document, keep.as_ref()) {
            Ok(Accepted { revision, notices }) => {
                if let (Some(home), Some(settings)) = (keep.as_ref(), settings) {
                    Self::persist_plugin_settings(home, &settings);
                }
                if let Some(connection) = self.connections.get_mut(&client) {
                    connection.send(&Envelope::reply(
                        wire::NAMESPACE,
                        wire::member::CONFIG_COMMIT,
                        envelope.request_id,
                        wire::committed_payload(revision, &notices),
                    ));
                }
                // A commit made while a reload waits is the runtime's answer to that reload.
                let answers = self.reload.finish(&ReloadVerdict::Accepted { revision, notices });
                self.deliver_replies(answers);
            }
            Err(message) => {
                self.refuse(client, envelope, wire::code::CONFIG_REJECTED, &message);
                let answers = self.reload.finish(&ReloadVerdict::Rejected { message });
                self.deliver_replies(answers);
            }
        }
    }

    /// The document the session applies for the plugin settings layer the plugin host committed. A session with a `config.kdl` lays
    /// each section of the file over that layer, so a setting the file names is the file's whatever a plugin wrote; a
    /// document that did not decode is passed on as it is, to be recorded and reported as before.
    fn layered(
        &mut self,
        decoded: Result<gnoblin_config::Config, String>,
        document: Vec<u8>,
    ) -> (Result<gnoblin_config::Config, String>, Vec<u8>) {
        let (Some(file), Ok(plugin)) = (&mut self.file_config, &decoded) else {
            return (decoded, document);
        };
        file.plugin_settings = Some(plugin.document().clone());
        if !file.active {
            return (decoded, document);
        }
        match layer(file.plugin_settings.as_ref(), file.source.accepted()) {
            Ok(layered) => {
                let bytes = layered.document_json().into_bytes();
                (Ok(layered), bytes)
            }
            Err(report) => (Err(report.to_string()), document),
        }
    }

    /// The plugin settings layer the plugin host committed last, without the sections `config.kdl` names while the session
    /// reads it: what the next login lays the file over. [`None`] in a session that reads no `config.kdl`, before the plugin
    /// host has committed, and when what is left does not validate by itself (said with a warning).
    fn plugin_settings_beneath_the_file(&self) -> Option<gnoblin_config::Config> {
        let file = self.file_config.as_ref()?;
        let settings = file.plugin_settings.as_ref()?;
        let over = if file.active { file.source.accepted() } else { None };
        match beneath(settings, over) {
            Ok(config) => Some(config),
            Err(report) => {
                log::warn!(area = "ipc", %report, "the plugin settings under config.kdl do not validate by themselves; the next login does not keep them");
                None
            }
        }
    }

    /// Keeps `settings` as the plugin settings layer in `home`, for the next login to lay `config.kdl` over. A failed save only
    /// means the next login starts without what the plugins wrote; the session keeps running on it.
    fn persist_plugin_settings(home: &crate::DocumentHome, settings: &gnoblin_config::Config) {
        if let Err(error) = home.save_plugin_settings(settings) {
            log::warn!(area = "ipc", %error, source = %home.source().display(), "the plugin settings could not be kept for the next login");
        }
    }

    /// Accepts `config`, which `document` is the JSON of: records it under the next revision, saves it as the last accepted
    /// document in `keep` (when there is one), and applies every setting a running compositor can apply. Both the runtime's
    /// commits and a `config.kdl` read go through here, so the two cannot apply different things.
    ///
    /// A document that did not decode is recorded, so the revision counts every commit the runtime made, and applies nothing:
    /// the settings keep their last values.
    ///
    /// # Errors
    ///
    /// The reason, when the document asks for something this process cannot run (an X11 session it cannot start): nothing is
    /// recorded or applied, and the last accepted document stays in force.
    fn accept(
        &mut self,
        config: Result<gnoblin_config::Config, String>,
        document: Vec<u8>,
        keep: Option<&crate::DocumentHome>,
    ) -> Result<Accepted, String> {
        // The X11 session the document asks for is worked out before the document is recorded, so
        // settings this process cannot run are refused and the last accepted document stays in force.
        let xwayland = match config.as_ref().map(|config| self.xwayland.desired(config)) {
            Ok(Ok(desired)) => Some(desired),
            Ok(Err(message)) => {
                log::warn!(area = "ipc", %message, "the xwayland settings of the document were refused; the last accepted document stays in force");
                return Err(message);
            }
            // A document that did not decode keeps the X11 session already in force.
            Err(_) => None,
        };
        // The request layer records the document before it is parsed, so the revision counts
        // every commit the runtime made, including one this process cannot decode. The
        // settings object then keeps its last good values.
        let revision = self.requests.commit(document);
        // What the accepted document says that is not in effect: read only when a process
        // starts, or read by nothing. A document that did not decode says nothing new.
        let mut notices = match &config {
            Ok(config) => self.applied.notices(config),
            Err(_) => Vec::new(),
        };
        match config {
            Ok(config) => {
                Self::persist_last_good(keep, &config);
                self.store.publish_settings(&config);
                // Whether Gnoblin's keyring serves the session, for a plugin that must not start a second one (autostart).
                self.store.set_keyring_enabled(
                    config
                        .keyring
                        .as_ref()
                        .and_then(|keyring| keyring.enabled)
                        .unwrap_or(true),
                );
                self.portal.configure(&config);
                crate::portal::report_dialog_style(&config);
                // Reduced motion turns animations off in the compositor loop. A document that
                // does not name the key is not reduced, so it animates as before.
                let reduced_motion = config
                    .appearance
                    .as_ref()
                    .and_then(|appearance| appearance.reduced_motion)
                    .unwrap_or(false);
                self.control.set_reduced_motion(reduced_motion);
                // The output scale and the `output` sections are re-derived from the accepted document and handed to the
                // loop as one request, so the turn that applies them moves the outputs to the new scale in the same
                // transaction as the sections, and a position is checked against the scale it was written for. The
                // sections are the whole truth of the document: a connector whose section is gone goes back to its
                // defaults, and a section for a connector that is not there yet waits for it.
                self.control.set_monitors(
                    crate::monitors::settings_of(&config).global_scale,
                    config.output.clone(),
                );
                // The configuration observer a provider registered (std's) reads the sections it owns (window management,
                // accessibility, the visual bell) from the accepted document, so a reload applies them without a restart.
                self.providers.commit_document(config.document_json());
                // The X11 session follows the accepted document. An unchanged session is left running; a
                // changed one restarts the server only when no X11 client is connected, else it is refused.
                if let Some(desired) = xwayland
                    && let Err(message) = self.xwayland.apply(&self.control, desired)
                {
                    log::warn!(area = "xwayland", %message, "the accepted xwayland settings were not applied; the running X11 session stays");
                    notices.push(wire::ConfigNotice {
                        kind: wire::NoticeKind::RestartRequired,
                        text: format!(
                            "xwayland: not applied, the running X11 session stays: {message}; close the X11 windows and reload again"
                        ),
                    });
                }
                // The keyboard repeat and layouts are applied from the accepted document. A section the
                // document does not name keeps what the seat already has, as at startup.
                if let Some(keyboard) = config.input.as_ref().and_then(|input| input.keyboard.clone()) {
                    self.control.set_keyboard_settings(keyboard);
                }
                // The devices follow the accepted document the way the cursor does: a document with no `input`
                // section is an empty one, which puts every device back to what it started with.
                self.control
                    .set_input_settings(config.input.clone().unwrap_or_default());
                if let Some(sources) = config.input_sources.clone() {
                    self.control.set_input_sources(sources);
                }
                // The cursor is re-derived from the accepted document, as at startup: a document with no
                // `cursor` section gets the defaults, so removing the section restores them.
                self.control.set_cursor_settings(crate::cursor::cursor_settings(
                    config.cursor.clone().unwrap_or_default(),
                ));
                // The guardian records the revision in force (and leaves safe mode on the first user document).
                self.report_accepted(revision);
            }
            Err(reason) => {
                log::warn!(area = "ipc", revision, %reason, "the configuration did not decode; the settings object keeps its last values");
            }
        }
        log::info!(
            area = "ipc",
            revision,
            "a configuration document was accepted; it stays in force until the next one"
        );
        Ok(Accepted { revision, notices })
    }

    /// Tells the guardian that configuration `revision` is in force.
    fn report_accepted(&self, revision: u64) {
        self.reporter
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .write(&gnoblin_proto::report::config_accepted(revision));
    }

    /// Applies the document a session with a `config.kdl` started with, as an accepted document, so every setting a running
    /// compositor applies live is in force before the runtime has committed anything, and keeps it under the file. Only the
    /// file's own document is started this way (see [`IpcServer::start`]).
    fn apply_started(&mut self, started: gnoblin_config::Config) {
        let document = started.document_json().into_bytes();
        let keep = self.last_good.clone();
        if let Err(message) = self.accept(Ok(started), document, keep.as_ref()) {
            log::warn!(area = "ipc", %message, "the document the session started with was not applied");
        }
    }

    /// Reads `config.kdl` and everything it includes again and applies what it says.
    ///
    /// * The file is there and the session was not reading it: the session is a `config.kdl` session from now on, and the
    ///   document is filed under the file.
    /// * The file is gone and the session was reading it: the document goes back to the plugin settings layer,
    ///   and is filed under its home again.
    /// * Otherwise the document is the file's laid over the plugin settings layer; an edit that changes nothing gives no new
    ///   revision and applies nothing but another try of the `output` sections that are not in force.
    ///
    /// The session changes what it reads and where it files the document only once the new document is accepted: a file that
    /// appears broken leaves the session as it was, and nothing that was not accepted is filed anywhere. A file that was
    /// deleted, written again or created while it was read (an editor that saves by deleting it and writing it again) is
    /// read again at once, so the answer is about the file as it is after the read ([`crate::ConfigSource::read_steady`]).
    ///
    /// A problem that leaves no document (a syntax error, a missing include) keeps the running configuration and is the
    /// answer. A section that does not validate keeps the value it had.
    ///
    /// # Errors
    ///
    /// The errors, one per line, when the files leave no document or the document asks for something this process cannot run,
    /// or when the file changed during every one of [`STEADY_READS`] reads.
    fn reload_file(&mut self) -> Result<Accepted, String> {
        let Some(file) = &mut self.file_config else {
            return Err("this session reads no config.kdl".to_owned());
        };
        file.due = None;
        // The plugin host reads its plugin set from the same files, whatever this read makes of them: a block in an included file
        // (or in a new file an include's glob matches) enables a plugin as one in the main file does.
        if let Some(host) = &self.plugin_host {
            host.config_read();
        }
        let path = file.source.path().to_path_buf();
        let mut reads = 0;
        let steady = loop {
            if let Some(steady) = file.source.read_steady(file.source.accepted()) {
                break steady;
            }
            reads += 1;
            if reads == STEADY_READS {
                return Err(format!(
                    "{}: the file was replaced during each of {STEADY_READS} reads; the running configuration stays, and the next change is read again",
                    path.display()
                ));
            }
        };
        let was_active = file.active;
        // The read's watch set is installed, and a file that arrived in a newly found directory meanwhile is read too.
        let (exists, read, watch) = settle(&file.source, file.watcher.as_mut(), steady);
        file.source.record(watch, None);
        let plugin_settings = file.plugin_settings.clone();
        let plugin_settings_home = file.source.plugin_settings_home().cloned();
        let store = file.source.store().cloned();
        if !exists {
            if !was_active {
                let (revision, _) = self.requests.configuration();
                return Ok(Accepted {
                    revision,
                    notices: Vec::new(),
                });
            }
            // The document is the plugin settings layer, filed under its home. A host that has committed nothing has nothing
            // to file, and the home keeps what it had; with no home nothing is kept at all.
            let config = layer(plugin_settings.as_ref(), None).map_err(|report| report.to_string())?;
            let keep = plugin_settings_home.as_ref().filter(|_| plugin_settings.is_some());
            let accepted = self.accept_if_changed(config, keep)?;
            if let Some(file) = &mut self.file_config {
                file.source.forget();
                file.active = false;
            }
            self.last_good = plugin_settings_home;
            log::info!(area = "config", path = %path.display(), "config.kdl is gone; the configuration is the plugin settings layer");
            return Ok(accepted);
        }
        if !was_active {
            log::info!(area = "config", path = %path.display(), "config.kdl appeared; the configuration is read from it");
        }
        let reading = read.inspect_err(
            |message| log::warn!(area = "config", path = %path.display(), %message, "the configuration cannot be read; the running one stays in force"),
        )?;
        // The file's document is kept under the file once there is one (a file that appeared or was repaired after a broken
        // first read). A session that kept no plugin settings layer files it in its store, when it has one.
        let home = match self.last_good.as_ref() {
            Some(home) if home.source() == path => Some(home.clone()),
            Some(home) => Some(home.rekeyed(path.clone())),
            None => store.map(|store| crate::DocumentHome::new(store, path.clone())),
        };
        let layered =
            layer(plugin_settings.as_ref(), Some(reading.config.document())).map_err(|report| report.to_string())?;
        let before = self.requests.configuration().0;
        let accepted = self.accept_if_changed(layered, home.as_ref())?;
        self.last_good = home;
        if let Some(file) = &mut self.file_config {
            file.active = true;
            file.source.record(file.source.watch().clone(), Some(&reading.config));
        }
        let mut notices: Vec<wire::ConfigNotice> = reading
            .notes
            .iter()
            .map(|note| wire::ConfigNotice {
                kind: wire::NoticeKind::NoEffect,
                text: note.clone(),
            })
            .collect();
        if accepted.revision != before {
            for note in &reading.notes {
                log::warn!(area = "config", note = %note, "configuration note");
            }
        }
        notices.extend(accepted.notices);
        Ok(Accepted {
            revision: accepted.revision,
            notices,
        })
    }

    /// Accepts `config` unless it is the document in force: an edit that changes nothing gives no new revision. An accepted
    /// document is kept in `keep`; so is a document in force that is filed under another configuration now (`config.kdl`
    /// appeared or was deleted and says what was in force already), so the store is under the source the session reads.
    ///
    /// The document in force is not applied again, but its `output` sections that are not in force are tried again: a
    /// section an output refused may fit now (a person drove the output at another mode), and the reload is how the person
    /// asks for it. Nothing else is applied again.
    fn accept_if_changed(
        &mut self,
        config: gnoblin_config::Config,
        keep: Option<&crate::DocumentHome>,
    ) -> Result<Accepted, String> {
        let document = config.document_json().into_bytes();
        let (revision, current) = self.requests.configuration();
        if document == current {
            if keep.map(crate::DocumentHome::source) != self.last_good.as_ref().map(crate::DocumentHome::source) {
                Self::persist_last_good(keep, &config);
            }
            self.control.retry_output_sections();
            return Ok(Accepted {
                revision,
                notices: Vec::new(),
            });
        }
        self.accept(Ok(config), document, keep)
    }

    /// Reads the files again when a change that was seen has been quiet for [`DEBOUNCE`].
    fn reload_changed_files(&mut self) {
        let due = self.file_config.as_ref().and_then(|file| file.due);
        if due.is_none_or(|due| Instant::now() < due) {
            return;
        }
        match self.reload_file() {
            Ok(accepted) => log::info!(
                area = "config",
                revision = accepted.revision,
                "config.kdl changed on disk; the configuration was reloaded"
            ),
            Err(message) => {
                log::warn!(area = "config", %message, "config.kdl changed on disk and was not applied; the running configuration stays in force")
            }
        }
        self.flush();
    }

    /// Saves the accepted document in `home`, where the services role reads it at start: the services role decides
    /// `keyring.enabled` from that file before the runtime has committed anything, so a commit that is not saved is invisible
    /// to it. A failed save only means a restart cannot recover this document; the session keeps running on it. With no home
    /// nothing is kept.
    fn persist_last_good(home: Option<&crate::DocumentHome>, config: &gnoblin_config::Config) {
        let Some(home) = home else {
            return;
        };
        if let Err(error) = home.save(config) {
            log::warn!(area = "ipc", %error, source = %home.source().display(), "the accepted configuration could not be saved as last good");
        }
    }

    /// `config.reload`: a privileged caller asks for the configuration to be read again.
    ///
    /// A session with a `config.kdl` answers itself: it reads the files, applies what changed and replies with the revision
    /// and the settings that wait for a restart, or with the errors that kept the running configuration in force.
    ///
    /// Any other session leaves it to the session owner. The compositor does not parse the owner's document, so the answer
    /// waits on the owner, which replies with `config.commit` or `config.reject` on its own connection. With no owner
    /// connected nothing can answer, so the request is refused now rather than held until its deadline.
    fn reload(&mut self, client: ClientId, envelope: &Envelope) {
        if self
            .file_config
            .as_ref()
            .is_some_and(|file| file.active || file.source.exists())
        {
            match self.reload_file() {
                Ok(Accepted { revision, notices }) => {
                    if let Some(connection) = self.connections.get_mut(&client) {
                        connection.send(&Envelope::reply(
                            wire::NAMESPACE,
                            wire::member::CONFIG_RELOAD,
                            envelope.request_id,
                            wire::committed_payload(revision, &notices),
                        ));
                    }
                }
                Err(message) => self.refuse(client, envelope, wire::code::CONFIG_REJECTED, &message),
            }
            return;
        }
        let owner_connected = self
            .connections
            .iter()
            .any(|(other, connection)| *other != client && connection.owner);
        if !owner_connected {
            self.refuse(
                client,
                envelope,
                wire::code::NO_RUNTIME,
                "no session owner is connected, so nothing can reload the configuration",
            );
            return;
        }
        let now = self.now();
        if let Some(generation) = self.reload.request(client, envelope.request_id, now) {
            self.store.request_reload(generation);
        }
    }

    /// `plugin.list`: the plugins of the host the compositor runs in its own process, as the host thread last wrote them.
    fn plugin_list(&mut self, client: ClientId, envelope: &Envelope) {
        let Some(host) = &self.plugin_host else {
            self.refuse(
                client,
                envelope,
                wire::code::NO_PLUGIN_HOST,
                "the compositor runs no plugin host in its own process, so it has no plugin to list",
            );
            return;
        };
        let rows = host.list();
        if let Some(connection) = self.connections.get_mut(&client) {
            connection.send(&Envelope::reply(
                wire::NAMESPACE,
                envelope.member.clone(),
                envelope.request_id,
                wire::plugin_list_payload(&rows),
            ));
        }
    }

    /// `plugin.call`: a call of a plugin's export, queued for the plugin host thread. This thread never waits for it: the host's answer
    /// comes back as [`IpcEvent::PluginCalled`], and [`Dispatcher::plugin_called`] replies.
    fn plugin_call(&mut self, client: ClientId, envelope: &Envelope) {
        let (name, args) = match wire::read_plugin_call(envelope.payload().unwrap_or(&[])) {
            Ok(call) => call,
            Err(reason) => {
                self.refuse(
                    client,
                    envelope,
                    wire::code::UNKNOWN_MEMBER,
                    &format!("the call did not decode: {reason}"),
                );
                return;
            }
        };
        let Some(host) = &self.plugin_host else {
            self.refuse(
                client,
                envelope,
                wire::code::NO_PLUGIN_HOST,
                "the compositor runs no plugin host in its own process, so it has no plugin to call",
            );
            return;
        };
        let answers = self.answers.clone();
        let (namespace, member, request_id) =
            (envelope.namespace.clone(), envelope.member.clone(), envelope.request_id);
        host.call(
            name,
            args,
            Box::new(move |outcome| {
                // The dispatcher may have stopped meanwhile; the caller's connection ended with it.
                let _ = answers.send(IpcEvent::PluginCalled {
                    client,
                    namespace,
                    member,
                    request_id,
                    outcome,
                });
            }),
        );
    }

    /// The plugin host's answer to a `plugin.call`: the export's answer, or a refusal that says no plugin holds the name or how the
    /// export failed.
    fn plugin_called(
        &mut self,
        client: ClientId,
        namespace: String,
        member: String,
        request_id: u64,
        outcome: Result<String, String>,
    ) {
        let Some(connection) = self.connections.get_mut(&client) else {
            return;
        };
        let frame = match outcome {
            Ok(answer) => Envelope::reply(namespace, member, request_id, wire::plugin_call_payload(&answer)),
            Err(message) => Envelope::error(namespace, member, request_id, wire::code::PLUGIN_CALL_FAILED, &message),
        };
        connection.send(&frame);
    }

    /// `config.reject`: the runtime refused the document it was asked to reload.
    ///
    /// Every caller waiting on that reload is answered with the runtime's diagnostic. The
    /// last accepted document stays in force, because nothing here replaces it.
    fn reject(&mut self, client: ClientId, envelope: &Envelope) {
        let message = match wire::read_config_reject(envelope.payload().unwrap_or(&[])) {
            Ok(message) => message,
            Err(reason) => {
                self.refuse(
                    client,
                    envelope,
                    wire::code::UNKNOWN_MEMBER,
                    &format!("the rejection did not decode: {reason}"),
                );
                return;
            }
        };
        log::warn!(
            area = "ipc",
            %message,
            "the runtime refused the configuration reload; the last accepted document stays in force"
        );
        let answers = self.reload.finish(&ReloadVerdict::Rejected {
            message: message.clone(),
        });
        self.deliver_replies(answers);
        if let Some(connection) = self.connections.get_mut(&client) {
            connection.send(&Envelope::reply(
                wire::NAMESPACE,
                wire::member::CONFIG_REJECT,
                envelope.request_id,
                Vec::new(),
            ));
        }
    }

    /// `config.current`: the last document this process accepted.
    fn configuration(&mut self, client: ClientId, envelope: &Envelope) {
        let (revision, document) = self.requests.configuration();
        let payload = wire::configuration_payload(revision, document);
        if let Some(connection) = self.connections.get_mut(&client) {
            connection.send(&Envelope::reply(
                wire::NAMESPACE,
                wire::member::CONFIG_CURRENT,
                envelope.request_id,
                payload,
            ));
        }
    }

    /// Serves the `tree` namespace. Every member is answered on the connection that sent it.
    fn tree_request(&mut self, client: ClientId, envelope: &Envelope) {
        match envelope.member.as_str() {
            tree_host::member::ATTACH => self.tree_attach(client, envelope),
            tree_host::member::TRANSACT => self.tree_transact(client, envelope),
            _ => self.refuse(
                client,
                envelope,
                wire::code::UNKNOWN_MEMBER,
                "this connection does not serve that member",
            ),
        }
    }

    /// `attach`: queued for the frame, which decides it at the current serial. The answer and
    /// the snapshot follow in `tree_attached`, so the plugin has a whole tree before any change.
    fn tree_attach(&mut self, client: ClientId, envelope: &Envelope) {
        let Some(args) = envelope.payload_as::<AttachArgs>() else {
            self.refuse(client, envelope, MALFORMED, "the attach arguments do not decode");
            return;
        };
        if args.version != tree_host::VERSION {
            let message = format!("tree version {} is not served", args.version);
            self.refuse(client, envelope, MALFORMED, &message);
            return;
        }
        let Some(mode) = AttachMode::parse(&args.mode) else {
            let message = format!("tree attach mode `{}` is not served", args.mode);
            self.refuse(client, envelope, MALFORMED, &message);
            return;
        };
        let is_owner = self.is_owner(client);
        self.tree.attach(client, envelope.request_id, is_owner, mode);
    }

    /// `transact`: refused at once when the dispatcher can decide it; otherwise `tree_reply`
    /// answers once the frame applies it, after the changes it published.
    fn tree_transact(&mut self, client: ClientId, envelope: &Envelope) {
        let Some(args) = envelope.payload_as::<TransactArgs>() else {
            self.refuse(client, envelope, MALFORMED, "the transact arguments do not decode");
            return;
        };
        if let Some(reply) = self.tree.transact(client, envelope.request_id, args) {
            self.answer_transact(client, envelope.request_id, &reply);
        }
    }

    /// Sends the answer to a `transact`: the verdict and the serial it was decided at.
    fn answer_transact(&mut self, client: ClientId, request_id: u64, reply: &TreeReply) {
        let Some(connection) = self.connections.get_mut(&client) else {
            return;
        };
        connection.send(&TreeMessage::replied(request_id, reply).into_envelope());
    }

    /// The frame told the connection something about the tree: a batch it applied, the outcome of a queued attach or the
    /// answer to a queued transaction. Its messages go out in the order the tree host puts them
    /// ([`TreeDelivery::into_messages`]), which is the order an in-process plugin hears them in.
    fn tree_delivered(&mut self, client: ClientId, delivery: TreeDelivery) {
        let Some(connection) = self.connections.get_mut(&client) else {
            return;
        };
        for message in delivery.into_messages() {
            connection.send(&message.into_envelope());
        }
    }

    /// Answers `capture.screen` with one PNG of the first output.
    ///
    /// The picture is the frame the compositor composed (`mode * supersample` pixels on each axis); a payload of
    /// [`wire::CAPTURE_DISPLAY`] asks for the frame as the display shows it, at the output's mode. Any other payload
    /// is refused as malformed.
    ///
    /// The lock is asked first: a locked or embargoed session is refused before any pixel is read, and the loop
    /// asks it again at the moment it reads them, because the snapshot this handler checked can be an instant old. The
    /// picture comes from the backend's screenshot, which applies the configured secure treatment to secure layers,
    /// so a masked or omitted layer never reaches the PNG.
    fn capture_screen(&mut self, client: ClientId, envelope: &Envelope) {
        let display = match envelope.payload().unwrap_or(&[]) {
            [] => false,
            payload if payload == wire::CAPTURE_DISPLAY => true,
            _ => {
                return self.refuse(
                    client,
                    envelope,
                    MALFORMED,
                    "a capture.screen payload is empty or `display`",
                );
            }
        };
        // Headroom for the envelope around the payload, so the reply still fits one frame.
        const ENVELOPE_HEADROOM: usize = 4096;
        let snapshot = match self.observation.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        let output = match still::choose_output(snapshot.lock_active(), snapshot.capture_allowed(), snapshot.outputs())
        {
            Ok(output) => output,
            Err(refusal) => {
                let (code, message) = capture_refusal(refusal);
                return self.refuse(client, envelope, code, message);
            }
        };
        // The snapshot above can be an instant old, so the loop asks the lock again when it reads the pixels.
        let image = match self.control.capture_guarded(output, display) {
            Ok(image) => image,
            Err(refusal) => {
                let (code, message) = capture_refusal(match refusal {
                    gnoblin_wayland::ShotRefusal::Locked => Refusal::Locked,
                    gnoblin_wayland::ShotRefusal::Unavailable => Refusal::Unavailable,
                });
                return self.refuse(client, envelope, code, message);
            }
        };
        let max_len = gnoblin_proto::MAX_FRAME_LEN - ENVELOPE_HEADROOM;
        match still::encode_png(image.size(), image.stride(), image.data(), max_len) {
            Ok(png) => {
                if let Some(connection) = self.connections.get_mut(&client) {
                    connection.send(&Envelope::reply(
                        wire::NAMESPACE,
                        wire::member::CAPTURE_SCREEN,
                        envelope.request_id,
                        png,
                    ));
                }
            }
            Err(refusal) => {
                let (code, message) = capture_refusal(refusal);
                self.refuse(client, envelope, code, message);
            }
        }
    }

    /// Answers a consent member: the payload when the call succeeded, the refusal when it did not.
    fn consent_answer(
        &mut self,
        client: ClientId,
        envelope: &Envelope,
        outcome: Result<Vec<u8>, super::consent::Refusal>,
    ) {
        match outcome {
            Ok(payload) => {
                if let Some(connection) = self.connections.get_mut(&client) {
                    connection.send(&Envelope::reply(
                        wire::NAMESPACE,
                        envelope.member.clone(),
                        envelope.request_id,
                        payload,
                    ));
                }
            }
            Err(refused) => self.refuse(client, envelope, refused.code, &refused.message),
        }
    }

    /// Reads the one session name a consent member carries, refusing a payload that does not decode.
    fn consent_session(&mut self, client: ClientId, envelope: &Envelope) -> Option<String> {
        match wire::read_session(envelope.payload().unwrap_or(&[])) {
            Ok(session) => Some(session),
            Err(reason) => {
                self.refuse(
                    client,
                    envelope,
                    MALFORMED,
                    &format!("the session name did not decode: {reason}"),
                );
                None
            }
        }
    }

    /// `remote.grant`: the user approved a remote desktop session, so the endpoint lets that
    /// session's EIS connection inject the devices the approval names.
    fn remote_grant(&mut self, client: ClientId, envelope: &Envelope) {
        match wire::read_remote_grant(envelope.payload().unwrap_or(&[])) {
            Ok((session, devices)) => {
                let outcome = self.consent.remote_grant(client, &session, devices);
                self.consent_answer(client, envelope, outcome.map(|()| Vec::new()));
            }
            Err(reason) => self.refuse(
                client,
                envelope,
                MALFORMED,
                &format!("the remote grant did not decode: {reason}"),
            ),
        }
    }

    /// `remote.refuse`: the user refused a remote desktop session.
    fn remote_refuse(&mut self, client: ClientId, envelope: &Envelope) {
        let Some(session) = self.consent_session(client, envelope) else {
            return;
        };
        let outcome = self.consent.remote_refuse(client, &session);
        self.consent_answer(client, envelope, outcome.map(|()| Vec::new()));
    }

    /// `remote.connect`: the one-shot EIS socket of an approved session. The reply carries its
    /// path, which the portal connects to and passes on as the app's descriptor.
    fn remote_connect(&mut self, client: ClientId, envelope: &Envelope) {
        let Some(session) = self.consent_session(client, envelope) else {
            return;
        };
        let snapshot = match self.observation.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        let outcome = self
            .consent
            .remote_connect(client, &session, &snapshot)
            .map(|path| wire::remote_socket_payload(&path));
        self.consent_answer(client, envelope, outcome);
    }

    /// `remote.end`: a remote desktop session is over.
    fn remote_end(&mut self, client: ClientId, envelope: &Envelope) {
        let Some(session) = self.consent_session(client, envelope) else {
            return;
        };
        let outcome = self.consent.remote_end(client, &session);
        self.consent_answer(client, envelope, outcome.map(|()| Vec::new()));
    }

    /// `cast.grant`: the user approved a screen cast of one source, an output, a View or a window.
    fn cast_grant(&mut self, client: ClientId, envelope: &Envelope) {
        match wire::read_cast_grant(envelope.payload().unwrap_or(&[])) {
            Ok((session, source)) => {
                // A window is approved only when the user was asked about that window and allowed it: the
                // compositor's own record of the question, never the portal's say-so.
                if let wire::CastSource::Window(window) = source
                    && !self.portal.take_window_consent(client, WindowId::new(window))
                {
                    self.refuse(
                        client,
                        envelope,
                        wire::code::NO_CONSENT,
                        &format!("the user was not asked to share window {window}, or did not allow it"),
                    );
                    return;
                }
                let outcome = self.consent.cast_grant(client, &session, source);
                self.consent_answer(client, envelope, outcome.map(|()| Vec::new()));
            }
            Err(reason) => self.refuse(
                client,
                envelope,
                MALFORMED,
                &format!("the cast grant did not decode: {reason}"),
            ),
        }
    }

    /// `cast.start`: the PipeWire stream of an approved screen cast. The loop that owns the
    /// stream answers within its own deadline, so the reply names the node or the reason not.
    fn cast_start(&mut self, client: ClientId, envelope: &Envelope) {
        let Some(session) = self.consent_session(client, envelope) else {
            return;
        };
        let snapshot = match self.observation.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        let outcome = self
            .consent
            .cast_start(client, &session, &snapshot, &self.control)
            .map(|stream| wire::cast_stream_payload(&stream));
        self.consent_answer(client, envelope, outcome);
    }

    /// `cast.end`: a screen cast is over, and its stream with it.
    fn cast_end(&mut self, client: ClientId, envelope: &Envelope) {
        let Some(session) = self.consent_session(client, envelope) else {
            return;
        };
        let outcome = self.consent.cast_end(client, &session, &self.control);
        self.consent_answer(client, envelope, outcome.map(|()| Vec::new()));
    }

    /// `output.add`: a new virtual output of the size and scale the payload names. The reply names its number and
    /// connector; the backend connects it and the graph publishes its object on the loop's next turn.
    fn output_add(&mut self, client: ClientId, envelope: &Envelope) {
        let (width, height, percent) = match wire::read_output_add(envelope.payload().unwrap_or(&[])) {
            Ok(request) => request,
            Err(reason) => {
                self.refuse(
                    client,
                    envelope,
                    MALFORMED,
                    &format!("the output.add payload did not decode: {reason}"),
                );
                return;
            }
        };
        if let Err(message) = virtual_output_request(width, height, percent) {
            self.refuse(client, envelope, MALFORMED, &message);
            return;
        }
        let mode = gnoblin_output::DisplayMode::new(width, height, VIRTUAL_OUTPUT_REFRESH);
        match self
            .control
            .add_virtual_output(mode, gnoblin_types::Scale::from_percent(percent))
        {
            Some(Ok((output, connector))) => {
                let row = wire::OutputRow {
                    number: output.get(),
                    connector,
                    object: 0,
                };
                if let Some(connection) = self.connections.get_mut(&client) {
                    connection.send(&Envelope::reply(
                        wire::NAMESPACE,
                        envelope.member.clone(),
                        envelope.request_id,
                        wire::output_added_payload(&row),
                    ));
                }
            }
            Some(Err(error)) => self.refuse(client, envelope, virtual_output_code(&error), &error.to_string()),
            None => self.refuse(client, envelope, wire::code::CAPTURE_UNAVAILABLE, LOOP_SILENT),
        }
    }

    /// `output.remove`: the virtual output the payload numbers is disconnected; the graph closes its object on the loop's
    /// next turn.
    fn output_remove(&mut self, client: ClientId, envelope: &Envelope) {
        let number = match wire::read_output_remove(envelope.payload().unwrap_or(&[])) {
            Ok(number) => number,
            Err(reason) => {
                self.refuse(
                    client,
                    envelope,
                    MALFORMED,
                    &format!("the output.remove payload did not decode: {reason}"),
                );
                return;
            }
        };
        match self.control.remove_virtual_output(gnoblin_types::OutputId::new(number)) {
            Some(Ok(())) => self.reply(client, envelope),
            Some(Err(error)) => self.refuse(client, envelope, virtual_output_code(&error), &error.to_string()),
            None => self.refuse(client, envelope, wire::code::CAPTURE_UNAVAILABLE, LOOP_SILENT),
        }
    }

    /// `output.list`: every output the graph publishes, with its number, connector and object.
    fn output_list(&mut self, client: ClientId, envelope: &Envelope) {
        let rows: Vec<wire::OutputRow> = self
            .store
            .published_outputs()
            .map(|(output, connector, object)| wire::OutputRow {
                number: output.get(),
                connector: connector.to_owned(),
                object: object.get(),
            })
            .collect();
        if let Some(connection) = self.connections.get_mut(&client) {
            connection.send(&Envelope::reply(
                wire::NAMESPACE,
                envelope.member.clone(),
                envelope.request_id,
                wire::output_list_payload(&rows),
            ));
        }
    }

    /// Answer a member that succeeded and has nothing to carry.
    fn reply(&mut self, client: ClientId, envelope: &Envelope) {
        if let Some(connection) = self.connections.get_mut(&client) {
            connection.send(&Envelope::reply(
                wire::NAMESPACE,
                envelope.member.clone(),
                envelope.request_id,
                Vec::new(),
            ));
        }
    }

    /// `object.subscribe`: the snapshot now, every later diff in order.
    fn subscribe(&mut self, client: ClientId, envelope: &Envelope) {
        let Some(connection) = self.connections.get_mut(&client) else {
            return;
        };
        let filter = match wire::read_subscribe(envelope.payload().unwrap_or(&[])) {
            Ok(filter) => filter,
            Err(reason) => {
                let refusal = refusal(
                    envelope,
                    wire::code::UNKNOWN_MEMBER,
                    &format!("the subscribe payload did not decode: {reason}"),
                );
                connection.send(&refusal);
                return;
            }
        };
        let subscription = self.store.subscribe(filter);
        // Queueing the snapshot before the subscription is registered is what makes
        // the late-subscriber rule hold on the wire: no diff can precede it.
        connection.send(&Envelope::reply(
            wire::NAMESPACE,
            wire::member::SUBSCRIBE,
            envelope.request_id,
            wire::snapshot_payload(subscription.snapshot()),
        ));
        connection.subscriptions.push(subscription);
    }

    /// `object.call`: the operation now, its one completion when it has happened.
    fn call(&mut self, client: ClientId, envelope: &Envelope) {
        let (object, method, arguments) = match wire::read_call(envelope.payload().unwrap_or(&[])) {
            Ok(call) => call,
            Err(reason) => {
                self.refuse(
                    client,
                    envelope,
                    wire::code::UNKNOWN_MEMBER,
                    &format!("the call payload did not decode: {reason}"),
                );
                return;
            }
        };
        let ty = self
            .store
            .graph()
            .object(object)
            .map(|live| live.ty().name().to_owned());
        let window = self.store.window_of(object);
        let workspace = self.store.workspace_of(object);
        let output = self.store.output_of(object);
        match (ty, window, workspace, output) {
            (Some(ty), Some(window), _, _) if ty == "window" && method == "focus" => {
                self.focus(client, envelope, object, &method, &arguments, window);
            }
            (Some(ty), Some(window), _, _) if ty == "window" && method == "present" => {
                self.present_call(client, envelope, object, &method, &arguments, window);
            }
            (Some(ty), Some(window), _, _) if ty == "window" && method == "request_menu" => {
                self.request_menu_call(client, envelope, object, &method, &arguments, window);
            }
            (Some(ty), Some(window), _, _) if ty == "window" && method == "kill" => {
                self.kill(client, envelope, object, &method, &arguments, window);
            }
            (Some(ty), Some(window), _, _)
                if ty == "window"
                    && matches!(
                        method.as_str(),
                        "close"
                            | "set_minimized"
                            | "set_maximized"
                            | "set_fullscreen"
                            | "move"
                            | "resize"
                            | "set_workspace"
                            | "set_output"
                    ) =>
            {
                self.window_control_call(client, envelope, object, &method, &arguments, window);
            }
            (Some(ty), Some(window), _, _)
                if ty == "window"
                    && matches!(
                        method.as_str(),
                        "set_opacity" | "set_scale" | "set_offset" | "reset_visuals"
                    ) =>
            {
                self.window_visual_call(client, envelope, object, &method, &arguments, window);
            }
            (Some(ty), _, _, _) if ty == "session" && method == "logout" => {
                self.session_call(client, envelope, object, &method, &arguments);
            }
            (Some(ty), _, _, _) if ty == "session" && power_verb(&method).is_some() => {
                if let Some(verb) = power_verb(&method) {
                    self.power_call(client, envelope, object, verb, &arguments);
                }
            }
            (Some(ty), _, _, _)
                if ty == "session"
                    && matches!(
                        method.as_str(),
                        "relay_sleep" | "relay_lock" | "delay_sleep" | "release_sleep_delay"
                    ) =>
            {
                self.sleep_call(client, envelope, object, &method, &arguments);
            }
            (Some(ty), _, _, _) if ty == "idle" && (method == "inhibit" || method == "uninhibit") => {
                self.idle_call(client, envelope, object, &method, &arguments);
            }
            (Some(ty), _, _, _) if ty == "input_devices" && (method == "set" || method == "clear") => {
                self.device_settings_call(client, envelope, object, &method, &arguments);
            }
            (Some(_), _, _, Some((output, _))) if method == "apply" => {
                self.output_apply_call(client, envelope, object, &method, &arguments, output);
            }
            (None, _, _, _) => self.refuse(
                client,
                envelope,
                wire::code::OBJECT_UNKNOWN,
                &format!("no live object has identity {}", object.get()),
            ),
            (Some(_), None, None, None) => self.refuse(
                client,
                envelope,
                wire::code::UNKNOWN_MEMBER,
                "this object is not a window, workspace or output, and this build serves no method on it",
            ),
            (Some(_), _, _, _) => self.refuse(
                client,
                envelope,
                wire::code::UNKNOWN_MEMBER,
                "this build does not serve that method on that object",
            ),
        }
    }

    /// Serves `window.focus`: the graph issues the operation, the loop decides.
    fn focus(
        &mut self,
        client: ClientId,
        envelope: &Envelope,
        object: gnoblin_types::ObjectId,
        method: &str,
        arguments: &gnoblin_model::Fields,
        window: gnoblin_types::WindowId,
    ) {
        let operation = match self.store.graph_mut().call(object, method, arguments.clone()) {
            Ok(operation) => operation,
            Err(error) => {
                let code = refusal_code(&error);
                self.refuse(client, envelope, code, &error.to_string());
                return;
            }
        };
        if let Some(connection) = self.connections.get_mut(&client) {
            connection.send(&Envelope::reply(
                wire::NAMESPACE,
                wire::member::CALL,
                envelope.request_id,
                operation.id().get().to_be_bytes().to_vec(),
            ));
        }
        // Focus policy decides, and it decides in the loop: the answer is whether the
        // window holds focus now, so the diff this caused is published before the
        // completion reaches the client.
        let granted = self.control.focus(window);
        self.sync();
        let outcome = match granted {
            // The window closed while the request was on its way, so the call has no
            // window to have focused. The close may already have finished the
            // operation with the same code, which the graph then refuses.
            Some(_) if self.store.graph().object(object).is_none() => Some(OperationOutcome::Failed(OBJECT_GONE)),
            // `Some(false)` is the policy declining, which the client learns from the
            // `focused` property rather than from a failed operation: the request was
            // carried out, the answer was no.
            Some(_) => Some(OperationOutcome::Done),
            // The loop did not answer, which means it is stopping. The connection ends
            // with the process, so the operation is left pending rather than given an
            // outcome this server would have invented.
            None => None,
        };
        if let Some(outcome) = outcome {
            let _ = self.store.graph_mut().complete(operation.id(), outcome);
        }
    }

    /// Serves `window.present`: the loop decides whether the window may take focus now, and
    /// the operation completes `done` only once the window holds focus. A closed window fails
    /// `not-found`, a refused or locked session `denied`, and a window that never became
    /// shown or stayed under input before about [`PRESENT_DEADLINE`] fails `busy`. A single
    /// ask may itself wait up to the control timeout, so the bound is a start deadline.
    fn present_call(
        &mut self,
        client: ClientId,
        envelope: &Envelope,
        object: gnoblin_types::ObjectId,
        method: &str,
        arguments: &gnoblin_model::Fields,
        window: gnoblin_types::WindowId,
    ) {
        let operation = match self.store.graph_mut().call(object, method, arguments.clone()) {
            Ok(operation) => operation,
            Err(error) => {
                let code = refusal_code(&error);
                self.refuse(client, envelope, code, &error.to_string());
                return;
            }
        };
        self.reply_with_operation(client, envelope, &operation);
        let deadline = Instant::now() + PRESENT_DEADLINE;
        let outcome = loop {
            // Check before asking, not only after an answer: a slow ask must not start past
            // the deadline and push the whole call past the advertised five seconds.
            if Instant::now() >= deadline {
                break OperationOutcome::Failed(BUSY);
            }
            let answer = self.control.present(window);
            self.sync();
            match answer {
                // The window closed while the request waited, so there is nothing to focus.
                Some(PresentAnswer::Gone) => break OperationOutcome::Failed(NOT_FOUND),
                Some(PresentAnswer::Locked | PresentAnswer::Focused(false)) => {
                    break OperationOutcome::Failed(DENIED);
                }
                Some(PresentAnswer::Focused(true)) => break OperationOutcome::Done,
                // The window is not shown yet, or the user is typing: ask again until the
                // deadline, then give up rather than steal focus mid-keystroke.
                Some(PresentAnswer::NotShown | PresentAnswer::Typing) => {
                    if Instant::now() >= deadline {
                        break OperationOutcome::Failed(BUSY);
                    }
                    std::thread::sleep(PRESENT_RETRY);
                }
                // The loop did not answer, which means it is stopping; the operation stays
                // pending rather than being given an outcome this server would invent.
                None => return,
            }
        };
        self.finish(object, &operation, Some(outcome));
    }

    /// Serves `session.logout`: the loop is asked to stop and the session ends as a logout. The
    /// operation completes `done` once the request is taken. The socket may close before the
    /// caller reads the reply, because the session is ending.
    fn session_call(
        &mut self,
        client: ClientId,
        envelope: &Envelope,
        object: gnoblin_types::ObjectId,
        method: &str,
        arguments: &gnoblin_model::Fields,
    ) {
        let operation = match self.store.graph_mut().call(object, method, arguments.clone()) {
            Ok(operation) => operation,
            Err(error) => {
                let code = refusal_code(&error);
                self.refuse(client, envelope, code, &error.to_string());
                return;
            }
        };
        self.reply_with_operation(client, envelope, &operation);
        self.control.logout();
        self.finish(object, &operation, Some(OperationOutcome::Done));
    }

    /// Runs a power verb through the backend this session was started with. The call is
    /// recorded as an operation like the others: the backend's answer completes it, and a
    /// refusal reaches the caller under the code the error carries.
    fn power_call(
        &mut self,
        client: ClientId,
        envelope: &Envelope,
        object: gnoblin_types::ObjectId,
        verb: gnoblin_model::PowerVerb,
        arguments: &gnoblin_model::Fields,
    ) {
        let operation = match self.store.graph_mut().call(object, verb.name(), arguments.clone()) {
            Ok(operation) => operation,
            Err(error) => {
                let code = refusal_code(&error);
                self.refuse(client, envelope, code, &error.to_string());
                return;
            }
        };
        self.reply_with_operation(client, envelope, &operation);
        let outcome = match self.power.as_mut() {
            Some(backend) => match backend.perform(verb) {
                Ok(()) => OperationOutcome::Done,
                Err(error) => {
                    log::warn!(area = "ipc", %error, "power verb refused");
                    OperationOutcome::Failed(error.code())
                }
            },
            None => OperationOutcome::Failed(POWER_UNAVAILABLE),
        };
        self.finish(object, &operation, Some(outcome));
    }

    /// Serves `idle.inhibit` and `idle.uninhibit`: one named hold on idle notifications is
    /// added or removed. The hold belongs to the calling connection: the name is scoped to it,
    /// `uninhibit` releases only its own, and the connection's ending releases the rest
    /// (`Dispatcher::close` and `Dispatcher::lost`). The hold is recorded on the compositor's
    /// idle tables, so the next snapshot publishes the new `inhibitors` count.
    fn idle_call(
        &mut self,
        client: ClientId,
        envelope: &Envelope,
        object: gnoblin_types::ObjectId,
        method: &str,
        arguments: &gnoblin_model::Fields,
    ) {
        let operation = match self.store.graph_mut().call(object, method, arguments.clone()) {
            Ok(operation) => operation,
            Err(error) => {
                let code = refusal_code(&error);
                self.refuse(client, envelope, code, &error.to_string());
                return;
            }
        };
        self.reply_with_operation(client, envelope, &operation);
        let outcome = match text_argument(arguments, "holder") {
            Some(holder) => match self.control.idle_hold(client, &holder, method == "inhibit") {
                Some(Ok(_)) => OperationOutcome::Done,
                Some(Err(_)) => OperationOutcome::Failed(TOO_MANY_INHIBITORS),
                None => OperationOutcome::Failed(IDLE_UNAVAILABLE),
            },
            None => OperationOutcome::Failed(IDLE_UNAVAILABLE),
        };
        self.sync();
        self.finish(object, &operation, Some(outcome));
    }

    /// Serves the `session` members the services role relays logind through (`relay_sleep`, `relay_lock`) and the sleep
    /// delays (`delay_sleep`, `release_sleep_delay`), for the session owner's connections only. A relay raises the plugins'
    /// signal and decides nothing else. `relay_sleep(true)`'s operation is the one that waits: [`SleepGate`] finishes it
    /// once no delay stands and no lock is between states, which [`Dispatcher::settle_sleep`] checks after every change.
    fn sleep_call(
        &mut self,
        client: ClientId,
        envelope: &Envelope,
        object: gnoblin_types::ObjectId,
        method: &str,
        arguments: &gnoblin_model::Fields,
    ) {
        if !self.is_owner(client) {
            self.refuse(
                client,
                envelope,
                wire::code::DENIED,
                &format!("`session.{method}` needs the session owner's connection, which this connection is not"),
            );
            return;
        }
        let operation = match self.store.graph_mut().call(object, method, arguments.clone()) {
            Ok(operation) => operation,
            Err(error) => {
                let code = refusal_code(&error);
                self.refuse(client, envelope, code, &error.to_string());
                return;
            }
        };
        self.reply_with_operation(client, envelope, &operation);
        let flag = |name: &str| matches!(arguments.get(name), Some(gnoblin_model::Value::Bool(true)));
        match method {
            "relay_sleep" if flag("starting") => {
                self.store.relay(Relayed::BeforeSleep);
                if let Some(superseded) = self.sleep.wait(operation) {
                    self.finish(superseded.object(), &superseded, Some(OperationOutcome::Done));
                }
                self.settle_sleep();
                return;
            }
            "relay_sleep" => {
                if let Some(open) = self.sleep.end() {
                    log::warn!(area = "ipc", holders = ?self.sleep.holders(),
                        lock = ?self.store.lock_state(),
                        "the machine slept before the session was ready for it: logind's delay ran out first"
                    );
                    self.finish(open.object(), &open, Some(OperationOutcome::Done));
                }
                self.store.relay(Relayed::AfterSleep);
            }
            "relay_lock" if flag("locking") => self.store.relay(Relayed::LockRequested),
            "relay_lock" => self.store.relay(Relayed::UnlockRequested),
            _ => {
                let delaying = method == "delay_sleep";
                let outcome = match text_argument(arguments, "holder") {
                    Some(holder) if delaying => match self.sleep.delay(client, &holder) {
                        Ok(()) => OperationOutcome::Done,
                        Err(_) => OperationOutcome::Failed(TOO_MANY_SLEEP_DELAYS),
                    },
                    Some(holder) => {
                        self.sleep.release(client, &holder);
                        OperationOutcome::Done
                    }
                    None => OperationOutcome::Failed(MISSING_HOLDER),
                };
                self.finish(object, &operation, Some(outcome));
                self.settle_sleep();
                return;
            }
        }
        self.finish(object, &operation, Some(OperationOutcome::Done));
    }

    /// Finishes the announced sleep's operation once the session may sleep: no delay stands and the published lock is not
    /// between states. Called after every change either depends on: a snapshot, a delay released, a connection gone.
    fn settle_sleep(&mut self) {
        if let Some(ready) = self.sleep.ready(self.store.lock_state()) {
            self.finish(ready.object(), &ready, Some(OperationOutcome::Done));
        }
    }

    /// Serves `input_devices.set` and `input_devices.clear` for the session owner's connections: the entry is recorded under the
    /// calling connection, the whole list of entries is handed to the backend's devices from the loop's next turn, and the
    /// `devices` property says what is in force. An entry ends with its connection (`Dispatcher::close` and
    /// `Dispatcher::lost`).
    fn device_settings_call(
        &mut self,
        client: ClientId,
        envelope: &Envelope,
        object: gnoblin_types::ObjectId,
        method: &str,
        arguments: &gnoblin_model::Fields,
    ) {
        if !self.is_owner(client) {
            self.refuse(
                client,
                envelope,
                wire::code::DENIED,
                &format!("`input_devices.{method}` needs the session owner's connection, which this connection is not"),
            );
            return;
        }
        let operation = match self.store.graph_mut().call(object, method, arguments.clone()) {
            Ok(operation) => operation,
            Err(error) => {
                let code = refusal_code(&error);
                self.refuse(client, envelope, code, &error.to_string());
                return;
            }
        };
        self.reply_with_operation(client, envelope, &operation);
        let owner = text_argument(arguments, "owner").unwrap_or_default();
        let device = text_argument(arguments, "device").unwrap_or_default();
        let outcome = if method == "set" {
            let settings = text_argument(arguments, "settings").unwrap_or_default();
            match self.devices.set(client, &owner, &device, &settings) {
                Ok(()) => {
                    self.publish_device_entries();
                    OperationOutcome::Done
                }
                Err(reason) => {
                    log::warn!(area = "input", %owner, %device, %reason, "a per-device input setting was refused");
                    OperationOutcome::Failed(INVALID_DEVICE_SETTINGS)
                }
            }
        } else {
            if self.devices.clear(client, &owner, &device) {
                self.publish_device_entries();
            }
            OperationOutcome::Done
        };
        self.sync();
        self.finish(object, &operation, Some(outcome));
    }

    /// Hands the backend the per-device entries in force and publishes the devices they name.
    fn publish_device_entries(&mut self) {
        self.control.set_device_overrides(self.devices.overrides());
        self.store.publish_device_entries(self.devices.devices());
    }

    /// Serves `window.kill`: the window's client process is sent SIGKILL, whatever its
    /// state, so an unresponsive window is not the only one that can be killed. Refused
    /// when the window is gone, its process is unknown or its client has disconnected,
    /// the pid now names another process than the one that connected, or the pid is the
    /// compositor's own or init's, since those are never a client.
    fn kill(
        &mut self,
        client: ClientId,
        envelope: &Envelope,
        object: gnoblin_types::ObjectId,
        method: &str,
        arguments: &gnoblin_model::Fields,
        window: gnoblin_types::WindowId,
    ) {
        let identity = match self.control.window_process(window) {
            None => {
                self.refuse(
                    client,
                    envelope,
                    wire::code::OBJECT_UNKNOWN,
                    "kill: the compositor did not answer in time",
                );
                return;
            }
            Some(None) => {
                self.refuse(client, envelope, wire::code::OBJECT_UNKNOWN, "kill: window not found");
                return;
            }
            Some(Some(WindowProcess::Unknown)) => {
                self.refuse(
                    client,
                    envelope,
                    wire::code::UNKNOWN_MEMBER,
                    "kill: the window's pid is unknown",
                );
                return;
            }
            Some(Some(WindowProcess::Disconnected)) => {
                self.refuse(
                    client,
                    envelope,
                    wire::code::PROCESS_CHANGED,
                    "kill: the window's client has disconnected",
                );
                return;
            }
            Some(Some(WindowProcess::Connected(identity))) => identity,
        };
        let target = match identity.kill_target() {
            Ok(target) => target,
            Err(KillRefusal::Unkillable) => {
                self.refuse(
                    client,
                    envelope,
                    wire::code::UNKNOWN_MEMBER,
                    "kill: refuses the compositor's own process and init",
                );
                return;
            }
            Err(KillRefusal::Changed) => {
                self.refuse(
                    client,
                    envelope,
                    wire::code::PROCESS_CHANGED,
                    "kill: the window's process has exited or changed",
                );
                return;
            }
        };
        let operation = match self.store.graph_mut().call(object, method, arguments.clone()) {
            Ok(operation) => operation,
            Err(error) => {
                let code = refusal_code(&error);
                self.refuse(client, envelope, code, &error.to_string());
                return;
            }
        };
        self.reply_with_operation(client, envelope, &operation);
        // The signal goes through the pidfd the target holds, so it cannot land on a process that took the pid after
        // the check; a process that has already exited fails it instead.
        let outcome = if target.kill() {
            OperationOutcome::Done
        } else {
            OperationOutcome::Failed(OBJECT_GONE)
        };
        self.finish(object, &operation, Some(outcome));
    }

    /// Serves the window verbs that change a window's state, place or workspace: `close`,
    /// `set_minimized`, `set_maximized`, `set_fullscreen`, `move`, `resize`, `set_workspace`
    /// and `set_output`. The loop applies the change through the window manager, so the
    /// constraints a drag obeys apply to these too. The operation completes `done` only when
    /// the change was made (a close is made once the client has been asked, whether or not the
    /// client is already gone); a refusal completes with the reason the window manager gave. A
    /// connection that is not the session owner's is refused `denied` before the graph sees
    /// the call, and arguments that name no change are refused before an operation exists.
    fn window_control_call(
        &mut self,
        client: ClientId,
        envelope: &Envelope,
        object: gnoblin_types::ObjectId,
        method: &str,
        arguments: &gnoblin_model::Fields,
        window: WindowId,
    ) {
        if !self.is_owner(client) {
            self.refuse(
                client,
                envelope,
                wire::code::DENIED,
                &format!("`{method}` needs the session owner's connection, which this connection is not"),
            );
            return;
        }
        let change = match self.window_change(method, arguments) {
            Ok(change) => change,
            Err((code, message)) => {
                self.refuse(client, envelope, code, &message);
                return;
            }
        };
        let operation = match self.store.graph_mut().call(object, method, arguments.clone()) {
            Ok(operation) => operation,
            Err(error) => {
                let code = refusal_code(&error);
                self.refuse(client, envelope, code, &error.to_string());
                return;
            }
        };
        self.reply_with_operation(client, envelope, &operation);
        let applied = self.control.window_control(window, change);
        // A close is a request to the client, and the call is done once the client has been asked. A client
        // that answers at once is gone from the next snapshot, and the sync below would then close the window's
        // object under the pending operation (`object-gone`) for a window that did what the call asked. So the
        // completion goes first, and the diff that removes the object follows it.
        if change == WindowChange::Close && matches!(applied, Some(Ok(()))) {
            let _ = self.store.graph_mut().complete(operation.id(), OperationOutcome::Done);
            self.sync();
            return;
        }
        // The change is made in the loop, so the diff it caused is published before the
        // completion reaches the client.
        self.sync();
        let outcome = match applied {
            Some(Ok(())) => Some(OperationOutcome::Done),
            // The window manager's reason becomes the completion's code. `finish` still maps
            // a gone object to `object-gone` itself.
            Some(Err(refusal)) => Some(OperationOutcome::Failed(window_refusal_code(refusal))),
            // The loop did not answer, which means it is stopping: the operation is left
            // pending rather than given an outcome this server would have invented.
            None => None,
        };
        self.finish(object, &operation, outcome);
    }

    /// Serves `output.apply`: the configuration of one output, handed to the loop as the `key=value` text a plugin's
    /// `screen.apply` takes, so it runs through the same engine, and every key left out keeps its value: the layout is
    /// resolved first, every mode and scale is tested on the backend, the outputs are driven in order, and a refusal
    /// puts back what was driven. The
    /// operation completes `done` only when the arrangement was driven and kept; a refusal completes with a code naming
    /// the key it refused (`mode-refused`, `scale-refused`, `position-refused`, `enabled-refused`,
    /// `transform-refused`, or `refused`). A connection that is not the session owner's is refused `denied` before the
    /// graph sees the call.
    fn output_apply_call(
        &mut self,
        client: ClientId,
        envelope: &Envelope,
        object: gnoblin_types::ObjectId,
        method: &str,
        arguments: &gnoblin_model::Fields,
        output: gnoblin_types::OutputId,
    ) {
        if !self.is_owner(client) {
            self.refuse(
                client,
                envelope,
                wire::code::DENIED,
                &format!("`{method}` needs the session owner's connection, which this connection is not"),
            );
            return;
        }
        // The output's place now, for a call that moves only one axis of it.
        let position = {
            let coordinate = |name| match self.store.graph().object(object).and_then(|live| live.property(name)) {
                Some(gnoblin_model::Value::Int(value)) => *value,
                _ => 0,
            };
            (coordinate("x"), coordinate("y"))
        };
        let text = match output_apply_text(arguments, position) {
            Ok(text) => text,
            Err(message) => {
                self.refuse(client, envelope, wire::code::UNKNOWN_MEMBER, &message);
                return;
            }
        };
        let operation = match self.store.graph_mut().call(object, method, arguments.clone()) {
            Ok(operation) => operation,
            Err(error) => {
                let code = refusal_code(&error);
                self.refuse(client, envelope, code, &error.to_string());
                return;
            }
        };
        self.reply_with_operation(client, envelope, &operation);
        // The change is made in the loop, so the diff it caused is published before the completion reaches the client.
        let applied = self.control.output_apply(output, &text);
        self.sync();
        let outcome = match applied {
            Some(Ok(())) => Some(OperationOutcome::Done),
            Some(Err(reason)) => Some(OperationOutcome::Failed(output_refusal_code(&reason))),
            // The loop did not answer, so it is stopping: the operation is left pending rather than given an outcome
            // this server would have invented.
            None => None,
        };
        self.finish(object, &operation, outcome);
    }

    /// Serves the visual verbs that change how a window is drawn: `set_opacity`, `set_scale`,
    /// `set_offset` and `reset_visuals`. The frame, workspace, focus and what the application
    /// sees do not change. The loop applies the value to the window's own plugin visuals, so a
    /// window rule's opacity and the placement animations keep applying alongside them. The
    /// operation completes `done` only when the value was applied; a refusal completes with its
    /// reason. A connection that is not the session owner's is refused `denied` before the graph
    /// sees the call, and arguments that are not numbers are refused before an operation exists.
    fn window_visual_call(
        &mut self,
        client: ClientId,
        envelope: &Envelope,
        object: gnoblin_types::ObjectId,
        method: &str,
        arguments: &gnoblin_model::Fields,
        window: WindowId,
    ) {
        if !self.is_owner(client) {
            self.refuse(
                client,
                envelope,
                wire::code::DENIED,
                &format!("`{method}` needs the session owner's connection, which this connection is not"),
            );
            return;
        }
        let change = match Self::visual_change(method, arguments) {
            Ok(change) => change,
            Err((code, message)) => {
                self.refuse(client, envelope, code, &message);
                return;
            }
        };
        let operation = match self.store.graph_mut().call(object, method, arguments.clone()) {
            Ok(operation) => operation,
            Err(error) => {
                let code = refusal_code(&error);
                self.refuse(client, envelope, code, &error.to_string());
                return;
            }
        };
        self.reply_with_operation(client, envelope, &operation);
        // The drawing changes in the loop, so the diff it caused is published before the
        // completion reaches the client.
        let applied = self.control.window_visual(window, change);
        self.sync();
        let outcome = match applied {
            Some(Ok(())) => Some(OperationOutcome::Done),
            Some(Err(refusal)) => Some(OperationOutcome::Failed(visual_refusal_code(refusal))),
            // The loop did not answer, so it is stopping: the operation is left pending rather
            // than given an outcome this server would have invented.
            None => None,
        };
        self.finish(object, &operation, outcome);
    }

    /// Reads a visual verb's arguments into the value the loop applies. The error is the
    /// refusal code and message for an argument that is missing or not a number.
    fn visual_change(method: &str, arguments: &gnoblin_model::Fields) -> Result<WindowVisual, (&'static str, String)> {
        let missing = |needs: &str| (wire::code::UNKNOWN_MEMBER, format!("`{method}` needs {needs}"));
        Ok(match method {
            "set_opacity" => WindowVisual::Opacity(
                double_argument(arguments, "opacity").ok_or_else(|| missing("its number `opacity`"))?,
            ),
            "set_scale" => {
                WindowVisual::Scale(double_argument(arguments, "scale").ok_or_else(|| missing("its number `scale`"))?)
            }
            "set_offset" => match (double_argument(arguments, "x"), double_argument(arguments, "y")) {
                (Some(x), Some(y)) => WindowVisual::Offset { x, y },
                _ => return Err(missing("numbers `x` and `y`")),
            },
            "reset_visuals" => WindowVisual::Reset,
            _ => return Err(missing("a visual verb this server serves")),
        })
    }

    /// Reads a window verb's arguments into the change the loop applies. The error is the
    /// refusal code and message for arguments that name no change, or for a workspace or
    /// output object the session does not declare.
    fn window_change(
        &self,
        method: &str,
        arguments: &gnoblin_model::Fields,
    ) -> Result<WindowChange, (&'static str, String)> {
        let missing = |needs: &str| (wire::code::UNKNOWN_MEMBER, format!("`{method}` needs {needs}"));
        let flag = bool_argument(arguments, "value").ok_or_else(|| missing("its boolean `value`"));
        Ok(match method {
            "close" => WindowChange::Close,
            "set_minimized" => WindowChange::Minimised(flag?),
            "set_maximized" => WindowChange::Maximised(flag?),
            "set_fullscreen" => WindowChange::Fullscreen(flag?),
            "move" => {
                let x = int_argument(arguments, "x").and_then(|x| i32::try_from(x).ok());
                let y = int_argument(arguments, "y").and_then(|y| i32::try_from(y).ok());
                match (x, y) {
                    (Some(x), Some(y)) => WindowChange::MoveTo { x, y },
                    _ => return Err(missing("integer `x` and `y`")),
                }
            }
            "resize" => {
                let width = uint_argument(arguments, "width").and_then(|w| u32::try_from(w).ok());
                let height = uint_argument(arguments, "height").and_then(|h| u32::try_from(h).ok());
                match (width, height) {
                    (Some(width), Some(height)) => WindowChange::Resize { width, height },
                    _ => return Err(missing("unsigned `width` and `height`")),
                }
            }
            "set_workspace" => {
                let object =
                    object_argument(arguments, "workspace").ok_or_else(|| missing("its `workspace` object"))?;
                let workspace = self.store.workspace_of(object).ok_or((
                    wire::code::OBJECT_UNKNOWN,
                    format!("`{method}` needs a workspace the session declares"),
                ))?;
                WindowChange::Workspace(workspace)
            }
            "set_output" => {
                let object = object_argument(arguments, "output").ok_or_else(|| missing("its `output` object"))?;
                let (output, _) = self.store.output_of(object).ok_or((
                    wire::code::OBJECT_UNKNOWN,
                    format!("`{method}` needs an output the session declares"),
                ))?;
                WindowChange::Output(output)
            }
            _ => return Err(missing("a window verb this server serves")),
        })
    }

    /// Sends the call's reply: the operation's identity, which its completion will reach.
    fn reply_with_operation(&mut self, client: ClientId, envelope: &Envelope, operation: &gnoblin_model::Operation) {
        if let Some(connection) = self.connections.get_mut(&client) {
            connection.send(&Envelope::reply(
                wire::NAMESPACE,
                wire::member::CALL,
                envelope.request_id,
                operation.id().get().to_be_bytes().to_vec(),
            ));
        }
    }

    /// Completes an operation with `outcome` unless the loop stopped answering.
    fn finish(
        &mut self,
        object: gnoblin_types::ObjectId,
        operation: &gnoblin_model::Operation,
        outcome: Option<OperationOutcome>,
    ) {
        let Some(outcome) = outcome else {
            return;
        };
        if self.store.graph().object(object).is_none() {
            let _ = self
                .store
                .graph_mut()
                .complete(operation.id(), OperationOutcome::Failed(OBJECT_GONE));
            return;
        }
        let _ = self.store.graph_mut().complete(operation.id(), outcome);
    }

    /// Serves `window.request_menu`: the graph issues the operation, the loop publishes
    /// the menu request with the extension as its source, and the operation completes
    /// once that is done. A window that is gone when the loop answers completes
    /// `object-gone`, the same as `focus`.
    fn request_menu_call(
        &mut self,
        client: ClientId,
        envelope: &Envelope,
        object: gnoblin_types::ObjectId,
        method: &str,
        arguments: &gnoblin_model::Fields,
        window: gnoblin_types::WindowId,
    ) {
        let operation = match self.store.graph_mut().call(object, method, arguments.clone()) {
            Ok(operation) => operation,
            Err(error) => {
                let code = refusal_code(&error);
                self.refuse(client, envelope, code, &error.to_string());
                return;
            }
        };
        self.reply_with_operation(client, envelope, &operation);
        let answered = self.control.request_menu(window, menu_anchor_from(arguments));
        self.sync();
        let outcome = match answered {
            Some(true) => Some(OperationOutcome::Done),
            Some(false) => Some(OperationOutcome::Failed(OBJECT_GONE)),
            None => None,
        };
        if let Some(outcome) = outcome {
            let _ = self.store.graph_mut().complete(operation.id(), outcome);
        }
    }

    /// Answers one frame with an error.
    fn refuse(&mut self, client: ClientId, envelope: &Envelope, code: &str, message: &str) {
        if let Some(connection) = self.connections.get_mut(&client) {
            connection.send(&refusal(envelope, code, message));
        }
    }

    /// Routes the modal events the session queued and shows or clears the dialog
    /// modal. The dialog sits on the primary output and follows the session lock. The
    /// provider shows the consent dialogs and the compositor's own passphrase prompts
    /// in one queue, so one modal serves them all.
    fn pump_portal(&mut self) {
        let locked = self.session_locked();
        let replies = self.portal.follow_lock(locked);
        self.deliver_replies(replies);
        let actions = self.secret.set_locked(locked, &mut self.portal);
        self.apply_secret_actions(actions);
        let actions = self.secret.pump(&mut self.portal);
        self.apply_secret_actions(actions);
        if !self.portal.wants_pump() {
            return;
        }
        let snapshot = match self.observation.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        let output = snapshot
            .outputs()
            .first()
            .and_then(|id| snapshot.output_rect(*id).map(|rect| (*id, rect)));
        let mut events = self.control.modal_events().unwrap_or_default();
        let scene = self.portal.pump(output, snapshot.lock_active(), &mut events);
        if let Some(modal) = scene.modal {
            self.control.set_modal(modal);
        }
        self.deliver_replies(scene.replies);
        let actions = self.secret.pump(&mut self.portal);
        self.apply_secret_actions(actions);
    }

    /// Opens the compositor's own dialog for the requests the request layer handed to it and closes it for those that
    /// ended, however they ended.
    fn settle_secret_prompts(&mut self) {
        for request in self.requests.take_secret_ended() {
            self.secret.close(request, &mut self.portal);
        }
        for request in self.requests.take_secret_opened() {
            let actions = match self.requests.builtin_kind(request) {
                // A request that ended since it was handed over has nothing left to ask.
                None => continue,
                Some(BuiltinKind::Secret) => {
                    let Some(prompt) = self.requests.secret_prompt(request) else {
                        continue;
                    };
                    self.secret.open(request, prompt, &mut self.portal)
                }
                Some(BuiltinKind::Polkit) => match self.requests.auth_prompt(request) {
                    Some(Ok(auth)) => self.secret.open_polkit(request, auth, &mut self.portal),
                    // An offer that is not the agent's payload is not one to authenticate: it fails closed.
                    Some(Err(error)) => {
                        log::warn!(area = "polkit", request = request.get(), %error, "a polkit offer was unreadable and is refused");
                        vec![SecretAction::Decline(request)]
                    }
                    None => continue,
                },
            };
            self.apply_secret_actions(actions);
        }
    }

    /// Finishes the requests the compositor's own dialogs ended: an answer goes to the host that asked, a decline ends the
    /// request with no answer. A polkit authentication is answered with the identity polkit's helper authenticated,
    /// and only the dialog that ran the helper can say so.
    fn apply_secret_actions(&mut self, actions: Vec<SecretAction>) {
        for action in actions {
            let deliveries = match action {
                SecretAction::Answer { request, secret } => self
                    .requests
                    .answer_builtin(request, secret.expose().as_bytes().to_vec()),
                SecretAction::Authenticated { request, identity } => {
                    self.requests.answer_builtin(request, identity.into_bytes())
                }
                SecretAction::Decline(request) => self.requests.decline_builtin(request),
            };
            self.deliver(deliveries);
        }
    }

    /// Applies the session's current snapshot to the graph.
    fn sync(&mut self) {
        let snapshot = match self.observation.lock() {
            Ok(guard) => guard.clone(),
            // A reader that panicked while holding the lock left the snapshot in
            // place; the state is whole and the graph still needs it.
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        // The X11 state is the compositor's own, not the Wayland session's: it is published beside the snapshot.
        let (display, pending) = self.xwayland.state();
        self.store.set_x11(display.as_deref(), pending);
        if let Err(error) = self.store.apply(&snapshot) {
            for failure in error.failures() {
                log::warn!(area = "ipc", kind = failure.kind(),
                    id = failure.id(),
                    error = %failure.error(),
                    "the object graph refused an object in a session snapshot"
                );
            }
        }
        // The plugin that drew the node under the pointer is the plugin host's to name.
        let plugin = match (snapshot.seat().owner.clone(), &self.plugin_host) {
            (gnoblin_wayland::PointerOwner::Plugin(node), Some(host)) => host.node_owner(node).unwrap_or_default(),
            _ => String::new(),
        };
        self.store.publish_seat(snapshot.seat(), plugin);
        self.settle_sleep();
    }

    /// Moves every queued observation into the outbox of every subscribed client, and drops the connections that cannot
    /// be served: one that stopped reading, one whose socket failed.
    fn flush(&mut self) {
        let mut dropped = Vec::new();
        for (client, connection) in self.connections.iter_mut() {
            // What a client that was slow to read still waits for goes first, in the order it was queued.
            connection.drain();
            // Moved aside so the subscription list is not borrowed while the
            // connection is written to.
            let subscriptions = std::mem::take(&mut connection.subscriptions);
            for subscription in &subscriptions {
                while let Some(observation) = self.store.next(subscription) {
                    connection.send(&wire::observation(&observation));
                }
            }
            connection.subscriptions = subscriptions;
            if let Some(reason) = connection.dropped.take() {
                dropped.push((*client, reason));
            }
        }
        let closed = !dropped.is_empty();
        for (client, reason) in dropped {
            if reason.is_a_stall() {
                log::warn!(area = "ipc", client = client.get(), %reason, "a client that does not read is dropped");
            } else {
                log::debug!(area = "ipc", client = client.get(), %reason, "a connection could not be written, dropping it");
            }
            // The peer may be alive, so both halves are shut: a reader thread that is blocked on a client that neither
            // reads nor writes returns, and the dispatcher that joins it does not wait for the client.
            self.close(client, true);
        }
        // Ending a connection publishes what it held (its slots, its devices), and an idle session has no sweep to
        // deliver that: the clients that remain are served now. Each pass removes connections, so this ends.
        if closed {
            self.flush();
        }
    }

    /// Ends the live state of a privileged connection whose stream ended.
    ///
    /// What the stream carried ends: its subscriptions, what it was waiting on, and what it offered,
    /// because the process that offered it is gone. The identity stays, since it belongs to the
    /// role, and the next child handed the role is served with it. The writer is
    /// dropped rather than shut down, because the stream has already ended.
    fn lost(&mut self, client: ClientId) {
        self.tree.detach(client);
        if let Some(connection) = self.connections.remove(&client) {
            for subscription in connection.subscriptions {
                self.store.unsubscribe(subscription.id());
            }
            drop(connection.writer);
        }
        let departed = self.requests.departed(client);
        self.deliver(departed);
        let replies = self.portal.departed(client);
        self.deliver_replies(replies);
        self.consent.departed(client, &self.control);
        self.control.release_idle_holds_of(client);
        self.sleep.departed(client);
        self.settle_sleep();
        self.publish_slots();
        if self.devices.departed(client) {
            self.publish_device_entries();
            self.sync();
        }
    }

    /// Ends one connection: its subscriptions, its writer and its reader.
    fn close(&mut self, client: ClientId, shutdown: bool) {
        self.tree.detach(client);
        let Some(connection) = self.connections.remove(&client) else {
            return;
        };
        for subscription in connection.subscriptions {
            self.store.unsubscribe(subscription.id());
        }
        // What the connection held and offered ends with it: a request whose owner is
        // gone is nobody's to answer, and one whose host is gone is nobody's to wait
        // for.
        let deliveries = self.requests.departed(client);
        self.deliver(deliveries);
        let replies = self.portal.departed(client);
        self.deliver_replies(replies);
        self.consent.departed(client, &self.control);
        self.control.release_idle_holds_of(client);
        self.sleep.departed(client);
        self.settle_sleep();
        self.publish_slots();
        if self.devices.departed(client) {
            self.publish_device_entries();
            self.sync();
        }
        // A peer that is gone does not need its socket shut down; a peer that is still
        // there is told, so its reader returns instead of waiting for a next frame.
        let _ = connection.writer.shutdown(if shutdown {
            std::net::Shutdown::Both
        } else {
            std::net::Shutdown::Write
        });
        let reader = lock(&self.readers).remove(&client);
        if let Some(reader) = reader {
            // A reader that is the caller cannot happen (it sends the event and then
            // returns), so joining it here is what keeps the thread count honest.
            let _ = reader.join();
        }
    }
}

/// An error frame answering a request.
fn refusal(envelope: &Envelope, code: &str, message: &str) -> Envelope {
    Envelope::error(
        envelope.namespace.clone(),
        envelope.member.clone(),
        envelope.request_id,
        code,
        message,
    )
}

/// Whether a member is the session owner's: every connection but the owner's is refused it.
///
/// This is the one table the gate reads, so an owner member cannot be served to an ordinary
/// connection by omission: the arm that adds a member adds it here.
fn requires_owner(member: &str) -> bool {
    matches!(
        member,
        wire::member::CONFIG_COMMIT
            | wire::member::CONFIG_REJECT
            | wire::member::CONFIG_CURRENT
            | wire::member::CONFIG_RELOAD
            | wire::member::PLUGIN_LIST
            | wire::member::PLUGIN_CALL
            | wire::member::OFFER
            | wire::member::CLAIM
            | wire::member::ANSWER
            | wire::member::DECLINE
            | wire::member::SLOT_CLAIM
            | wire::member::SLOT_RELEASE
            | wire::member::PORTAL_UI
            | wire::member::PORTAL_CANCEL
            | wire::member::PORTAL_KEY
            | wire::member::CAPTURE_SCREEN
            | wire::member::REMOTE_GRANT
            | wire::member::REMOTE_REFUSE
            | wire::member::REMOTE_CONNECT
            | wire::member::REMOTE_END
            | wire::member::CAST_GRANT
            | wire::member::CAST_START
            | wire::member::CAST_END
            | wire::member::OUTPUT_ADD
            | wire::member::OUTPUT_REMOVE
            | wire::member::OUTPUT_LIST
    )
}

/// The wire code and detail a still-picture refusal reports. The detail names the
/// condition only; it never carries pixels or a secret.
fn capture_refusal(refusal: Refusal) -> (&'static str, &'static str) {
    match refusal {
        Refusal::Locked => (wire::code::CAPTURE_LOCKED, "the session is locked"),
        Refusal::NoOutput => (wire::code::CAPTURE_NO_OUTPUT, "there is no output to capture"),
        Refusal::Unavailable => (wire::code::CAPTURE_UNAVAILABLE, "the output has no frame yet"),
        Refusal::TooLarge => (wire::code::CAPTURE_TOO_LARGE, "the picture is too large for one frame"),
        Refusal::Encode => (wire::code::CAPTURE_ENCODE_FAILED, "the frame could not be encoded"),
    }
}

/// The refresh rate, in millihertz, of a virtual output `output.add` makes.
const VIRTUAL_OUTPUT_REFRESH: u32 = 60_000;

/// The scales `output.add` takes, in percent: one half to four.
const VIRTUAL_OUTPUT_SCALES: std::ops::RangeInclusive<u32> = 50..=400;

/// What a virtual output member answers when the loop did not answer it in time.
const LOOP_SILENT: &str = "the session's loop did not answer in time; it may be stopping";

/// Checks the size and scale of an `output.add`: each side is 1 to the largest edge the compositor composes, and the
/// scale is in [`VIRTUAL_OUTPUT_SCALES`]. The error names the numbers and the limits.
fn virtual_output_request(width: u32, height: u32, percent: u32) -> Result<(), String> {
    let limit = gnoblin_output::supersample::MAX_VIRTUAL_EDGE;
    if width == 0 || height == 0 || width > limit || height > limit {
        return Err(format!(
            "an output of {width}x{height} pixels cannot be made: each side is 1 to {limit} pixels"
        ));
    }
    if !VIRTUAL_OUTPUT_SCALES.contains(&percent) {
        return Err(format!(
            "a scale of {percent}% cannot be given: the scale is {}% to {}%",
            VIRTUAL_OUTPUT_SCALES.start(),
            VIRTUAL_OUTPUT_SCALES.end()
        ));
    }
    Ok(())
}

/// The wire code of a backend's refusal to add or remove a virtual output.
fn virtual_output_code(error: &gnoblin_backend::BackendError) -> &'static str {
    match error {
        gnoblin_backend::BackendError::NoVirtualOutputs => wire::code::NO_VIRTUAL_OUTPUTS,
        gnoblin_backend::BackendError::UnknownOutput(_) => wire::code::OUTPUT_UNKNOWN,
        gnoblin_backend::BackendError::DegenerateMode { .. } => MALFORMED,
        _ => wire::code::CAPTURE_UNAVAILABLE,
    }
}

/// The wire code a model refusal reports.
/// A text argument by name, `None` when it is absent or not text.
fn text_argument(arguments: &gnoblin_model::Fields, name: &str) -> Option<String> {
    match arguments.get(name) {
        Some(gnoblin_model::Value::Text(text)) => Some(text.clone()),
        _ => None,
    }
}

/// Reads a `window.request_menu` anchor from its arguments. A missing or out-of-range
/// coordinate becomes zero, so a call the schema already typed still yields an anchor
/// rather than a guessed position.
fn menu_anchor_from(arguments: &gnoblin_model::Fields) -> gnoblin_wayland::MenuAnchor {
    let coordinate = |name| {
        int_argument(arguments, name)
            .and_then(|value| i32::try_from(value).ok())
            .unwrap_or(0)
    };
    let size = |name| {
        uint_argument(arguments, name)
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or(0)
    };
    gnoblin_wayland::MenuAnchor::new(coordinate("x"), coordinate("y"), size("width"), size("height"))
}

/// The object identity at `name`; `None` when it is absent or of another type.
fn object_argument(arguments: &gnoblin_model::Fields, name: &str) -> Option<gnoblin_types::ObjectId> {
    match arguments.get(name) {
        Some(gnoblin_model::Value::Object(object)) => Some(*object),
        _ => None,
    }
}

/// The `key=value` text a plugin's `screen.apply` takes, from the arguments of `output.apply`.
///
/// Every parameter is optional and a key left out is left out of the text, so the engine keeps that setting as the text
/// form of `screen.apply` does: a call that carries only `supersample` changes only the factor. An empty `mode` keeps
/// the mode the output has. `x` and `y` are one setting, the position; when only one is given the other is the one the
/// output has now (`position`), so `apply x=100` moves the output sideways. A value of the wrong type is refused by
/// name, as the graph refuses it, and so is a key `apply` does not declare (the graph refuses that before an operation
/// exists). `primary` is refused by name too: the layout derives the primary output, so an `apply` that carried one
/// would be told it worked while nothing changed. `transform` is Mutter's number for it (`0` normal to `7` flipped-270,
/// the order of [`gnoblin_types::Orientation::ALL`]); a number past that is refused by name, and whether the output can
/// be turned is the backend's answer.
fn output_apply_text(arguments: &gnoblin_model::Fields, position: (i64, i64)) -> Result<String, String> {
    if arguments.contains_key("primary") {
        return Err("primary: `apply` cannot set it, because the layout derives the primary output".to_owned());
    }
    let x = present(arguments, "x", int_argument)?;
    let y = present(arguments, "y", int_argument)?;
    let scale = present(arguments, "scale", double_argument)?;
    let transform = present(arguments, "transform", uint_argument)?;
    let enabled = present(arguments, "enabled", bool_argument)?;
    let mode = present(arguments, "mode", text_argument)?;
    let supersample = present(arguments, "supersample", double_argument)?;
    let orientation = transform
        .map(|transform| {
            usize::try_from(transform)
                .ok()
                .and_then(|index| gnoblin_types::Orientation::ALL.get(index).copied())
                .ok_or_else(|| format!("transform: {transform} is not a transform (0 normal to 7 flipped-270)"))
        })
        .transpose()?;
    let mut text = String::new();
    if x.is_some() || y.is_some() {
        text.push_str(&format!(
            "position={},{}\n",
            x.unwrap_or(position.0),
            y.unwrap_or(position.1)
        ));
    }
    if let Some(scale) = scale {
        text.push_str(&format!("scale={scale}\n"));
    }
    if let Some(orientation) = orientation {
        text.push_str(&format!("transform={}\n", orientation.name()));
    }
    if let Some(enabled) = enabled {
        text.push_str(&format!("enabled={enabled}\n"));
    }
    if let Some(supersample) = supersample {
        text.push_str(&format!("supersample={supersample}\n"));
    }
    if let Some(mode) = mode.filter(|mode| !mode.is_empty()) {
        text.push_str(&format!("mode={mode}\n"));
    }
    Ok(text)
}

/// The argument `name` read by `read`: `None` when it was left out, and an error naming it when it is there with a type
/// `read` does not take.
fn present<T>(
    arguments: &gnoblin_model::Fields,
    name: &str,
    read: fn(&gnoblin_model::Fields, &str) -> Option<T>,
) -> Result<Option<T>, String> {
    if !arguments.contains_key(name) {
        return Ok(None);
    }
    read(arguments, name)
        .map(Some)
        .ok_or_else(|| format!("{name}: the value is not of the type `apply` declares for it"))
}

/// The code `output.apply` completes with when the engine refused the arrangement: it names the key the reason begins
/// with, because a completion carries a code and the engine's sentence is logged where it was refused.
fn output_refusal_code(reason: &str) -> ErrorCode {
    let key = reason.split(':').next().unwrap_or_default();
    ErrorCode::from_static(match key {
        "mode" => "mode-refused",
        "scale" => "scale-refused",
        "supersample" => "supersample-refused",
        "position" => "position-refused",
        "enabled" => "enabled-refused",
        "transform" => "transform-refused",
        _ => "refused",
    })
}

/// The code a window verb completes with when the window manager refused it. The window's
/// own `Gone` is `object-gone`; each other code names the constraint that refused the change.
fn window_refusal_code(refusal: WindowChangeRefusal) -> ErrorCode {
    match refusal {
        WindowChangeRefusal::Gone => OBJECT_GONE,
        WindowChangeRefusal::UnknownTarget => ErrorCode::from_static(wire::code::OBJECT_UNKNOWN),
        WindowChangeRefusal::NotFloating => ErrorCode::from_static("not-floating"),
        WindowChangeRefusal::TransientFollowsParent => ErrorCode::from_static("transient-follows-parent"),
        WindowChangeRefusal::Refused => ErrorCode::from_static("refused"),
    }
}

/// The code a visual verb completes with when the loop refused it. The window's own `Gone` is
/// `object-gone`; `locked` names the lock cover that holds the drawing, and `out-of-range` names
/// a value the method's documented range does not accept.
fn visual_refusal_code(refusal: WindowVisualRefusal) -> ErrorCode {
    match refusal {
        WindowVisualRefusal::Gone => OBJECT_GONE,
        WindowVisualRefusal::Locked => ErrorCode::from_static("locked"),
        WindowVisualRefusal::OutOfRange => ErrorCode::from_static("out-of-range"),
    }
}

/// The signed integer at `name`; `None` when it is absent or of another type.
fn int_argument(arguments: &gnoblin_model::Fields, name: &str) -> Option<i64> {
    match arguments.get(name) {
        Some(gnoblin_model::Value::Int(value)) => Some(*value),
        _ => None,
    }
}

/// The unsigned integer at `name`; `None` when it is absent or of another type.
fn uint_argument(arguments: &gnoblin_model::Fields, name: &str) -> Option<u64> {
    match arguments.get(name) {
        Some(gnoblin_model::Value::Uint(value)) => Some(*value),
        _ => None,
    }
}

/// The double at `name`; `None` when it is absent or of another type.
fn double_argument(arguments: &gnoblin_model::Fields, name: &str) -> Option<f64> {
    match arguments.get(name) {
        Some(gnoblin_model::Value::Double(value)) => Some(*value),
        _ => None,
    }
}

/// The boolean at `name`; `None` when it is absent or of another type.
fn bool_argument(arguments: &gnoblin_model::Fields, name: &str) -> Option<bool> {
    match arguments.get(name) {
        Some(gnoblin_model::Value::Bool(value)) => Some(*value),
        _ => None,
    }
}

fn refusal_code(error: &ModelError) -> &'static str {
    match error {
        ModelError::UnknownObject { .. } | ModelError::UnknownOperation { .. } => wire::code::OBJECT_UNKNOWN,
        _ => wire::code::UNKNOWN_MEMBER,
    }
}

/// The power verb a `session` method names, or [`None`] when the method is not one.
fn power_verb(method: &str) -> Option<gnoblin_model::PowerVerb> {
    match method {
        "poweroff" => Some(gnoblin_model::PowerVerb::PowerOff),
        "reboot" => Some(gnoblin_model::PowerVerb::Reboot),
        "suspend" => Some(gnoblin_model::PowerVerb::Suspend),
        "hibernate" => Some(gnoblin_model::PowerVerb::Hibernate),
        _ => None,
    }
}

/// The code a power verb completes with when this session was started with no power backend.
const POWER_UNAVAILABLE: ErrorCode = ErrorCode::from_static("unavailable");

/// How long `window.present` keeps asking the loop before it gives up with `busy`. The doc
/// promises five seconds, so the retry is bounded by the same number the caller was told.
const PRESENT_DEADLINE: Duration = Duration::from_secs(5);

/// The pause between asks while the loop reports the window not shown or under input.
const PRESENT_RETRY: Duration = Duration::from_millis(25);

/// The code a `window.present` call completes with when the window is not a started
/// program's, the session is locked, or the focus policy declined.
const DENIED: ErrorCode = ErrorCode::from_static("denied");

/// The code a `window.present` call completes with when the window was not shown, or the user
/// kept typing, for the whole deadline.
const BUSY: ErrorCode = ErrorCode::from_static("busy");

/// The code a `window.present` call completes with when the window closed first.
const NOT_FOUND: ErrorCode = ErrorCode::from_static("not-found");

/// The code an `idle.inhibit` call completes with when the holder cap is full.
const TOO_MANY_INHIBITORS: ErrorCode = ErrorCode::from_static("too-many-inhibitors");

/// The code an idle hold call completes with when the compositor is not serving the idle state.
const IDLE_UNAVAILABLE: ErrorCode = ErrorCode::from_static("idle-unavailable");

/// The code a `session.delay_sleep` call completes with when the delay cap is full.
const TOO_MANY_SLEEP_DELAYS: ErrorCode = ErrorCode::from_static("too-many-sleep-delays");

/// The code a sleep delay call completes with when it names no holder. The schema types the argument, so only a caller
/// that bypasses it sees this.
const MISSING_HOLDER: ErrorCode = ErrorCode::from_static("internal");

/// The code an `input_devices.set` call completes with when its device test or its settings cannot be read.
const INVALID_DEVICE_SETTINGS: ErrorCode = ErrorCode::from_static("invalid-device-settings");

/// A locked map, with a poisoned lock read as its contents rather than a panic.
fn lock<T>(map: &Arc<Mutex<T>>) -> MutexGuard<'_, T> {
    map.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Spawns one named thread, reporting the failure instead of panicking.
fn spawn(name: &str, body: impl FnOnce() + Send + 'static, path: &Path) -> Result<JoinHandle<()>, IpcError> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(body)
        .map_err(|source| IpcError::Io {
            path: path.to_path_buf(),
            source,
        })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use gnoblin_client::wire;

    use super::{
        IpcEvent, POLL_TICK, SweepClock, capture_refusal, events, requires_owner, virtual_output_code,
        virtual_output_request, wake,
    };
    use gnoblin_capture::still::Refusal;

    /// The regression: deadlines were swept only on a quiet `recv_timeout`, so a client that
    /// kept the loop busy starved every deadline and `config reload` never returned.
    #[test]
    fn events_faster_than_the_tick_still_make_a_sweep_due() {
        let start = Instant::now();
        let mut clock = SweepClock::new(start);
        let step = Duration::from_millis(10);
        let mut now = start;
        let mut sweeps = 0;
        for _ in 0..100 {
            now += step;
            // A dialog is open, so the dispatcher polls.
            let owed = clock.owed(None, true);
            if clock.due(owed, now) {
                sweeps += 1;
            }
        }
        // One event every 10 ms for a second: a sweep every tick, never starved.
        assert_eq!(sweeps, 1000 / POLL_TICK.as_millis() as usize);
    }

    #[test]
    fn events_faster_than_a_deadline_do_not_postpone_it() {
        let start = Instant::now();
        let mut clock = SweepClock::new(start);
        let deadline = start + Duration::from_millis(7_005);
        let step = Duration::from_millis(10);
        let mut now = start;
        let mut swept_at = Vec::new();
        for _ in 0..800 {
            now += step;
            // The deadline is what is owed until a sweep ends what it belongs to.
            let owed = clock.owed(swept_at.is_empty().then_some(deadline), false);
            if clock.due(owed, now) {
                swept_at.push(now);
            }
        }
        // 100 events a second for eight seconds: one sweep, at the first event that finds the deadline passed.
        assert_eq!(swept_at, vec![start + Duration::from_millis(7_010)]);
    }

    #[test]
    fn a_session_with_nothing_held_owes_no_sweep() {
        let start = Instant::now();
        let mut clock = SweepClock::new(start);
        assert_eq!(clock.owed(None, false), None, "the dispatcher sleeps until an event");
        let much_later = start + Duration::from_secs(3_600);
        assert!(!clock.due(None, much_later), "no sweep is due however long it has been");
        assert_eq!(clock.owed(None, false), None);
    }

    #[test]
    fn the_earliest_of_a_deadline_and_the_poll_tick_is_what_is_owed() {
        let start = Instant::now();
        let mut clock = SweepClock::new(start);
        let soon = start + POLL_TICK / 5;
        let late = start + POLL_TICK * 40;
        assert_eq!(
            clock.owed(Some(soon), true),
            Some(soon),
            "a deadline before the next poll"
        );
        assert_eq!(
            clock.owed(Some(late), true),
            Some(start + POLL_TICK),
            "a poll before the deadline"
        );
        assert_eq!(clock.owed(Some(late), false), Some(late), "no poll without a dialog");
        let owed = clock.owed(None, true);
        assert_eq!(owed, Some(start + POLL_TICK));
        assert!(!clock.due(owed, start + POLL_TICK - Duration::from_millis(1)));
        assert!(clock.due(owed, start + POLL_TICK));
        let next = clock.owed(None, true);
        assert!(!clock.due(next, start + POLL_TICK), "one sweep per tick");
        assert_eq!(next, Some(start + POLL_TICK * 2), "the next is a tick after this one");
    }

    #[test]
    fn two_publishes_before_one_look_queue_one_wake_up() {
        let (sender, received) = events();
        let (observer, pending) = wake(sender);
        let snapshot = gnoblin_wayland::SessionSnapshot::default();
        observer.published(&snapshot);
        observer.published(&snapshot);
        observer.published(&snapshot);
        assert!(matches!(received.recv().expect("one wake"), IpcEvent::Changed));
        assert!(
            received.try_recv().is_err(),
            "the publishes between two looks are one look"
        );
        assert!(pending.load(Ordering::Acquire), "the dispatcher has not looked yet");
        // What the dispatcher does when it looks: the next publish queues again.
        pending.store(false, Ordering::Release);
        observer.published(&snapshot);
        assert!(matches!(received.recv().expect("a new wake"), IpcEvent::Changed));
    }

    #[test]
    fn a_channel_with_no_sender_ends_the_dispatch() {
        // A compositor that stops without a shutdown event still ends its dispatcher,
        // which is what makes the thread joinable rather than leaked.
        let (sender, received) = events();
        drop(sender);
        assert!(received.recv().is_err());
    }

    #[test]
    fn config_members_require_the_owner_connection() {
        // Reading and reloading are split from committing in the wire, but both are owner
        // members: a same-uid client that is not the owner's connection may use neither.
        assert!(requires_owner(wire::member::CONFIG_CURRENT));
        assert!(requires_owner(wire::member::CONFIG_RELOAD));
        assert!(requires_owner(wire::member::CONFIG_COMMIT));
        assert!(requires_owner(wire::member::CONFIG_REJECT));
    }

    #[test]
    fn a_capture_is_gated_on_the_owner_connection() {
        // Failure mode: an ordinary connection must be refused, so the member must be an
        // owner member at all. An omitted arm would serve pixels to any connection.
        assert!(requires_owner(wire::member::CAPTURE_SCREEN));
        for member in [
            wire::member::REMOTE_GRANT,
            wire::member::REMOTE_REFUSE,
            wire::member::REMOTE_CONNECT,
            wire::member::REMOTE_END,
            wire::member::CAST_GRANT,
            wire::member::CAST_START,
            wire::member::CAST_END,
        ] {
            assert!(
                requires_owner(member),
                "`{member}` asserts the user's consent, which only the owner's connection may"
            );
        }
    }

    #[test]
    fn the_virtual_output_members_are_gated_on_the_owner_connection() {
        // Failure mode: a connection that is not the owner's must not change the session's outputs.
        for member in [
            wire::member::OUTPUT_ADD,
            wire::member::OUTPUT_REMOVE,
            wire::member::OUTPUT_LIST,
        ] {
            assert!(
                requires_owner(member),
                "`{member}` changes or names the session's outputs"
            );
        }
    }

    #[test]
    fn a_virtual_output_request_names_its_numbers_and_the_limits() {
        assert_eq!(virtual_output_request(1280, 800, 100), Ok(()));
        assert_eq!(virtual_output_request(8192, 8192, 400), Ok(()));
        let zero = virtual_output_request(0, 800, 100).expect_err("no pixels");
        assert!(zero.contains("0x800") && zero.contains("8192"), "{zero}");
        let huge = virtual_output_request(8193, 800, 100).expect_err("above the edge");
        assert!(huge.contains("8193x800"), "{huge}");
        let scale = virtual_output_request(800, 600, 25).expect_err("below a half");
        assert!(
            scale.contains("25%") && scale.contains("50%") && scale.contains("400%"),
            "{scale}"
        );
        assert_eq!(
            virtual_output_code(&gnoblin_backend::BackendError::NoVirtualOutputs),
            wire::code::NO_VIRTUAL_OUTPUTS
        );
        assert_eq!(
            virtual_output_code(&gnoblin_backend::BackendError::UnknownOutput(
                gnoblin_types::OutputId::new(3)
            )),
            wire::code::OUTPUT_UNKNOWN
        );
    }

    #[test]
    fn slots_and_the_request_exchange_are_gated_on_the_owner_connection() {
        // Failure mode: with no gate on `slot.claim`, a connection that is not the owner's could claim `portal.ui` or
        // `prompt.secret` and answer every consent and passphrase prompt. A member missing from
        // this table is served to any connection.
        for member in [
            wire::member::SLOT_CLAIM,
            wire::member::SLOT_RELEASE,
            wire::member::OFFER,
            wire::member::CLAIM,
            wire::member::ANSWER,
            wire::member::DECLINE,
            wire::member::PORTAL_UI,
            wire::member::PORTAL_CANCEL,
            wire::member::PORTAL_KEY,
        ] {
            assert!(
                requires_owner(member),
                "`{member}` decides or draws a prompt, so only the owner's connection may call it"
            );
        }
        // Reading the graph and calling its objects stay open to any connection of the session.
        assert!(!requires_owner(wire::member::SUBSCRIBE));
        assert!(!requires_owner(wire::member::CALL));
    }

    #[test]
    fn every_capture_refusal_names_a_wire_code_the_client_knows() {
        // The client reads these codes back; a refusal that fell through to an unknown
        // code would reach the caller as a failure it cannot act on.
        assert_eq!(capture_refusal(Refusal::Locked).0, wire::code::CAPTURE_LOCKED);
        assert_eq!(capture_refusal(Refusal::NoOutput).0, wire::code::CAPTURE_NO_OUTPUT);
        assert_eq!(capture_refusal(Refusal::Unavailable).0, wire::code::CAPTURE_UNAVAILABLE);
        assert_eq!(capture_refusal(Refusal::TooLarge).0, wire::code::CAPTURE_TOO_LARGE);
        assert_eq!(capture_refusal(Refusal::Encode).0, wire::code::CAPTURE_ENCODE_FAILED);
    }
}
