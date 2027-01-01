//! A plugin that runs inside the compositor process, on a thread of its own.
//!
//! The compositor thread owns Smithay, the calloop loop and the scene, and it **never runs plugin code**: a plugin that is
//! slow or hung cannot stall a frame. The plugin runs on [`InProcPlugin`]'s thread and talks to the tree through an
//! [`InProcLink`], an implementation of the same `TreeLink` a socket plugin uses, so a plugin cannot tell which one it was
//! given.
//!
//! # One tree host
//!
//! The link calls the tree host's own `attach`, `transact` and `detach` (`ipc::tree_host`), the calls the socket's
//! dispatcher makes for a socket connection. The single holder, the epoch, the snapshot, the refusals, the transaction
//! rules and the 4 ms frame budget are therefore the socket's, not a copy of them. What differs is only where the frame's
//! answer goes: a socket connection hears it from the dispatcher, written as frames; this connection hears it through a
//! [`Mailbox`], which the frame fills from its own thread without waiting and the plugin thread drains. The messages a
//! delivery is, and their order, are decided once (`TreeDelivery::into_messages`) and used by both.
//!
//! # A hung plugin
//!
//! The frame only ever *pushes* into the mailbox: a short lock and an eventfd write, never a wait for the plugin. A plugin
//! that stops draining it therefore costs nothing but its own mailbox, and that is bounded: more than
//! [`MailboxLimits::items`] waiting, or nothing taken for [`MailboxLimits::stall`] (by default the socket's own limit),
//! and the plugin is **detached**, as the dispatcher drops a socket client that does not read. The hold is released, the
//! plugin's nodes are reaped and the compositor's window management takes the windows again. A plugin whose thread comes
//! back reads why on its link ([`InProcContext::detached`]) and may attach again over a fresh one
//! ([`InProcContext::relink`]), as a socket client that was dropped may connect again. A locked session stays locked
//! meanwhile and after: the compositor draws no lock screen of its own, so a plugin that stops serving its lock screen
//! leaves the cover, with every input gated, until a lock screen runs again.
//!
//! # When the plugin ends
//!
//! The plugin's entry may return, return an error or panic. The thread contains all three the same way: the mailbox is
//! closed, the plugin is detached (so `holder_attached` is cleared and the standard window manager, or the null one, takes
//! over), the end is logged as an error when it was not a requested stop, and [`PluginReports::ended`] is told. The
//! compositor continues. A segfault or an abort in native plugin code cannot be contained in process (design section
//! 5.7, 6); that is the price of running every plugin in the compositor's process.
//!
//! # Stopping with the compositor
//!
//! [`InProcPlugin::stop`] asks the plugin to stop ([`PluginStop`], and its link reports the end of the compositor), waits up
//! to a grace for the thread to end and joins it. A thread that does not end within the grace is *abandoned*: it cannot be
//! killed, and waiting for it would hold the compositor's exit hostage to the plugin, so the compositor logs it and goes
//! on; the process's exit ends it.

use std::collections::VecDeque;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use gnoblin_proto::tree::tree::TransactArgs;
use gnoblin_tree_client::tree_link::{
    incoming_answer, incoming_attached, incoming_changes, incoming_chord, incoming_event, incoming_gesture,
    incoming_pointer_button, incoming_pointer_chord, incoming_reply, incoming_snapshot, incoming_track_ended, to_op,
};
use gnoblin_tree_client::tree_mirror::{LinkError, TreeIncoming, TreeLink, TreeTx};
use gnoblin_types::ClientId;

use crate::ipc::{AttachMode, LocalSink, STALL_LIMIT, TREE_VERSION, TreeDelivery, TreeHostHandle, TreeMessage};
use crate::log;

/// The identity of the first in-process plugin. Socket connections are numbered up from one, so the identities of plugins
/// served in process start far above any a session hands out.
const FIRST_CLIENT: u64 = 1 << 63;

/// How long [`InProcPlugin::stop`] waits for the plugin's thread to end by default.
pub const STOP_GRACE: Duration = Duration::from_secs(2);

/// What a failed plugin is: the error its entry returned.
pub type PluginError = Box<dyn std::error::Error + Send + Sync>;

/// The code of a plugin: it is given its link and its context on the plugin thread and returns when the plugin is done. A
/// plugin that owns an event loop of its own sleeps on [`TreeLink::wait_fd`] in it (the descriptor is readable when the
/// compositor sent something, and when the compositor is stopping).
pub type PluginEntry = Box<dyn FnOnce(Box<dyn TreeLink>, InProcContext) -> Result<(), PluginError> + Send>;

/// How a plugin ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginEnd {
    /// The entry returned.
    Returned,
    /// The entry returned an error.
    Failed(String),
    /// The entry panicked.
    Panicked(String),
    /// The thread did not end within the grace of a stop, and was left to the process's exit.
    Abandoned,
}

impl std::fmt::Display for PluginEnd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Returned => f.write_str("the plugin returned"),
            Self::Failed(why) => write!(f, "the plugin failed: {why}"),
            Self::Panicked(why) => write!(f, "the plugin panicked: {why}"),
            Self::Abandoned => f.write_str("the plugin did not stop within the grace and was abandoned"),
        }
    }
}

/// What the compositor reports to the guardian on behalf of an in-process plugin.
///
/// A plugin in its own process reports over the descriptor the guardian gave it (`gnoblin_proto::report`); an in-process
/// plugin has no such process, so it calls this instead and the compositor, which holds the guardian's descriptor, writes
/// the report. The three reports are the ones a plugin in its own process sends: `config-accepted` or `config-rejected` for a
/// configuration revision, and `ready` once the plugin
/// serves. This is the interface; the startup work decides what the guardian does with them and fills it in. Every
/// method defaults to doing nothing, so a plugin that is run without a guardian reports into the void, as a child with no
/// report descriptor does.
pub trait PluginReports: Send + Sync {
    /// The plugin accepted configuration `revision`.
    fn config_accepted(&self, _revision: u64) {}

    /// The plugin refused a configuration revision, and the last accepted one stays in force.
    fn config_rejected(&self, _revision: u64, _diagnostic: &str) {}

    /// The plugin serves, at configuration `revision`.
    fn ready(&self, _revision: u64) {}

    /// The plugin committed `document` (JSON) as configuration `revision` and the compositor accepted it.
    fn config_committed(&self, revision: u64, _document: &[u8]) {
        self.config_accepted(revision);
    }

    /// The plugin's thread ended. Called once, on the plugin's thread for a return, an error or a panic, and on the stopping
    /// thread for an abandoned plugin.
    fn ended(&self, _end: &PluginEnd) {}
}

/// The reports of a session that has no guardian to tell.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoReports;

impl PluginReports for NoReports {}

/// The reports an in-process plugin makes, written on the guardian's report descriptor in the wire form of
/// [`gnoblin_proto::report`] (the compositor's own `ready` and `x11` reports go down the same descriptor, so the reporter
/// is shared and each report is one whole write).
///
/// - `config_accepted` and `config_rejected` are the script runtime's lines, unchanged.
/// - `ready` is the runtime's `ready` block with `GNOBLIN_CONFIG_REVISION`. The compositor reported its own `ready` when it
///   began to serve, so a guardian that sees this one has a duplicate of a report it has acted on and ignores it (it says so
///   at debug level); the block is kept so a plugin that is not a script reports as a script does, and so a guardian that
///   one day waits for the plugin has the report to wait for.
/// - `ended` is `config-rejected` with revision `0` ("the document never got that far") and the way the plugin ended, for a
///   plugin that failed, panicked or was abandoned: the guardian logs the warning and records the status, and the session
///   continues, because the compositor does. A plugin that returned is not reported: it ended on purpose or with the session.
///
/// What it was told is passed on to the spec's own reports afterwards, so a test's hook still sees every report.
pub struct GuardianReports {
    reporter: Arc<Mutex<gnoblin_client::Reporter>>,
    then: Arc<dyn PluginReports>,
}

