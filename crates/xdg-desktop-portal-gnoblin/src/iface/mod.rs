//! The D-Bus half: one object per interface at the backend's path, and the two objects
//! the frontend differentiates.
//!
//! Everything here is transport. A method reads its arguments, asks [`Shared`] for the
//! one decision it needs, and turns the result into the `Response`/`a{sv}` pair the
//! `org.freedesktop.impl.portal` interfaces return. No interface keeps state of its own:
//! the sessions are in [`crate::consent::Guard`], the settings values in
//! [`crate::settings::Table`], and the compositor calls behind the traits in
//! [`crate::backends`].
//!
//! # Why the methods block
//!
//! A consent prompt is answered by a plugin, which is another process, so the D-Bus call
//! that needs the answer waits for it. The wait is a one-shot channel, and `Close` on the
//! request handle resolves it: the frontend cancels a request by calling
//! `org.freedesktop.impl.portal.Request.Close`, and the handler must be released rather
//! than held until its own deadline. That is why [`RequestObject`] exists at all, and why
//! the handle paths in [`Shared::handles`] are recorded before the wait begins.
//!
//! # Object lifetime
//!
//! A session handle and a request handle are paths the frontend chose, and both are an
//! object on this connection for exactly as long as they mean something: the session
//! object ends when the session does, the request object when the method it belongs to
//! returns. A stale handle is therefore an error the frontend can act on instead of a
//! call that reaches a session nobody owns.

/// Access: the accessibility consent dialog, asked of the `portal.ui` provider.
pub mod access;
/// Screenshot and ScreenCast: frame reads, gated by a capture grant.
pub mod capture;
/// Inhibit: the request handle and monitor sessions that hold an inhibition.
pub mod inhibit;
/// RemoteDesktop and InputCapture: input injection, delivered over EIS.
pub mod remote;
/// Secret: hands an app its per-app secret, once the user allows it.
pub mod secret;
/// Settings: the read-only settings object, fed from the compositor's `settings` graph.
pub mod settings;
/// GlobalShortcuts and Clipboard: session state machines whose compositor calls are seams.
pub mod shortcuts;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use futures_channel::mpsc::UnboundedReceiver;
use futures_lite::StreamExt as _;

use gnoblin_types::{RequestId, Tick};
use zbus::object_server::SignalEmitter;
use zbus::{Connection, fdo};

use crate::backends::{
    Backends, CaptureBackend, ClipboardBackend, EisBackend, InhibitBackend, InhibitHandle, ShortcutsBackend,
};
use crate::consent::{ConsentOutcome, Guard, Host, Interface, Refusal, Session};
use crate::settings::Table;

use crate::log;

/// The name the backend owns, as the `.portal` file and the frontend's routing name it.
pub const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.gnoblin";

/// The path every interface is served at, which is the one the frontend calls.
pub const PATH: &str = "/org/freedesktop/portal/desktop";

/// How long to sleep until `wait` has passed: no time at all is a deadline that is due, and none to wait for is for ever.
async fn sleep_for(wait: Option<Duration>) {
    match wait {
        Some(wait) => {
            async_io::Timer::after(wait).await;
        }
        None => std::future::pending().await,
    }
}

/// How long [`Portal::export`] waits for the answer to the `Ping` it sends its own connection
/// before it sends another. The bus answers in milliseconds; this only has to be longer than
/// a busy machine's worst round trip, because a `Ping` that is merely slow costs one more.
const DISPATCH_PING: Duration = Duration::from_millis(250);

/// How many `Ping`s [`Portal::export`] sends before it reports that the objects never started
/// answering. With [`DISPATCH_PING`] that is five seconds, which is a bus that is gone, not slow.
const DISPATCH_ATTEMPTS: u32 = 20;

/// One request handle's live meaning, so `Request.Close` can end what the handler waits
/// for.
pub enum Handle {
    /// A method is waiting for this consent prompt's answer.
    Consent(RequestId),
    /// An inhibition the frontend ends with `Close`.
    Inhibition(InhibitHandle),
}