impl GuardianReports {
    fn write(&self, text: &str) {
        self.reporter.lock().unwrap_or_else(PoisonError::into_inner).write(text);
    }
}

impl PluginReports for GuardianReports {
    fn config_accepted(&self, revision: u64) {
        self.write(&gnoblin_proto::report::config_accepted(revision));
        self.then.config_accepted(revision);
    }

    fn config_rejected(&self, revision: u64, diagnostic: &str) {
        self.write(&gnoblin_proto::report::config_rejected(revision, diagnostic));
        self.then.config_rejected(revision, diagnostic);
    }

    fn ready(&self, revision: u64) {
        self.write(&gnoblin_proto::report::ready(&[(
            "GNOBLIN_CONFIG_REVISION".to_owned(),
            revision.to_string(),
        )]));
        self.then.ready(revision);
    }

    fn ended(&self, end: &PluginEnd) {
        if !matches!(end, PluginEnd::Returned) {
            self.write(&gnoblin_proto::report::config_rejected(0, &end.to_string()));
        }
        self.then.ended(end);
    }
}

/// What the session's socket, the keyboard and the session's configuration ask of the plugin host: the plugins it runs, a call of an
/// exported function, and a new read of the plugin set. Neither of the first two starts, stops or reloads a plugin, because
/// `config.kdl` is the only control.
///
/// The host (`libgnoblin-core.so.1`, which this crate cannot name) implements it and hands it in with
/// [`InProcPluginSpec::with_control`]. It is called from the IPC dispatcher's thread and the compositor's loop, and must not block: it
/// reads what the host thread last wrote, and queues work for that thread.
pub trait PluginControl: Send + Sync {
    /// Every plugin of the session in load order, as `plugin.list` answers.
    fn list(&self) -> Vec<gnoblin_client::wire::PluginRow>;

    /// Queues a call of the export `name` with `args` for the plugin host thread, which runs the plugin that holds the name and then
    /// `answer` with what it answered in words, or with why nothing ran (no plugin holds the name) or how the export failed. Each
    /// argument is read as `config.kdl` reads a bare value: `true`, `false`, a number, or text.
    fn call(&self, name: String, args: Vec<String>, answer: ExportAnswer);

    /// The session read its configuration again: a file it reads changed (the main file, an included one, or a file an include's
    /// glob matches, added or removed), or `config reload` asked. The host thread reads its plugin set again and applies it, so the
    /// plugins follow every file the compositor follows.
    fn config_read(&self);

    /// Hands the host the way to wake the dispatcher: it calls `wake` when the plugin thread goes from idle to busy, and at no
    /// other time, so a session whose plugins are idle wakes nothing. The dispatcher answers a wake, and every later
    /// [`PluginFigures::read_again`], with [`PluginControl::figures`]. Called once, before the dispatcher serves.
    fn watch_figures(&self, wake: Arc<dyn Fn() + Send + Sync>);

    /// What the plugin thread did in the last second. Reads shared counters and takes no turn of the thread's.
    fn figures(&self) -> PluginFigures;

    /// The name of the plugin that made the tree node `node`, `None` for a node no plugin made (or one that is gone). Reads what
    /// the host last wrote and takes no turn of the thread's.
    fn node_owner(&self, node: u64) -> Option<String>;
}

/// What the plugin thread did in the last second, as the IPC's `plugin_host` object shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginFigures {
    /// The longest turn, in milliseconds: a callback or `init` the thread ran for a plugin, one still running counted for as long
    /// as it has run. 0 when no turn ran.
    pub turn_max_ms: f64,
    /// The plugin that took it, by name; empty when `turn_max_ms` is 0.
    pub turn_max_plugin: String,
    /// Every plugin's callback-budget strikes inside the strike window, in load order.
    pub strikes: Vec<(String, u64)>,
    /// When the figures are to be read again, `None` when nothing changes until the thread is woken: a quarter second while it is
    /// busy, a second while a strike waits to leave its window.
    pub read_again: Option<Duration>,
}

/// How a call of an export is answered: run once on the plugin host thread with the outcome.
pub type ExportAnswer = Box<dyn FnOnce(Result<String, String>) + Send>;

/// What a plugin that sleeps until something wakes it asks to run when the compositor requests its stop.
type StopHook = Arc<Mutex<Option<fn()>>>;
/// A request, from the compositor, that the plugin stop. The plugin's link reports it too (its descriptor turns readable and
/// its `poll` fails), so a plugin that sleeps on the link wakes without watching this; a plugin that sleeps elsewhere (it has no
/// link yet) asks to be told with [`PluginStop::on_request`].
#[derive(Clone, Default)]
pub struct PluginStop {
    requested: Arc<AtomicBool>,
    on_request: StopHook,
}

impl std::fmt::Debug for PluginStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginStop")
            .field("requested", &self.requested())
            .finish_non_exhaustive()
    }
}

impl PluginStop {
    /// Whether the compositor asked the plugin to stop.
    #[must_use]
    pub fn requested(&self) -> bool {
        self.requested.load(Ordering::Acquire)
    }

    /// Runs `wake` on the thread that asks for the stop, once the request is recorded. A plugin that sleeps until something wakes it
    /// says here how.
    pub fn on_request(&self, wake: fn()) {
        *self.on_request.lock().unwrap_or_else(PoisonError::into_inner) = Some(wake);
    }

    /// Records the request and tells whoever asked to be told.
    fn request(&self) {
        self.requested.store(true, Ordering::Release);
        let wake = *self.on_request.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(wake) = wake {
            wake();
        }
    }
}

/// What a plugin is given besides its link.
pub struct InProcContext {
    /// Whether the compositor asked the plugin to stop.
    pub stop: PluginStop,
    /// Where the plugin reports to the guardian.
    pub reports: Arc<dyn PluginReports>,
    relinker: Relinker,
}

/// What gives a plugin that did not start a fresh attachment to try again over.
struct Relinker {
    host: TreeHostHandle,
    client: ClientId,
    mailbox: Arc<Mailbox>,
}

impl InProcContext {
    /// Lets go of the tree and returns a fresh link to attach over: the failed start's hold, its nodes and its observation
    /// are released as a closed socket's are, so the compositor's own window management places windows until the plugin
    /// starts again, and the link returned has attached nothing yet. For a plugin that did not start and will try again, and for
    /// one the compositor let go of for not draining its link ([`Self::detached`]); `None` once the compositor is stopping.
    #[must_use]
    pub fn relink(&self) -> Option<Box<dyn TreeLink>> {
        let Relinker { host, client, mailbox } = &self.relinker;
        if self.stop.requested() {
            return None;
        }
        host.detach_locally(*client);
        if !mailbox.restart() {
            return None;
        }
        host.serve_locally(*client, Arc::clone(mailbox) as Arc<dyn LocalSink>);
        Some(Box::new(InProcLink {
            host: host.clone(),
            client: *client,
            mailbox: Arc::clone(mailbox),
            next_request: 1,
            pending: Vec::new(),
        }))
    }

    /// Why the compositor let go of the plugin, while it has: the plugin took nothing from its link for
    /// [`MailboxLimits::stall`], or let more than [`MailboxLimits::items`] wait. Its hold was released and its nodes were
    /// reaped, so what it knew of the tree is gone; it may attach again over a fresh link ([`Self::relink`]). `None` while it
    /// is served, once it has a fresh link, and once it ended or the compositor is stopping.
    #[must_use]
    pub fn detached(&self) -> Option<String> {
        self.relinker.mailbox.detached()
    }
}

impl std::fmt::Debug for InProcContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InProcContext")
            .field("stop", &self.stop)
            .finish_non_exhaustive()
    }
}

/// How much a plugin that does not drain its mailbox may hold the compositor to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MailboxLimits {
    /// The most items waiting for the plugin: a batch counts its changes, events, answers and track ends, a snapshot its
    /// nodes. A socket client is held to a byte count of what waits for it; an in-process mailbox holds values, not
    /// frames, so it is counted in them.
    pub items: usize,
    /// How long something may wait with nothing taken. The default is the socket's own limit, for a client that stopped
    /// reading; a plugin whose calls are timed by other means (the plugin host's callback budget) is given a longer one.
    pub stall: Duration,
}

impl Default for MailboxLimits {
    fn default() -> Self {
        Self {
            items: 1 << 16,
            stall: STALL_LIMIT,
        }
    }
}

/// A plugin to run in the compositor process, and how.
pub struct InProcPluginSpec {
    name: String,
    entry: PluginEntry,
    reports: Arc<dyn PluginReports>,
    control: Option<Arc<dyn PluginControl>>,
    limits: MailboxLimits,
    grace: Duration,
}

impl InProcPluginSpec {
    /// A plugin called `name` (the thread's name, and the name in the log) that runs `entry`.
    pub fn new(
        name: impl Into<String>,
        entry: impl FnOnce(Box<dyn TreeLink>, InProcContext) -> Result<(), PluginError> + Send + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            entry: Box::new(entry),
            reports: Arc::new(NoReports),
            control: None,
            limits: MailboxLimits::default(),
            grace: STOP_GRACE,
        }
    }

    /// What `plugin.list` on the session's socket reaches, instead of nothing.
    #[must_use]
    pub fn with_control(mut self, control: Arc<dyn PluginControl>) -> Self {
        self.control = Some(control);
        self
    }

    /// The control `plugin.list` reaches, if the host has one.
    #[must_use]
    pub fn control(&self) -> Option<Arc<dyn PluginControl>> {
        self.control.clone()
    }

    /// Where the plugin reports to the guardian, instead of nowhere.
    #[must_use]
    pub fn with_reports(mut self, reports: Arc<dyn PluginReports>) -> Self {
        self.reports = reports;
        self
    }

    /// Also reports to the guardian over `reporter`, the compositor's own report descriptor, in front of the reports the spec
    /// already had ([`GuardianReports`]).
    #[must_use]
    pub(crate) fn reporting_to(mut self, reporter: Arc<Mutex<gnoblin_client::Reporter>>) -> Self {
        let then = std::mem::replace(&mut self.reports, Arc::new(NoReports));
        self.reports = Arc::new(GuardianReports { reporter, then });
        self
    }

    /// The limits of the plugin's mailbox, instead of the defaults.
    #[must_use]
    pub const fn with_limits(mut self, limits: MailboxLimits) -> Self {
        self.limits = limits;
        self
    }

    /// How long the compositor's exit waits for the plugin's thread, instead of [`STOP_GRACE`].
    #[must_use]
    pub const fn with_stop_grace(mut self, grace: Duration) -> Self {
        self.grace = grace;
        self
    }

    /// The name of the plugin.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl std::fmt::Debug for InProcPluginSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InProcPluginSpec")
            .field("name", &self.name)
            .field("limits", &self.limits)
            .field("grace", &self.grace)
            .finish_non_exhaustive()
    }
}

/// How many items a delivery is, for the mailbox's bound.
fn weight(delivery: &TreeDelivery) -> usize {
    match delivery {
        TreeDelivery::Changed(batch) => {
            1 + batch.changes.len() + batch.events.len() + batch.answers.len() + batch.tracks.len()
        }
        TreeDelivery::Attached {
            outcome: Ok((_, snapshot)),
            ..
        } => 1 + snapshot.chunks.iter().map(Vec::len).sum::<usize>(),
        TreeDelivery::Attached { .. } | TreeDelivery::Reply { .. } => 1,
    }
}

/// What the frame has told the plugin and the plugin has not yet read, and the descriptor that says so.
struct Mailbox {
    /// The plugin's name, for the log.
    name: String,
    limits: MailboxLimits,
    state: Mutex<MailboxState>,
    /// An eventfd: readable while something waits, and for good once the mailbox is closed.
    wake: OwnedFd,
}

#[derive(Default)]
struct MailboxState {
    queue: VecDeque<TreeDelivery>,
    items: usize,
    /// When the oldest delivery that is still waiting arrived.
    waiting_since: Option<Instant>,
    /// Why the plugin is no longer served, once it is not. What is waiting is still read first.
    closed: Option<String>,
    /// Whether the compositor closed the mailbox because the plugin did not drain it. The plugin may come back from that and
    /// be served again ([`Mailbox::restart`]); from an end or a stop it may not.
    detached: bool,
}

impl Mailbox {
    fn new(name: &str, limits: MailboxLimits) -> std::io::Result<Self> {
        let wake = rustix::event::eventfd(
            0,
            rustix::event::EventfdFlags::CLOEXEC | rustix::event::EventfdFlags::NONBLOCK,
        )?;
        Ok(Self {
            name: name.to_owned(),
            limits,
            state: Mutex::new(MailboxState::default()),
            wake,
        })
    }

    fn state(&self) -> MutexGuard<'_, MailboxState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn signal(&self) {
        // A full counter or a closed descriptor has nothing more to say: the plugin is already told, or gone.
        let _ = rustix::io::write(&self.wake, &1u64.to_ne_bytes());
    }

    /// Queues `delivery` and wakes the plugin. `false` when the plugin took nothing for too long or has too much waiting:
    /// the mailbox is then closed, and the caller detaches the plugin.
    fn push(&self, delivery: TreeDelivery) -> bool {
        let now = Instant::now();
        let mut state = self.state();
        if state.closed.is_some() {
            // The plugin is gone or stopping; nobody reads this.
            return true;
        }
        let stalled = state
            .waiting_since
            .is_some_and(|since| now.saturating_duration_since(since) > self.limits.stall);
        let weight = weight(&delivery);
        if stalled || state.items + weight > self.limits.items {
            let why = if stalled {
                format!(
                    "the plugin took nothing for {} seconds",
                    self.limits.stall.as_secs_f64()
                )
            } else {
                format!("more than {} items would wait for the plugin", self.limits.items)
            };
            state.queue.clear();
            state.items = 0;
            state.closed = Some(why.clone());
            state.detached = true;
            drop(state);
            self.signal();
            log::error!(area = "plugin", plugin = %self.name, "{why}, so the compositor lets go of it: its hold is released and its nodes are reaped until it attaches again");
            return false;
        }
        state.items += weight;
        state.waiting_since.get_or_insert(now);
        state.queue.push_back(delivery);
        drop(state);
        self.signal();
        true
    }

    /// Takes everything that waits, in arrival order. Once the mailbox is closed and empty this is the error the plugin
    /// reads as a closed socket.
    fn drain(&self) -> Result<Vec<TreeDelivery>, LinkError> {
        let mut state = self.state();
        if state.queue.is_empty()
            && let Some(why) = &state.closed
        {
            return Err(LinkError(why.clone()));
        }
        let taken: Vec<TreeDelivery> = state.queue.drain(..).collect();
        state.items = 0;
        state.waiting_since = None;
        if state.closed.is_none() {
            // Cleared under the lock, so a push that follows signals again: no delivery is left unsignalled.
            let mut counter = [0u8; 8];
            let _ = rustix::io::read(&self.wake, &mut counter);
        }
        Ok(taken)
    }

    /// Ends the service: what is waiting is still read, and then every read is `why`. An end or a stop is final, also for a
    /// plugin the compositor had let go of.
    fn close(&self, why: &str) {
        let mut state = self.state();
        if state.closed.is_none() {
            state.closed = Some(why.to_owned());
        }
        state.detached = false;
        drop(state);
        self.signal();
    }

    /// Why the compositor closed the mailbox for not being drained, while that is the reason it is closed.
    fn detached(&self) -> Option<String> {
        let state = self.state();
        state.detached.then(|| state.closed.clone()).flatten()
    }

    /// Clears what a former attachment left (what waits, the wake-up, a let-go for not draining) so the same mailbox serves the
    /// next one. `false` when the mailbox is closed for good: the plugin ended or the compositor is stopping.
    fn restart(&self) -> bool {
        let mut state = self.state();
        if state.closed.is_some() && !state.detached {
            return false;
        }
        state.closed = None;
        state.detached = false;
        state.queue.clear();
        state.items = 0;
        state.waiting_since = None;
        let mut counter = [0u8; 8];
        let _ = rustix::io::read(&self.wake, &mut counter);
        true
    }
}