/// Everything the served objects share.
pub struct Shared {
    /// The sessions and the grants behind them.
    pub guard: Guard,
    /// The values `Settings` publishes.
    pub settings: Table,
    /// The capture call.
    pub capture: Arc<dyn CaptureBackend>,
    /// The input call.
    pub eis: Arc<dyn EisBackend>,
    /// The inhibit call.
    pub inhibit: Box<dyn InhibitBackend>,
    /// The shortcut call.
    pub shortcuts: Box<dyn ShortcutsBackend>,
    /// The clipboard call.
    pub clipboard: Box<dyn ClipboardBackend>,
    /// Live request handles, keyed by the path the frontend chose.
    pub handles: BTreeMap<String, Handle>,
    /// Whether Gnoblin serves the Secret portal: `keyring.enabled`.
    pub secret_served: bool,
    /// The instant deadlines are measured from.
    epoch: Instant,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Shared")
            .field("guard", &self.guard)
            .field("settings", &self.settings)
            .field("handles", &self.handles.len())
            .finish_non_exhaustive()
    }
}

impl Shared {
    /// The compositor's tick now, in milliseconds since this process started.
    ///
    /// A consent deadline is the one place time is the input, so it needs a clock. The
    /// compositor supplies ticks to every rule it owns; this process is not the
    /// compositor, and its deadline is its own, so the clock is too.
    #[must_use]
    pub fn now(&self) -> Tick {
        Tick::new(u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX))
    }
}

/// One served backend: the shared state and the connection it answers on.
#[derive(Clone, Debug)]
pub struct Portal {
    shared: Arc<Mutex<Shared>>,
    connection: Connection,
}

impl Portal {
    /// A portal with `host` offering its consent prompts and `backends` performing the
    /// compositor calls.
    ///
    /// `lifetime` is how long one prompt stays open, in the same milliseconds
    /// [`Shared::now`] counts. `secret_served` is `keyring.enabled`: when false the Secret
    /// portal is not served, and the system's own keyring answers it.
    #[must_use]
    pub fn new(
        connection: Connection,
        host: Box<dyn Host>,
        backends: Backends,
        lifetime: u64,
        secret_served: bool,
    ) -> Portal {
        Portal {
            shared: Arc::new(Mutex::new(Shared {
                guard: Guard::new(host, lifetime),
                settings: Table::new(),
                capture: backends.capture,
                eis: backends.eis,
                inhibit: backends.inhibit,
                shortcuts: backends.shortcuts,
                clipboard: backends.clipboard,
                handles: BTreeMap::new(),
                secret_served,
                epoch: Instant::now(),
            })),
            connection,
        }
    }

    /// The shared state, for the loop that feeds the graph's observations and for tests.
    #[must_use]
    pub fn shared(&self) -> &Arc<Mutex<Shared>> {
        &self.shared
    }