impl LocalSink for Mailbox {
    fn deliver(&self, delivery: TreeDelivery) -> bool {
        self.push(delivery)
    }
}

/// The plugin's end of the tree: a [`TreeLink`] that calls the tree host in this process and reads what the frame tells it
/// from a mailbox. It is what a plugin is handed instead of a socket.
pub struct InProcLink {
    host: TreeHostHandle,
    client: ClientId,
    mailbox: Arc<Mailbox>,
    next_request: u64,
    pending: Vec<TreeIncoming>,
}

impl InProcLink {
    fn take_request_id(&mut self) -> u64 {
        let id = self.next_request;
        self.next_request += 1;
        id
    }
}

impl TreeLink for InProcLink {
    fn attach(&mut self, version: u64) -> Result<(), LinkError> {
        if version != TREE_VERSION {
            return Err(LinkError(format!("tree version {version} is not served")));
        }
        let id = self.take_request_id();
        // The in-process plugin is the session owner's by construction: the compositor started it.
        self.host.attach(self.client, id, true, AttachMode::Holder);
        Ok(())
    }

    fn transact(&mut self, tx: &TreeTx) -> Result<(), LinkError> {
        // The same wire form, and the same conversion in the host, as a socket plugin's transaction, so a write is
        // admitted or refused identically. The host takes the ops out of the arguments, and the call texts with them.
        let args = TransactArgs {
            base_serial: tx.base_serial,
            serial: tx.serial,
            ops: tx.ops.iter().map(to_op).collect(),
        };
        let id = self.take_request_id();
        if let Some(reply) = self.host.transact(self.client, id, args) {
            // Decided at once (not the holder, or a transaction that does not convert): answered through the mailbox,
            // in order with everything else, as the dispatcher answers on the connection.
            self.host
                .deliver(self.client, TreeDelivery::Reply { request_id: id, reply });
        }
        Ok(())
    }

    fn poll(&mut self) -> Result<Vec<TreeIncoming>, LinkError> {
        for delivery in self.mailbox.drain()? {
            for message in delivery.into_messages() {
                self.pending.push(incoming(message)?);
            }
        }
        Ok(std::mem::take(&mut self.pending))
    }

    fn wait_fd(&self) -> Option<BorrowedFd<'_>> {
        Some(self.mailbox.wake.as_fd())
    }
}

/// One message as the plugin reads it: the socket link's own translation of the same payload.
fn incoming(message: TreeMessage) -> Result<TreeIncoming, LinkError> {
    match message {
        TreeMessage::Attached { payload, .. } => Ok(incoming_attached(payload)),
        TreeMessage::AttachRefused { code, .. } => {
            Err(LinkError(format!("the compositor refused tree attach: {code}")))
        }
        TreeMessage::Snapshot(payload) => incoming_snapshot(payload),
        TreeMessage::Replied { payload, .. } => Ok(incoming_reply(payload)),
        TreeMessage::Changes(payload) => incoming_changes(payload),
        TreeMessage::Answer(payload) => Ok(incoming_answer(payload)),
        TreeMessage::TrackEnded(payload) => Ok(incoming_track_ended(payload)),
        TreeMessage::Chord(payload) => Ok(incoming_chord(payload)),
        TreeMessage::Gesture(payload) => Ok(incoming_gesture(payload)),
        TreeMessage::PointerChord(payload) => Ok(incoming_pointer_chord(payload)),
        TreeMessage::PointerButton(payload) => Ok(incoming_pointer_button(payload)),
        TreeMessage::Event(payload) => Ok(incoming_event(payload)),
    }
}

/// How the plugin's thread ended, for the thread that stops it to wait on.
struct Ended {
    end: Mutex<Option<PluginEnd>>,
    ended: Condvar,
    /// Whether [`PluginReports::ended`] has been called: a thread abandoned by a stop that ends later does not report
    /// again.
    reported: AtomicBool,
}

/// A plugin running on its own thread in the compositor process, and what stops it.
pub(crate) struct InProcPlugin {
    name: String,
    client: ClientId,
    host: TreeHostHandle,
    mailbox: Arc<Mailbox>,
    stop: PluginStop,
    reports: Arc<dyn PluginReports>,
    grace: Duration,
    ended: Arc<Ended>,
    thread: Option<JoinHandle<()>>,
}

impl InProcPlugin {
    /// Starts `spec`'s plugin on a thread of its own, served by `host`. The plugin attaches itself, through its link, when
    /// it is ready; nothing is attached here.
    ///
    /// # Errors
    ///
    /// The mailbox's descriptor or the thread could not be created.
    pub(crate) fn spawn(host: &TreeHostHandle, spec: InProcPluginSpec) -> std::io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let client = ClientId::new(FIRST_CLIENT + NEXT.fetch_add(1, Ordering::Relaxed));
        let mailbox = Arc::new(Mailbox::new(&spec.name, spec.limits)?);
        let stop = PluginStop::default();
        let ended = Arc::new(Ended {
            end: Mutex::new(None),
            ended: Condvar::new(),
            reported: AtomicBool::new(false),
        });
        host.serve_locally(client, Arc::clone(&mailbox) as Arc<dyn LocalSink>);
        let InProcPluginSpec {
            name,
            entry,
            reports,
            grace,
            ..
        } = spec;
        let thread = std::thread::Builder::new().name(format!("gnoblin-plugin-{name}")).spawn({
            let link = InProcLink {
                host: host.clone(),
                client,
                mailbox: Arc::clone(&mailbox),
                next_request: 1,
                pending: Vec::new(),
            };
            let context = InProcContext {
                stop: stop.clone(),
                reports: Arc::clone(&reports),
                relinker: Relinker {
                    host: host.clone(),
                    client,
                    mailbox: Arc::clone(&mailbox),
                },
            };
            let ended = Arc::clone(&ended);
            let host = host.clone();
            let mailbox = Arc::clone(&mailbox);
            let name = name.clone();
            let stop = stop.clone();
            let reports = Arc::clone(&reports);
            move || {
                let outcome = catch_unwind(AssertUnwindSafe(|| entry(Box::new(link), context)));
                let end = match outcome {
                    Ok(Ok(())) => PluginEnd::Returned,
                    Ok(Err(error)) => PluginEnd::Failed(error.to_string()),
                    Err(payload) => PluginEnd::Panicked(panic_message(payload.as_ref())),
                };
                // Contained before anything is reported: the mailbox is closed and the plugin detached, so the hold is
                // released, its nodes are reaped and the compositor's window management has the windows again.
                mailbox.close("the plugin ended");
                host.detach_locally(client);
                match &end {
                    PluginEnd::Returned if stop.requested() => {
                        log::info!(area = "plugin", plugin = %name, "the in-process plugin stopped");
                    }
                    PluginEnd::Returned => {
                        log::error!(area = "plugin", plugin = %name, "the in-process plugin returned while the session runs, so the tree is detached");
                    }
                    PluginEnd::Failed(why) | PluginEnd::Panicked(why) => {
                        log::error!(area = "plugin", plugin = %name, %why, "the in-process plugin ended with an error, so the tree is detached and the session continues without it");
                    }
                    PluginEnd::Abandoned => {}
                }
                *ended.end.lock().unwrap_or_else(PoisonError::into_inner) = Some(end.clone());
                ended.ended.notify_all();
                if !ended.reported.swap(true, Ordering::AcqRel) {
                    reports.ended(&end);
                }
            }
        });
        let thread = match thread {
            Ok(thread) => thread,
            Err(error) => {
                host.detach_locally(client);
                return Err(error);
            }
        };
        Ok(Self {
            name,
            client,
            host: host.clone(),
            mailbox,
            stop,
            reports,
            grace,
            ended,
            thread: Some(thread),
        })
    }

    /// Stops the plugin with the compositor: asks it to stop, wakes it, waits up to the grace for its thread to end and
    /// joins it. A thread that does not end in time is abandoned, and the tree is detached for it. Returns how the plugin
    /// ended.
    pub(crate) fn stop(mut self) -> PluginEnd {
        self.stop.request();
        self.mailbox.close("the compositor is stopping");
        let deadline = Instant::now() + self.grace;
        let mut end = self.ended.end.lock().unwrap_or_else(PoisonError::into_inner);
        while end.is_none() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            end = self
                .ended
                .ended
                .wait_timeout(end, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        let finished = end.clone();
        drop(end);
        if let Some(finished) = finished {
            // The thread has recorded its end and is about to return: the join is short.
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
            return finished;
        }
        log::error!(area = "plugin", plugin = %self.name, grace_ms = self.grace.as_millis(), "the in-process plugin did not stop in time and is abandoned");
        self.host.detach_locally(self.client);
        // The handle is dropped, which detaches the thread: it ends with the process.
        self.thread = None;
        let end = PluginEnd::Abandoned;
        if !self.ended.reported.swap(true, Ordering::AcqRel) {
            self.reports.ended(&end);
        }
        end
    }
}

/// The message of a panic payload: a `&str` or a `String`, and a note for anything else.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|message| (*message).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic that carried no text".to_owned())
}

#[cfg(test)]
mod tests {
    //! The plugin host without a compositor: the test thread plays the compositor thread, driving a `TreeFrame` the way
    //! the session's loop does, and a real plugin thread talks to it through the link.

    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::mpsc::{Receiver, channel};

    use gnoblin_render::scene_ids::COMPOSITOR_ID_BASE;
    use gnoblin_render::transaction::{TreeChange, TreeOp, TreeTransaction};
    use gnoblin_render::{Actor, NodeSpec, Scene};
    use gnoblin_tree_client::session::TreeSession;
    use gnoblin_tree_client::tree_mirror::{TxOp, TxReply};
    use gnoblin_types::{NodeId, Rect};
    use gnoblin_wayland::TreeFrame;

    use super::*;
    use crate::ipc::IpcEvent;

    const ROOT: NodeId = NodeId::new(1);

    /// One tree host, its frame and its scene, driven from the test's thread.
    struct Rig {
        host: TreeHostHandle,
        frame: TreeFrame,
        scene: Scene,
        events: Receiver<IpcEvent>,
    }

    impl Rig {
        fn new() -> Self {
            let (sender, events) = crate::ipc::events();
            let host = TreeHostHandle::new(sender).expect("the host builds");
            let frame = TreeFrame::with_hooks(host.hooks());
            let mut scene = Scene::new();
            scene
                .insert_as(Actor::Compositor, ROOT, NodeSpec::new(Rect::new(0, 0, 100, 100)))
                .expect("the root inserts");
            scene.set_root(Some(ROOT)).expect("the root is named");
            Self {
                host,
                frame,
                scene,
                events,
            }
        }

        fn pump(&mut self) {
            self.frame.drain(&mut self.scene, Instant::now);
        }

        /// Runs frames until `done`, as the compositor's loop would, or fails.
        fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !done(self) {
                assert!(Instant::now() < deadline, "never saw {what}");
                self.pump();
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        /// Whether a second connection can take the tree now: the answer to its attach, decided by the frame.
        fn another_holder_may_attach(&mut self, client: u64) -> bool {
            self.host.attach(ClientId::new(client), 1, true, AttachMode::Holder);
            let mut outcome = None;
            self.until("the attach outcome", |rig| {
                while let Ok(event) = rig.events.try_recv() {
                    if let IpcEvent::Tree {
                        delivery: TreeDelivery::Attached { outcome: answer, .. },
                        ..
                    } = event
                    {
                        outcome = Some(answer.is_ok());
                    }
                }
                outcome.is_some()
            });
            if outcome == Some(true) {
                // Let go again, so the next question is asked of a free tree.
                self.host.detach(ClientId::new(client));
                self.pump();
                return true;
            }
            false
        }

        /// Queues a transaction of the compositor's own that adds a node under the root, so the frame publishes a batch.
        fn make_a_change(&self, id: u64) {
            let node = NodeId::new(id);
            self.frame.queue().submit(
                0,
                TreeTransaction::new(vec![
                    TreeOp::New {
                        class: "node".to_owned(),
                        id: node,
                    },
                    TreeOp::Insert {
                        node,
                        parent: ROOT,
                        index: None,
                    },
                ]),
                || true,
                |_, _| {},
            );
        }
    }

    /// Reads the link until `done` holds of everything read so far, sleeping on its descriptor between reads.
    fn read_until(link: &mut dyn TreeLink, mut done: impl FnMut(&[TreeIncoming]) -> bool) -> Vec<TreeIncoming> {
        let mut read = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(&read) {
            assert!(Instant::now() < deadline, "the link never said it: {read:?}");
            if let Some(fd) = link.wait_fd() {
                let _ = gnoblin_client::wait_readable(&[fd], Duration::from_millis(50));
            }
            read.extend(link.poll().expect("the link is open"));
        }
        read
    }

    fn attached_and_snapshotted(read: &[TreeIncoming]) -> bool {
        read.iter().any(|message| matches!(message, TreeIncoming::Attached(_)))
            && read
                .iter()
                .any(|message| matches!(message, TreeIncoming::Snapshot { last: true, .. }))
    }

    fn reply_of(read: &[TreeIncoming]) -> Option<TxReply> {
        read.iter().find_map(|message| match message {
            TreeIncoming::Reply(reply) => Some(reply.clone()),
            _ => None,
        })
    }

    /// A latch a thread waits on until the test opens it.
    #[derive(Clone, Default)]
    struct Gate {
        open: Arc<(Mutex<bool>, Condvar)>,
    }

    impl Gate {
        fn wait(&self) {
            let (open, changed) = &*self.open;
            let mut open = open.lock().unwrap_or_else(PoisonError::into_inner);
            while !*open {
                open = changed.wait(open).unwrap_or_else(PoisonError::into_inner);
            }
        }

        fn release(&self) {
            let (open, changed) = &*self.open;
            *open.lock().unwrap_or_else(PoisonError::into_inner) = true;
            changed.notify_all();
        }
    }