    /// The lock every handler takes, recovering from a handler that panicked.
    ///
    /// A poisoned lock is a panic inside a method that already replied or dropped its
    /// caller; refusing every later call as well would take the whole backend down for
    /// one bad request.
    pub fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The lock, if nobody holds it at this moment.
    ///
    /// The thread that reads the compositor's connection takes the lock only through this. A
    /// handler holds the lock across a consent offer, and that thread is the one that sends
    /// the offer, so a thread that waited for the lock could wait for ever on a handler that is
    /// waiting for it.
    pub fn try_lock(&self) -> Option<MutexGuard<'_, Shared>> {
        match self.shared.try_lock() {
            Ok(guard) => Some(guard),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    /// The input backend, cloned out of the shared state so a call to it is made without the
    /// lock: the compositor's answers are applied by a thread that takes the same lock.
    #[must_use]
    pub fn eis(&self) -> Arc<dyn EisBackend> {
        Arc::clone(&self.lock().eis)
    }

    /// The capture backend, cloned out for the same reason as [`Portal::eis`].
    #[must_use]
    pub fn capture(&self) -> Arc<dyn CaptureBackend> {
        Arc::clone(&self.lock().capture)
    }

    /// Export every interface, and return once the connection answers method calls to them.
    ///
    /// The objects are exported before the name is requested, because a caller that
    /// resolves the name must find an object behind it: a name without an object is a
    /// method call that never gets a reply. For the same reason this does not return until
    /// the connection's object server is dispatching, which is more than the objects being
    /// in its table (see [`Portal::dispatching`]).
    ///
    /// # Errors
    ///
    /// An interface the connection refuses, or a bus whose connection never answers a
    /// method call to itself.
    pub async fn export(&self) -> Result<(), fdo::Error> {
        let object_server = self.connection.object_server();
        object_server
            .at(
                PATH,
                settings::Settings::new(self.shared.clone(), self.connection.clone()),
            )
            .await
            .map_err(bus)?;
        object_server
            .at(
                PATH,
                capture::Screenshot::new(self.shared.clone(), self.connection.clone()),
            )
            .await
            .map_err(bus)?;
        object_server
            .at(
                PATH,
                capture::ScreenCast::new(self.shared.clone(), self.connection.clone()),
            )
            .await
            .map_err(bus)?;
        object_server
            .at(
                PATH,
                remote::RemoteDesktop::new(self.shared.clone(), self.connection.clone()),
            )
            .await
            .map_err(bus)?;
        object_server
            .at(
                PATH,
                remote::InputCapture::new(self.shared.clone(), self.connection.clone()),
            )
            .await
            .map_err(bus)?;
        object_server
            .at(
                PATH,
                shortcuts::GlobalShortcuts::new(self.shared.clone(), self.connection.clone()),
            )
            .await
            .map_err(bus)?;
        object_server
            .at(
                PATH,
                shortcuts::Clipboard::new(self.shared.clone(), self.connection.clone()),
            )
            .await
            .map_err(bus)?;
        object_server
            .at(
                PATH,
                inhibit::Inhibit::new(self.shared.clone(), self.connection.clone()),
            )
            .await
            .map_err(bus)?;
        object_server
            .at(
                PATH,
                access::AccessPortal::new(self.shared.clone(), self.connection.clone()),
            )
            .await
            .map_err(bus)?;
        // The Secret portal is answered only when Gnoblin runs its built-in keyring. With it off
        // the object is not served at all, so the caller gets no Secret interface from Gnoblin.
        if self.lock().secret_served {
            object_server
                .at(
                    PATH,
                    secret::SecretPortal::new(self.shared.clone(), self.connection.clone()),
                )
                .await
                .map_err(bus)?;
        }
        self.dispatching().await
    }

    /// Wait until the connection's object server takes the method calls addressed to it.
    ///
    /// zbus starts the server's dispatcher as a task of the connection's runtime, and the
    /// task subscribes to the connection's method calls only when it first runs, which is
    /// after [`Connection::object_server`] has returned. The task that reads the socket hands
    /// each message to the subscriptions there are when it reads it, so a call it reads before
    /// the dispatcher has run is dropped, and zbus gives its caller no deadline: the caller
    /// waits for ever. A caller that has this connection's name can be that quick, because the
    /// two tasks run only while the thread that drives the connection yields to them.
    ///
    /// A `Ping` addressed to this very connection is such a call, and an answer to it proves
    /// the dispatcher is subscribed, since the dispatcher is what answers. A `Ping` that was
    /// read too early is dropped like any other call, so one that is not answered after
    /// [`DISPATCH_PING`] is sent again rather than waited on.
    async fn dispatching(&self) -> Result<(), fdo::Error> {
        // A connection with no unique name is not on a bus and cannot address itself. The
        // portal is only ever served on a bus, so this is no more than a guard.
        let Some(name) = self.connection.unique_name() else {
            return Ok(());
        };
        // Let the tasks zbus spawned have their first turn, so that the first `Ping` is read
        // by a dispatcher that is there to hear it, and the delay below is for a bus that is
        // slow rather than for the ordinary case.
        futures_lite::future::yield_now().await;
        let connection = &self.connection;
        let destination = name.as_str();
        let ping =
            move || connection.call_method(Some(destination), PATH, Some("org.freedesktop.DBus.Peer"), "Ping", &());
        match answered(DISPATCH_ATTEMPTS, DISPATCH_PING, ping).await {
            Some(Ok(_)) => Ok(()),
            Some(Err(error)) => Err(bus(error)),
            None => Err(fdo::Error::Failed(format!(
                "the object server on {name} did not answer {DISPATCH_ATTEMPTS} Pings sent to it"
            ))),
        }
    }

    /// Serve until the connection ends: expire prompts, and end what a gone caller owned.
    ///
    /// The name-owner watch is what makes "a grant ends with its requester" true across
    /// processes: the frontend connection disappearing is the only fact this backend gets
    /// about a caller that crashed, and a session that outlived its creator is the case
    /// the plan names.
    ///
    /// The loop sleeps until the earliest prompt deadline ([`Guard::next_deadline`]), and with no prompt waiting until a
    /// caller leaves the bus or a prompt is asked ([`Guard::take_deadline_wakes`]): a quiet portal wakes for nothing.
    pub async fn run(self) {
        let Some(mut wakes) = self.take_wakes() else {
            log::error!("the portal's service loop was started twice; the second one serves nothing");
            return;
        };
        let mut owners = match bus::Owners::watch(&self.connection).await {
            Ok(owners) => owners,
            Err(error) => {
                log::warn!(%error, "the name-owner watch cannot start; grants will outlive a crashed caller");
                return self.expire_only(wakes).await;
            }
        };
        loop {
            let wait = self.expire_due(&mut wakes);
            // Wake on whichever comes first: a caller left the bus, the next deadline, or a prompt asked (whose deadline may
            // be sooner than the one slept on). The deadline expires prompts nobody answers, so it runs even on a quiet bus.
            let departed = futures_lite::future::or(
                async { Some(owners.next().await) },
                futures_lite::future::or(
                    async {
                        sleep_for(wait).await;
                        None
                    },
                    async {
                        wakes.next().await;
                        None
                    },
                ),
            )
            .await;
            if let Some(name) = departed {
                let (sessions, capture, eis) = {
                    let mut shared = self.lock();
                    let now = shared.now();
                    let sessions = shared.guard.requester_gone(now, &name);
                    (sessions, Arc::clone(&shared.capture), Arc::clone(&shared.eis))
                };
                for session in &sessions {
                    end_session(&*capture, &*eis, session);
                }
                log::info!(%name, "a caller left; its grants and sessions ended");
            }
        }
    }

    /// Serve only the deadline, for a session where the bus watch failed.
    async fn expire_only(self, mut wakes: UnboundedReceiver<()>) {
        loop {
            let wait = self.expire_due(&mut wakes);
            futures_lite::future::or(sleep_for(wait), async {
                wakes.next().await;
            })
            .await;
        }
    }

    /// Ends the prompts past their deadline and returns how long until the next one, or `None` when no prompt is waiting.
    /// What was asked since the loop last looked is looked at now, so the wakes it queued are not needed again.
    fn expire_due(&self, wakes: &mut UnboundedReceiver<()>) -> Option<Duration> {
        while wakes.try_recv().is_ok() {}
        let (due, wait) = {
            let mut shared = self.lock();
            let now = shared.now();
            let due = shared.guard.tick(now);
            let wait = shared
                .guard
                .next_deadline()
                .map(|deadline| Duration::from_millis(deadline.get().saturating_sub(now.get())));
            (due, wait)
        };
        for request in due {
            log::debug!(request = request.get(), "a consent prompt passed its deadline");
        }
        wait
    }

    /// The receiving end of [`Guard::take_deadline_wakes`], which the one service loop takes.
    fn take_wakes(&self) -> Option<UnboundedReceiver<()>> {
        self.lock().guard.take_deadline_wakes()
    }

    /// Close every stream of a session and end its EIS connection, then forget it.
    ///
    /// The steps are one because a stream that outlives its session is the plan's first capture
    /// failure mode: the session is the consent, and the stream and the connection are what the
    /// consent allows. The compositor is called with the lock released: its answers are applied
    /// by a thread that takes the same lock.
    pub fn close_session(&self, bus_name: &str, path: &str) -> Result<(), Refusal> {
        let (session, capture, eis) = {
            let mut shared = self.lock();
            let session = shared.guard.close(bus_name, path)?;
            (session, Arc::clone(&shared.capture), Arc::clone(&shared.eis))
        };
        end_session(&*capture, &*eis, &session);
        Ok(())
    }

    /// Record a request handle and return the slot its meaning goes in.
    pub fn handle(&self, path: &str, handle: Handle) {
        self.lock().handles.insert(path.to_owned(), handle);
    }

    /// Forget a request handle.
    pub fn release_handle(&self, path: &str) {
        self.lock().handles.remove(path);
    }

    /// Apply the settings object's observation and emit its changes.
    pub async fn observe(&self, observation: &gnoblin_model::Observation) {
        let changes = self.lock().settings.apply(observation);
        self.announce(changes).await;
    }

    /// Apply the settings object's observation if the lock is free, and answer the changes to
    /// announce; `None` means the lock was held and nothing was applied.
    pub fn try_apply(&self, observation: &gnoblin_model::Observation) -> Option<Vec<crate::settings::Change>> {
        self.try_lock().map(|mut shared| shared.settings.apply(observation))
    }

    /// Emit the signals for changes [`Portal::try_apply`] returned.
    pub async fn announce(&self, changes: Vec<crate::settings::Change>) {
        let emitter = match SignalEmitter::new(&self.connection, PATH) {
            Ok(emitter) => emitter,
            Err(error) => {
                log::warn!(%error, "the settings signal has no emitter");
                return;
            }
        };
        for change in changes {
            if let Err(error) = settings::Settings::emit(&emitter, change).await {
                log::warn!(%error, "a settings change could not be announced");
            }
        }
    }
}

/// The answer to `ask`, asked up to `tries` times and given `patience` each time.
///
/// A try that is not answered in time is dropped, which withdraws it, and the next one is
/// made: a call the bus never answers is the case this is for. `None` is every try unanswered,
/// after `tries * patience`.
async fn answered<F, Fut, T>(tries: u32, patience: Duration, mut ask: F) -> Option<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = T>,
{
    for _ in 0..tries {
        let reply = futures_lite::future::or(async { Some(ask().await) }, async {
            async_io::Timer::after(patience).await;
            None
        })
        .await;
        if reply.is_some() {
            return reply;
        }
        log::debug!("a call was not answered in time; asking again");
    }
    None
}

/// End what a session opened: every stream, and for a remote desktop its EIS connection.
///
/// Neither call is made with the portal's lock held, so the caller passes the backends it
/// cloned out of [`Shared`]. The EIS call is made for a remote desktop only: no other kind of
/// session was ever told to the compositor as an EIS approval.
fn end_session(capture: &dyn CaptureBackend, eis: &dyn EisBackend, session: &Session) {
    for stream in &session.streams {
        capture.close_stream(*stream);
    }
    if session.interface == Interface::RemoteDesktop {
        eis.end(&session.path);
    }
}

/// Wait for a consent answer, mapping the channel's own failure.
pub async fn wait(pending: crate::consent::Pending) -> ConsentOutcome {
    match pending {
        crate::consent::Pending::AlreadyGranted => ConsentOutcome::Granted,
        crate::consent::Pending::Asked { answered, .. } => answered.await.unwrap_or(ConsentOutcome::Left),
    }
}

/// Export a session object at the handle the frontend chose.
pub async fn export_session(portal: &Portal, path: &str) -> Result<(), fdo::Error> {
    let object = SessionObject {
        shared: portal.shared.clone(),
        connection: portal.connection.clone(),
        path: path.to_owned(),
    };
    let added = portal.connection.object_server().at(path, object).await.map_err(bus)?;
    exported(added.is_none(), path)
}

/// Export a request object at the handle the frontend chose, for a method that has
/// something to cancel.
pub async fn export_request(portal: &Portal, path: &str) -> Result<(), fdo::Error> {
    let object = RequestObject {
        shared: portal.shared.clone(),
        connection: portal.connection.clone(),
        path: path.to_owned(),
    };
    let added = portal.connection.object_server().at(path, object).await.map_err(bus)?;
    exported(added.is_none(), path)
}

/// Whether `at` added the object: a path already exported is the frontend's own collision.
fn exported(added: bool, path: &str) -> Result<(), fdo::Error> {
    if added {
        Ok(())
    } else {
        Err(fdo::Error::FileExists(format!("`{path}` is already exported")))
    }
}

/// Remove an object this portal exported, ignoring one that was already gone.
pub async fn remove(connection: &Connection, path: &str) -> Result<(), fdo::Error> {
    let renamed = zbus::ObjectPath::try_from(path)
        .map_err(|error| fdo::Error::InvalidArgs(format!("`{path}` is not an object path: {error}")))?;
    let server = connection.object_server();
    // Both types may sit at a path while a method returns: a request handle and the
    // session it created are the frontend's choice and are usually different paths, but a
    // frontend may reuse one for both, and a removal that fails on the other type is not
    // an error.
    let _ = server.remove::<RequestObject, _>(&renamed).await;
    let _ = server.remove::<SessionObject, _>(&renamed).await;
    Ok(())
}

/// The lock a handler takes, with the poison check turned into the one error a caller can
/// act on.
pub fn locked(shared: &Arc<Mutex<Shared>>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The caller as the bus reports it. The pid is `GetConnectionUnixProcessID` on the sender's
/// unique name, read from the bus and never from the request, so the compositor's owner
/// check compares a window against a value the request cannot forge. A bus that cannot name
/// the sender gives pid `0`, which no process has, so no window matches it.
pub async fn verified_caller(
    connection: &Connection,
    header: &zbus::message::Header<'_>,
    app_id: &str,
) -> Result<gnoblin_client::wire::VerifiedCaller, fdo::Error> {
    let sender = sender(header)?;
    let pid = match (
        fdo::DBusProxy::new(connection).await,
        zbus::names::BusName::try_from(sender.as_str()),
    ) {
        (Ok(bus), Ok(name)) => bus.get_connection_unix_process_id(name).await.unwrap_or(0),
        _ => 0,
    };
    Ok(gnoblin_client::wire::VerifiedCaller::new(pid, app_id))
}

/// The caller's unique bus name.
pub fn sender(header: &zbus::message::Header<'_>) -> Result<String, fdo::Error> {
    header
        .sender()
        .map(ToString::to_string)
        .ok_or_else(|| fdo::Error::Failed("the call carried no sender".to_owned()))
}

/// One `Response`/`a{sv}` pair.
pub type Reply = (u32, BTreeMap<String, zbus::OwnedVariant>);

/// A refusal, as the error the frontend forwards.
///
/// The fail-closed refusal is a `Failed` whose sentence names `portal.ui`: the frontend shows the app its own
/// error, and the sentence is what a person reads in a log when a share does not appear.
pub fn refused(refusal: Refusal) -> fdo::Error {
    match refusal {
        Refusal::UnknownSession { .. } | Refusal::NotOwner { .. } | Refusal::WrongState { .. } => {
            fdo::Error::InvalidArgs(refusal.to_string())
        }
        Refusal::NoProvider { .. }
        | Refusal::Pending { .. }
        | Refusal::Busy
        | Refusal::Refused
        | Refusal::Locked
        | Refusal::NotServed { .. }
        | Refusal::UnknownRequest { .. } => fdo::Error::Failed(refusal.to_string()),
    }
}

/// A compositor call this build cannot make, as an error naming what is missing.
pub fn unsupported(backend: crate::backends::Unavailable) -> fdo::Error {
    fdo::Error::NotSupported(backend.reason)
}

/// A bus failure, as the error the caller sees.
fn bus(error: impl std::fmt::Display) -> fdo::Error {
    fdo::Error::Failed(error.to_string())
}

/// One portal session, as the frontend closes it.
#[derive(Debug)]
pub struct SessionObject {
    shared: Arc<Mutex<Shared>>,
    connection: Connection,
    path: String,
}

#[zbus::interface(name = "org.freedesktop.impl.portal.Session")]
impl SessionObject {
    /// End the session.
    ///
    /// The frontend calls this when the app's own session object closes, so this is the
    /// one place a session ends other than its creator's connection going away.
    async fn close(&self, #[zbus(header)] header: zbus::message::Header<'_>) -> fdo::Result<()> {
        let caller = sender(&header)?;
        let portal = Portal {
            shared: self.shared.clone(),
            connection: self.connection.clone(),
        };
        portal.close_session(&caller, &self.path).map_err(refused)?;
        let emitter = SignalEmitter::new(&self.connection, self.path.as_str()).map_err(bus)?;
        SessionObject::closed(&emitter).await.map_err(bus)?;
        let _ = remove(&self.connection, &self.path).await;
        Ok(())
    }

    /// The session ended, for whatever reason.
    #[zbus(signal)]
    async fn closed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// One request handle, as the frontend cancels it.
#[derive(Debug)]
pub struct RequestObject {
    shared: Arc<Mutex<Shared>>,
    connection: Connection,
    path: String,
}

#[zbus::interface(name = "org.freedesktop.impl.portal.Request")]
impl RequestObject {
    /// Cancel whatever the handle stands for.
    ///
    /// An inhibition is released; a method waiting on consent is answered with a refusal,
    /// which is what makes `Close` reach the handler instead of leaving it until its
    /// deadline. A handle with nothing behind it is not an error: the method returned
    /// while the frontend was cancelling it, and the cancellation then has nothing to do.
    async fn close(&self) -> fdo::Result<()> {
        let handle = locked(&self.shared).handles.remove(&self.path);
        match handle {
            Some(Handle::Inhibition(id)) => {
                locked(&self.shared).inhibit.release(id);
            }
            Some(Handle::Consent(request)) => {
                let mut shared = locked(&self.shared);
                let now = shared.now();
                match shared.guard.answer(now, request, None) {
                    Ok(_) | Err(Refusal::UnknownRequest { .. }) => {}
                    Err(refusal) => return Err(refused(refusal)),
                }
            }
            None => {}
        }
        let _ = remove(&self.connection, &self.path).await;
        Ok(())
    }
}

/// The `org.freedesktop.DBus` name-owner watch.
mod bus {
    use crate::log;
    use zbus::{Connection, fdo};

    /// The unique names that have disappeared, from the bus's own `NameOwnerChanged`.
    pub struct Owners {
        stream: fdo::NameOwnerChangedStream,
    }

    impl Owners {
        /// Start watching the bus for names going away.
        pub async fn watch(connection: &Connection) -> Result<Owners, fdo::Error> {
            let proxy = fdo::DBusProxy::new(connection).await?;
            Ok(Owners {
                stream: proxy.receive_name_owner_changed().await?,
            })
        }

        /// The next unique name that left. Waits forever if the watch itself ends, so the
        /// caller's tick still runs.
        pub async fn next(&mut self) -> String {
            use futures_lite::StreamExt as _;
            loop {
                let Some(signal) = self.stream.next().await else {
                    log::warn!("the name-owner watch ended; grants will outlive a crashed caller");
                    return std::future::pending().await;
                };
                let Ok(args) = signal.args() else {
                    continue;
                };
                // Only a unique name that has gone ends anything: a well-known name
                // changing owner is two connections doing what they like, and the name a
                // grant is keyed by is the unique one.
                if args.name().starts_with(':') && args.new_owner().is_none() {
                    return args.name().to_string();
                }
            }
        }
    }
}

/// One method's wait for consent, with its handle recorded so `Close` can reach it.
///
/// The handle is recorded once the offer exists, because the request id is what `Close`
/// answers; a frontend that closes before the offer stands has nothing to cancel yet and
/// the method's own reply says so.
pub async fn await_consent(
    portal: &Portal,
    handle: &str,
    bus_name: &str,
    path: &str,
    capability: gnoblin_authority::PortalCapability,
    parent_window: &str,
) -> Result<ConsentOutcome, fdo::Error> {
    let pending = {
        let mut shared = portal.lock();
        let now = shared.now();
        shared
            .guard
            .ask(now, bus_name, path, capability, parent_window)
            .map_err(refused)?
    };
    match pending {
        crate::consent::Pending::AlreadyGranted => Ok(ConsentOutcome::Granted),
        pending => Ok(wait_on(portal, handle, pending).await),
    }
}

/// One question that is not a grant, such as the accessibility dialog: asked of the
/// `portal.ui` provider and waited on the same way as [`await_consent`].
pub async fn await_question(
    portal: &Portal,
    handle: &str,
    bus_name: &str,
    path: &str,
    title: String,
    message: String,
    parent_window: &str,
) -> Result<ConsentOutcome, fdo::Error> {
    let pending = {
        let mut shared = portal.lock();
        let now = shared.now();
        shared
            .guard
            .ask_once(now, bus_name, path, title, message, parent_window)
            .map_err(refused)?
    };
    Ok(wait_on(portal, handle, pending).await)
}

/// Record the offer under `handle`, wait for its answer, and release the handle, so a
/// `Close` on the request can reach the wait while it lasts.
async fn wait_on(portal: &Portal, handle: &str, pending: crate::consent::Pending) -> ConsentOutcome {
    match pending {
        crate::consent::Pending::AlreadyGranted => ConsentOutcome::Granted,
        crate::consent::Pending::Asked { request, answered } => {
            portal.handle(handle, Handle::Consent(request));
            let outcome = answered.await.unwrap_or(ConsentOutcome::Left);
            portal.release_handle(handle);
            outcome
        }
    }
}

/// The string a variant carries, if it carries one.
pub(crate) fn string_of(value: &zbus::OwnedVariant) -> Option<String> {
    match &**value {
        zbus::Variant::Str(text) => Some(text.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::future::{pending, ready};

    use super::*;

    #[test]
    fn a_dropped_try_is_asked_again_and_the_first_answer_is_the_result() {
        let mut asked = 0;
        let reply = futures_lite::future::block_on(answered(5, Duration::from_millis(20), || {
            asked += 1;
            let this = asked;
            async move {
                if this < 3 {
                    pending::<()>().await;
                }
                this
            }
        }));
        assert_eq!(reply, Some(3), "the third try is the first that answers");
        assert_eq!(asked, 3, "no try is made after the answer");
    }

    #[test]
    fn tries_that_are_never_answered_end_after_all_of_them() {
        let started = Instant::now();
        let mut asked = 0;
        let reply = futures_lite::future::block_on(answered(3, Duration::from_millis(30), || {
            asked += 1;
            pending::<u32>()
        }));
        assert_eq!(reply, None, "nothing answered");
        assert_eq!(asked, 3, "every try was made");
        assert!(
            started.elapsed() >= Duration::from_millis(90),
            "each try was given its patience, took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn an_answer_to_the_first_try_asks_no_more() {
        let mut asked = 0;
        let reply = futures_lite::future::block_on(answered(3, Duration::from_secs(60), || {
            asked += 1;
            ready(9)
        }));
        assert_eq!((reply, asked), (Some(9), 1));
    }
}