    /// Records how the plugin ended.
    #[derive(Default)]
    struct Ends(Mutex<Vec<PluginEnd>>);

    impl Ends {
        fn all(&self) -> Vec<PluginEnd> {
            self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
        }
    }

    impl PluginReports for Ends {
        fn ended(&self, end: &PluginEnd) {
            self.0.lock().unwrap_or_else(PoisonError::into_inner).push(end.clone());
        }
    }

    /// A plugin that attaches, makes a node under the root and reports the answer, then returns.
    fn plugin_that_makes_a_node(answer: std::sync::mpsc::Sender<(u64, TxReply)>) -> InProcPluginSpec {
        InProcPluginSpec::new("makes-a-node", move |mut link, _context| {
            link.attach(1).expect("the attach is sent");
            let read = read_until(link.as_mut(), attached_and_snapshotted);
            let Some(TreeIncoming::Attached(attached)) = read.first() else {
                return Err("the attach answer comes first".into());
            };
            let id = (attached.epoch << 32) | 1;
            link.transact(&TreeTx {
                base_serial: attached.serial,
                serial: attached.serial + 1,
                ops: vec![
                    TxOp::New {
                        id,
                        class: "node".to_owned(),
                    },
                    TxOp::Insert {
                        node: id,
                        parent: attached.root,
                        index: 0,
                    },
                ],
            })
            .expect("the transaction is sent");
            let reply = reply_of(&read_until(link.as_mut(), |read| reply_of(read).is_some())).expect("a reply");
            answer.send((id, reply)).expect("the test is waiting");
            Ok(())
        })
    }

    #[test]
    fn a_plugin_on_its_own_thread_attaches_reads_the_snapshot_and_transacts_through_the_link() {
        let mut rig = Rig::new();
        let (answer, answered) = channel();
        let plugin = InProcPlugin::spawn(&rig.host, plugin_that_makes_a_node(answer)).expect("the plugin starts");
        let mut reply = None;
        rig.until("the plugin's transaction", |_| {
            reply = answered.try_recv().ok();
            reply.is_some()
        });
        let (id, reply) = reply.expect("an answer");
        assert!(reply.applied, "the transaction applies: {reply:?}");
        assert!(rig.scene.contains(NodeId::new(id)), "the plugin's node is in the scene");
        assert_eq!(plugin.stop(), PluginEnd::Returned);
    }

    /// A plugin that attaches and then waits on `gate` without ever reading its link, as a hung one does.
    fn plugin_that_hangs(gate: &Gate, limits: MailboxLimits) -> (InProcPluginSpec, Receiver<()>) {
        let held = gate.clone();
        let (attached, attached_rx) = channel();
        let spec = InProcPluginSpec::new("hangs", move |mut link, _context| {
            link.attach(1).expect("the attach is sent");
            read_until(link.as_mut(), attached_and_snapshotted);
            attached.send(()).expect("the test is waiting");
            held.wait();
            Ok(())
        })
        .with_limits(limits)
        .with_stop_grace(Duration::from_millis(150));
        (spec, attached_rx)
    }

    #[test]
    fn a_second_holder_is_refused_while_the_plugin_holds_the_tree_and_may_attach_once_the_plugin_ended() {
        let mut rig = Rig::new();
        let gate = Gate::default();
        let (spec, attached) = plugin_that_hangs(&gate, MailboxLimits::default());
        let plugin = InProcPlugin::spawn(&rig.host, spec).expect("the plugin starts");
        rig.until("the plugin's attach", |_| attached.try_recv().is_ok());
        assert!(rig.scene.holder_attached(), "the holder is attached");
        assert!(!rig.another_holder_may_attach(5), "a second holder is refused");

        gate.release();
        assert_eq!(plugin.stop(), PluginEnd::Returned);
        // The plugin ended, so the hold is released.
        rig.until("the hold released", |rig| rig.another_holder_may_attach(6));
    }

    /// How a plugin that attaches and then ends the way `ends` says was ended and reported, with the tree free for another.
    fn ended_as(ends: impl FnOnce() -> Result<(), PluginError> + Send + 'static) -> (PluginEnd, Vec<PluginEnd>) {
        let mut rig = Rig::new();
        let reports = Arc::new(Ends::default());
        let spec = InProcPluginSpec::new("ends", move |mut link, _context| {
            link.attach(1).expect("the attach is sent");
            read_until(link.as_mut(), attached_and_snapshotted);
            ends()
        })
        .with_reports(reports.clone());
        let plugin = InProcPlugin::spawn(&rig.host, spec).expect("the plugin starts");
        rig.until("the plugin's end", |_| !reports.all().is_empty());
        let stopped = plugin.stop();
        // The compositor goes on: the frame still runs, and no holder is left to refuse another.
        rig.until("the hold released", |rig| rig.another_holder_may_attach(9));
        assert!(!rig.scene.holder_attached(), "the window manager has the windows again");
        (stopped, reports.all())
    }

    #[test]
    fn a_plugin_that_did_not_start_lets_go_of_the_tree_and_attaches_again_over_a_fresh_link() {
        let mut rig = Rig::new();
        let (progress, progressed) = channel::<&'static str>();
        let (go, goes) = channel::<()>();
        let spec = InProcPluginSpec::new("retries", move |mut link, context| {
            link.attach(1).expect("the attach is sent");
            read_until(link.as_mut(), attached_and_snapshotted);
            progress.send("attached").expect("the test is waiting");
            // The start failed after it attached: let go, and take the fresh link the next try attaches over.
            goes.recv().map_err(|_| "the test went away")?;
            let mut fresh = context.relink().ok_or("the compositor gave no fresh link")?;
            progress.send("relinked").expect("the test is waiting");
            goes.recv().map_err(|_| "the test went away")?;
            fresh.attach(1).expect("the second attach is sent");
            read_until(fresh.as_mut(), attached_and_snapshotted);
            progress.send("reattached").expect("the test is waiting");
            Ok(())
        });
        let plugin = InProcPlugin::spawn(&rig.host, spec).expect("the plugin starts");
        let waited_for = |rig: &mut Rig, what: &'static str| {
            rig.until(what, |_| progressed.try_recv().is_ok_and(|said| said == what));
        };
        waited_for(&mut rig, "attached");
        assert!(rig.scene.holder_attached(), "the first attempt holds the tree");

        go.send(()).expect("the plugin waits");
        waited_for(&mut rig, "relinked");
        rig.until("the hold released", |rig| !rig.scene.holder_attached());
        assert!(
            rig.another_holder_may_attach(7),
            "the window manager's turn: another holder may take the tree"
        );

        go.send(()).expect("the plugin waits");
        waited_for(&mut rig, "reattached");
        assert!(
            rig.scene.holder_attached(),
            "the second attempt holds it over the fresh link"
        );
        assert_eq!(plugin.stop(), PluginEnd::Returned);
    }

    #[test]
    fn a_relink_is_refused_once_the_compositor_is_stopping() {
        let mut rig = Rig::new();
        let (answer, answered) = channel::<bool>();
        let (go, goes) = channel::<()>();
        let spec = InProcPluginSpec::new("late", move |_link, context| {
            goes.recv().map_err(|_| "the test went away")?;
            answer.send(context.relink().is_some()).expect("the test is waiting");
            Ok(())
        });
        let plugin = InProcPlugin::spawn(&rig.host, spec).expect("the plugin starts");
        plugin.stop.requested.store(true, Ordering::Release);
        go.send(()).expect("the plugin waits");
        let mut relinked = None;
        rig.until("the answer", |_| {
            relinked = answered.try_recv().ok();
            relinked.is_some()
        });
        assert_eq!(
            relinked,
            Some(false),
            "a stopping compositor gives no link to try again over"
        );
        assert_eq!(plugin.stop(), PluginEnd::Returned);
    }

    #[test]
    fn a_plugin_that_returns_is_detached_and_reported_once() {
        let (end, reported) = ended_as(|| Ok(()));
        assert_eq!(end, PluginEnd::Returned);
        assert_eq!(reported, [PluginEnd::Returned]);
    }

    #[test]
    fn a_plugin_that_fails_is_detached_and_reported_with_its_error() {
        let (end, reported) = ended_as(|| Err("no fonts".into()));
        assert_eq!(end, PluginEnd::Failed("no fonts".to_owned()));
        assert_eq!(reported, [end]);
    }

    #[test]
    fn a_plugin_that_panics_is_contained_detached_and_reported_with_its_message() {
        let (end, reported) = ended_as(|| panic!("the runtime fell over"));
        assert_eq!(end, PluginEnd::Panicked("the runtime fell over".to_owned()));
        assert_eq!(reported, [end]);
    }

    #[test]
    fn a_hung_plugin_costs_the_frame_nothing_and_is_detached_once_its_mailbox_is_over_the_limit() {
        let mut rig = Rig::new();
        let gate = Gate::default();
        let (spec, attached) = plugin_that_hangs(
            &gate,
            MailboxLimits {
                items: 64,
                stall: Duration::from_secs(3600),
            },
        );
        let plugin = InProcPlugin::spawn(&rig.host, spec).expect("the plugin starts");
        rig.until("the plugin's attach", |_| attached.try_recv().is_ok());

        // Frames that each publish a batch to a plugin that reads none of them: none may wait for the plugin.
        let mut slowest = Duration::ZERO;
        for id in 0x100..0x140 {
            rig.make_a_change(id);
            let started = Instant::now();
            rig.pump();
            slowest = slowest.max(started.elapsed());
        }
        assert!(
            slowest < Duration::from_millis(250),
            "a frame waited for the hung plugin: {slowest:?}"
        );
        // Over the limit: the plugin was detached, and another may hold the tree.
        rig.until("the hung plugin detached", |rig| rig.another_holder_may_attach(7));

        gate.release();
        assert_eq!(plugin.stop(), PluginEnd::Returned);
    }

    #[test]
    fn a_plugin_that_takes_nothing_for_the_stall_limit_is_detached() {
        let mut rig = Rig::new();
        let gate = Gate::default();
        let (spec, attached) = plugin_that_hangs(
            &gate,
            MailboxLimits {
                items: usize::MAX / 2,
                stall: Duration::from_millis(100),
            },
        );
        let plugin = InProcPlugin::spawn(&rig.host, spec).expect("the plugin starts");
        rig.until("the plugin's attach", |_| attached.try_recv().is_ok());
        rig.make_a_change(0x100);
        rig.pump();
        assert!(
            !rig.another_holder_may_attach(7),
            "inside the stall limit the plugin still holds the tree"
        );
        std::thread::sleep(Duration::from_millis(150));
        rig.make_a_change(0x101);
        rig.until("the stalled plugin detached", |rig| rig.another_holder_may_attach(8));
        gate.release();
        assert_eq!(plugin.stop(), PluginEnd::Returned);
    }

    #[test]
    fn a_plugin_let_go_for_taking_nothing_is_told_why_when_it_comes_back_and_attaches_again_over_a_fresh_link() {
        let mut rig = Rig::new();
        let gate = Gate::default();
        let (progress, progressed) = channel::<(&'static str, Option<String>)>();
        let spec = InProcPluginSpec::new("comes-back", {
            let gate = gate.clone();
            move |mut link, context| {
                link.attach(1).expect("the attach is sent");
                read_until(link.as_mut(), attached_and_snapshotted);
                progress
                    .send(("attached", context.detached()))
                    .expect("the test is waiting");
                // Held, as by a callback that runs long, until the test lets it go on.
                gate.wait();
                progress
                    .send(("back", context.detached()))
                    .expect("the test is waiting");
                let mut fresh = context.relink().ok_or("the compositor gave no fresh link")?;
                fresh.attach(1).expect("the second attach is sent");
                read_until(fresh.as_mut(), attached_and_snapshotted);
                progress
                    .send(("reattached", context.detached()))
                    .expect("the test is waiting");
                Ok(())
            }
        })
        .with_limits(MailboxLimits {
            items: usize::MAX / 2,
            stall: Duration::from_millis(100),
        });
        let plugin = InProcPlugin::spawn(&rig.host, spec).expect("the plugin starts");
        let heard = |rig: &mut Rig, what: &'static str| {
            let mut said = None;
            rig.until(what, |_| {
                said = progressed.try_recv().ok().filter(|(step, _)| *step == what);
                said.is_some()
            });
            said.and_then(|(_, why)| why)
        };
        assert_eq!(
            heard(&mut rig, "attached"),
            None,
            "a plugin that is served was not let go"
        );

        // Something waits for the plugin past the stall limit: the compositor lets go of it.
        rig.make_a_change(0x100);
        rig.pump();
        std::thread::sleep(Duration::from_millis(150));
        rig.make_a_change(0x101);
        rig.until("the stalled plugin let go", |rig| rig.another_holder_may_attach(7));

        // Its thread comes back, reads why, and holds the tree again over a fresh link.
        gate.release();
        let why = heard(&mut rig, "back").expect("the plugin is told it was let go");
        assert!(why.contains("took nothing"), "{why}");
        assert_eq!(
            heard(&mut rig, "reattached"),
            None,
            "a plugin that attached again is served"
        );
        assert!(rig.scene.holder_attached(), "the plugin holds the tree again");
        assert_eq!(plugin.stop(), PluginEnd::Returned);
    }

    #[test]
    fn stop_wakes_a_plugin_asleep_on_its_link_and_joins_its_thread() {
        let mut rig = Rig::new();
        let (attached, attached_rx) = channel();
        let spec = InProcPluginSpec::new("sleeps", move |mut link, context| {
            link.attach(1).expect("the attach is sent");
            read_until(link.as_mut(), attached_and_snapshotted);
            attached.send(()).expect("the test is waiting");
            // Asleep on the link for as long as it takes: only the end of the compositor wakes it.
            while link.poll().is_ok() && !context.stop.requested() {
                if let Some(fd) = link.wait_fd() {
                    let _ = gnoblin_client::wait_readable(&[fd], Duration::from_secs(60));
                }
            }
            Ok(())
        });
        let plugin = InProcPlugin::spawn(&rig.host, spec).expect("the plugin starts");
        rig.until("the plugin's attach", |_| attached_rx.try_recv().is_ok());
        let started = Instant::now();
        assert_eq!(plugin.stop(), PluginEnd::Returned);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the stop waited for the sleeping plugin"
        );
    }

    #[test]
    fn stop_abandons_a_plugin_that_will_not_end_after_the_grace_and_reports_it_once() {
        let mut rig = Rig::new();
        let gate = Gate::default();
        let reports = Arc::new(Ends::default());
        let (spec, attached) = plugin_that_hangs(&gate, MailboxLimits::default());
        let plugin = InProcPlugin::spawn(&rig.host, spec.with_reports(reports.clone())).expect("the plugin starts");
        rig.until("the plugin's attach", |_| attached.try_recv().is_ok());
        let started = Instant::now();
        assert_eq!(plugin.stop(), PluginEnd::Abandoned);
        let waited = started.elapsed();
        assert!(
            waited >= Duration::from_millis(150) && waited < Duration::from_secs(5),
            "{waited:?}"
        );
        // The abandoned plugin's hold is released, so the compositor's window management has the windows.
        rig.until("the hold released", |rig| rig.another_holder_may_attach(7));
        // When the thread does end it does not report again.
        gate.release();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(reports.all(), [PluginEnd::Abandoned]);
    }

    #[test]
    fn a_transaction_before_the_plugin_holds_the_tree_is_refused_through_the_mailbox_in_order() {
        let mut rig = Rig::new();
        let (answer, answered) = channel();
        let spec = InProcPluginSpec::new("early", move |mut link, _context| {
            link.transact(&TreeTx {
                base_serial: 0,
                serial: 1,
                ops: vec![TxOp::New {
                    id: 1 << 32,
                    class: "node".to_owned(),
                }],
            })
            .expect("the transaction is sent");
            answer
                .send(reply_of(&read_until(link.as_mut(), |read| reply_of(read).is_some())))
                .expect("the test is waiting");
            Ok(())
        });
        let plugin = InProcPlugin::spawn(&rig.host, spec).expect("the plugin starts");
        let reply = answered
            .recv_timeout(Duration::from_secs(10))
            .expect("the plugin answered");
        rig.pump();
        assert_eq!(reply.expect("a reply").code, "not-privileged");
        assert_eq!(plugin.stop(), PluginEnd::Returned);
    }

    /// A plugin's link that runs the compositor's next frame as soon as the attach is sent, on the test's thread, so the attach
    /// and the frame that decides it happen in one known order.
    struct FramedLink {
        link: InProcLink,
        rig: Rc<RefCell<Rig>>,
    }

    impl TreeLink for FramedLink {
        fn attach(&mut self, version: u64) -> Result<(), LinkError> {
            self.link.attach(version)?;
            self.rig.borrow_mut().pump();
            Ok(())
        }

        fn transact(&mut self, tx: &TreeTx) -> Result<(), LinkError> {
            self.link.transact(tx)
        }

        fn poll(&mut self) -> Result<Vec<TreeIncoming>, LinkError> {
            self.link.poll()
        }
    }

    #[test]
    fn a_plugin_that_attaches_in_the_frame_that_announces_a_node_the_compositor_made_hears_of_it_once() {
        let rig = Rc::new(RefCell::new(Rig::new()));
        // An observer keeps the tree attached, as the session's services do when they follow the lock, so the compositor
        // announces its own changes.
        let observer = ClientId::new(5);
        rig.borrow().host.attach(observer, 1, true, AttachMode::Observer);
        rig.borrow_mut().pump();
        // The compositor makes a node of its own, as it does for a screen: it is in the scene at once, and the next frame
        // announces it.
        let node = NodeId::new(COMPOSITOR_ID_BASE + 4);
        {
            let mut rig = rig.borrow_mut();
            let mut spec = NodeSpec::new(Rect::new(0, 0, 10, 10));
            spec.parent = Some(ROOT);
            rig.scene
                .insert_as(Actor::Compositor, node, spec)
                .expect("the compositor's node inserts");
            rig.scene
                .set_class(node, Some("node".to_owned()))
                .expect("the node takes a class");
            rig.frame.record(TreeChange::Created {
                node,
                class: "node".to_owned(),
                index: 0,
            });
            rig.frame.record(TreeChange::Parented {
                node,
                parent: ROOT,
                index: 0,
            });
        }
        // The plugin attaches, and that very frame decides the attach.
        let client = ClientId::new(FIRST_CLIENT);
        let mailbox = Arc::new(Mailbox::new("framed", MailboxLimits::default()).expect("a mailbox"));
        let host = rig.borrow().host.clone();
        host.serve_locally(client, Arc::clone(&mailbox) as Arc<dyn LocalSink>);
        let link = FramedLink {
            link: InProcLink {
                host,
                client,
                mailbox,
                next_request: 1,
                pending: Vec::new(),
            },
            rig: Rc::clone(&rig),
        };
        let mut tree = TreeSession::attach(Box::new(link), Duration::from_secs(10)).expect("the plugin attaches");
        tree.pump()
            .expect("the plugin's mirror takes every batch it is sent after its snapshot");
        assert!(
            tree.exists(node.get()),
            "the plugin's snapshot holds the compositor's node"
        );
        // The observer heard of the node once.
        let mut heard = 0;
        while let Ok(event) = rig.borrow().events.try_recv() {
            if let IpcEvent::Tree {
                client: to,
                delivery: TreeDelivery::Changed(batch),
            } = event
                && to == observer
            {
                heard += batch
                    .changes
                    .iter()
                    .filter(|change| matches!(change, TreeChange::Created { node: made, .. } if *made == node))
                    .count();
            }
        }
        assert_eq!(heard, 1, "the observer hears of the compositor's node once");
    }

    /// A reporter whose descriptor is a pipe the test reads, and the pipe's read end.
    fn pipe_reporter() -> (Arc<Mutex<gnoblin_client::Reporter>>, std::io::PipeReader) {
        use std::os::fd::IntoRawFd as _;
        let (read, write) = std::io::pipe().expect("a pipe");
        let number = write.into_raw_fd().to_string();
        let reporter = gnoblin_client::Reporter::new(move |name| {
            (name == gnoblin_proto::report::READY_VARIABLE).then(|| number.clone())
        });
        (Arc::new(Mutex::new(reporter)), read)
    }

    #[test]
    fn the_guardian_hears_what_the_plugin_reports_in_the_script_runtimes_wire_form() {
        use std::io::Read as _;
        let (reporter, mut read) = pipe_reporter();
        let seen = Arc::new(Ends::default());
        let spec = InProcPluginSpec::new("reports", |_link, context| {
            context.reports.config_accepted(0);
            context.reports.ready(0);
            Err("a failure after the reports".into())
        })
        .with_reports(seen.clone())
        .reporting_to(reporter.clone());
        let rig = Rig::new();
        let plugin = InProcPlugin::spawn(&rig.host, spec).expect("the plugin starts");
        let mut waited = 0;
        while seen.all().is_empty() && waited < 1000 {
            std::thread::sleep(Duration::from_millis(10));
            waited += 1;
        }
        let end = plugin.stop();
        assert_eq!(end, PluginEnd::Failed("a failure after the reports".to_owned()));
        // The plugin's thread has ended and dropped its copy of the reporter; this is the last one, and dropping it closes the
        // pipe's write end, which is what lets the test read to the end.
        drop(reporter);
        let mut text = String::new();
        read.read_to_string(&mut text).expect("the report");
        assert_eq!(
            text,
            "config-accepted 0\nready\nGNOBLIN_CONFIG_REVISION=0\n\n\
             config-rejected 0 the plugin failed: a failure after the reports\n"
        );
        assert_eq!(
            seen.all(),
            [PluginEnd::Failed("a failure after the reports".to_owned())]
        );
    }

    #[test]
    fn a_plugin_that_returns_is_not_reported_to_the_guardian_as_a_failure() {
        use std::io::Read as _;
        let (reporter, mut read) = pipe_reporter();
        let seen = Arc::new(Ends::default());
        let spec = InProcPluginSpec::new("returns", |_link, _context| Ok(()))
            .with_reports(seen.clone())
            .reporting_to(reporter.clone());
        let rig = Rig::new();
        let plugin = InProcPlugin::spawn(&rig.host, spec).expect("the plugin starts");
        let mut waited = 0;
        while seen.all().is_empty() && waited < 1000 {
            std::thread::sleep(Duration::from_millis(10));
            waited += 1;
        }
        assert_eq!(plugin.stop(), PluginEnd::Returned);
        drop(reporter);
        let mut text = String::new();
        read.read_to_string(&mut text).expect("the report");
        assert_eq!(text, "");
    }
}
