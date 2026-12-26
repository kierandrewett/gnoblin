//! Generation contexts, the registrations they own, the event queue and the dispatch loop.
//!
//! One [`GenerationHost`] holds every generation of every plugin and every registration a generation made, plus the queues the
//! compositor side publishes into. Each generation belongs to one plugin ([`GenerationInfo::plugin`]), and the generations of a
//! plugin are its chain: one serves, the next may be staged beside it, the rest retired. It knows nothing of the C ABI: a
//! registration is a boxed function and a boxed release, so a native plugin's `extern "C"` callbacks and a test's closures are
//! the same thing to it. The invariants this module keeps:
//!
//! - Each registration is owned by the generation that made it, and removed with it. Its release (a native plugin's
//!   `drop_user`) runs exactly once, on the host thread, before the generation's code can go away. Retiring one plugin's
//!   generation touches no registration of another plugin.
//! - An event is delivered in load order: the registrations of the plugin first in [`GenerationHost::set_order`] first, and
//!   within one plugin in the order they were made. A reload keeps the plugin's place, so the new generation's registrations
//!   come where the old one's did, before every plugin later in the order.
//! - A retired generation's calls are refused with [`CtxError::Retired`] and do nothing. Its record is kept so the answer
//!   stays "retired" rather than becoming "no such generation".
//! - A registration of a generation that is not active (staged for a reload) receives nothing while it is staged, and abandoning
//!   the stage discards it without a call. A listener made with [`GenerationHost::register_replaying_listener`] has one
//!   exception: it is told when its generation activates whether what it listens to was entered meanwhile (an event that
//!   [`Crossing`] says is an enter, not yet followed by a leave), and then hears that one event, before any event published
//!   later. Every other event it matched while staged is dropped, as for any staged listener. Abandoning the stage drops all of it
//!   with the registration.
//! - Plugin code never runs with the lock held. A callback may remove registrations, including its own: removing the running
//!   one defers its release until the callback returns.
//! - An event is delivered to a registration only if the registration still exists, is not marked dead, and its generation
//!   is active at the moment of the call: removed-before-call is checked, not assumed.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use gnoblin_core_abi as abi;

use crate::guard::{PANICS, contained, set_code_error};
use crate::log;

/// The most events the mailbox holds before the oldest is dropped. A host that never dispatches must not grow the
/// compositor's memory without bound.
pub const MAILBOX_CAP: usize = 65_536;

/// A generation's number: a sequence number the host never reuses.
pub type GenerationId = u64;
/// A registration's number: a sequence number the host never reuses.
pub type RegistrationId = u64;
/// A plugin's number: given by the host that loads the plugin, the same for every generation of the plugin.
pub type PluginId = u64;

/// The plugin a generation is loaded for: its number and its name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginRef {
    /// The plugin's number.
    pub id: PluginId,
    /// The plugin's name, as `config.kdl` names it.
    pub name: String,
}

impl PluginRef {
    /// The plugin numbered `id` and called `name`.
    pub fn new(id: PluginId, name: impl Into<String>) -> Self {
        Self { id, name: name.into() }
    }
}

/// Where a generation is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GenerationState {
    /// Loaded and initialising, or waiting for its reload to commit: its registrations receive nothing yet (a replaying listener
    /// is told at activation of the one enter it missed).
    Staged,
    /// LiveProcess: its registrations receive events.
    Active,
    /// Gone: every call it makes is refused.
    Retired,
}

/// What a generation says about itself: the facts `ctx_info` answers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GenerationInfo {
    /// The plugin the generation belongs to.
    pub plugin: PluginId,
    /// The plugin's name, as `config.kdl` names it.
    pub plugin_name: String,
    /// The file the generation was loaded from.
    pub module_path: String,
    /// The plugin's private state directory, empty when it has none.
    pub state_dir: String,
    /// How many reloads preceded this load.
    pub reload_count: u32,
}

/// Why a call scoped to a generation was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CtxError {
    /// The host never issued this generation.
    Unknown(GenerationId),
    /// The generation has retired: the call did nothing.
    Retired(GenerationId),
    /// The call needs the generation's host thread and was made from another.
    WrongThread(GenerationId),
}

impl CtxError {
    /// The ABI error code for this refusal.
    pub fn code(self) -> i32 {
        match self {
            Self::Unknown(_) => abi::E_STALE,
            Self::Retired(_) => abi::E_RETIRED,
            Self::WrongThread(_) => abi::E_THREAD,
        }
    }

    /// The text of the refusal for the call named `what`.
    pub fn message(self, what: &str) -> String {
        match self {
            Self::Unknown(id) => format!("{what}: no generation {id}"),
            Self::Retired(id) => format!("generation {id} has been retired; {what} did nothing"),
            Self::WrongThread(id) => format!("{what} must be called on the host thread of generation {id}"),
        }
    }

    /// Records the refusal as this thread's last error and returns its code.
    pub fn report(self, what: &str) -> i32 {
        set_code_error(self.code(), self.message(what));
        self.code()
    }
}

/// Why a registration could not be removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoveError {
    /// It was removed already, or never existed.
    Gone,
    /// The call was made from a thread other than the host thread of the registration's generation.
    WrongThread,
}

/// What a callback says about how it ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallbackOutcome {
    /// The callback ran (whatever it returned).
    Handled,
    /// The callback panicked and said so (a native plugin's trampoline catches the unwind and reports it).
    Panicked,
}

/// A function to run once and give up: a posted piece of work, or a shutdown hook.
pub type Work = Box<dyn FnOnce() + Send>;
/// What gives up a registration's resources (a native plugin's `drop_user`): called exactly once.
pub type Release = Box<dyn FnOnce() + Send>;

/// A callback that receives published events.
pub struct Listener<E> {
    /// Whether an event is for this listener. Called with the host's lock held: keep it to a comparison.
    pub matches: Box<dyn Fn(&E) -> bool + Send + Sync>,
    /// The callback. Called without the lock held; it may call back into the host.
    pub call: Arc<dyn Fn(&E) -> CallbackOutcome + Send + Sync>,
}

/// What an event does to whether something is entered, for a listener that hears the crossing events of one thing (the pointer
/// entering and leaving a node).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Crossing {
    /// The event enters it.
    Enter,
    /// The event leaves it.
    Leave,
}

/// Tells whether an event crosses into or out of what a replaying listener listens to, `None` for any other event. Called with the
/// host's lock held, and only for an event the listener matches: keep it to a comparison.
pub type CrossingOf<E> = Box<dyn Fn(&E) -> Option<Crossing> + Send + Sync>;

/// What a replaying listener keeps while its generation is staged: the enter it has not yet seen a leave for.
struct Replay<E> {
    crossing: CrossingOf<E>,
    /// The latest event that entered, cleared by a leave: what the listener is told when its generation activates. It goes with the
    /// registration: removing it, or retiring its generation, drops it.
    entered: Option<Arc<E>>,
}

enum Recipient<E> {
    Listener(Listener<E>),
    /// A hook that runs once, when the generation retires. `None` once it has run.
    Shutdown(Option<Work>),
}

/// One thing a generation registered.
struct OwnedRegistration<E> {
    owner: GenerationId,
    target: Recipient<E>,
    release: Option<Release>,
    /// Removed while its callback was running: it is deleted, and its release runs, when the callback returns.
    dead: bool,
    /// `Some` for a listener made by [`GenerationHost::register_replaying_listener`].
    replay: Option<Replay<E>>,
}

impl<E> OwnedRegistration<E> {
    /// Whether an enter is held for this registration.
    fn has_held(&self) -> bool {
        self.replay.as_ref().is_some_and(|replay| replay.entered.is_some())
    }
}

struct Generation {
    state: GenerationState,
    /// The thread that made the generation; every host-thread call checks the caller against it.
    thread: ThreadId,
    /// Held for the life of the host, which is what `ctx_info` promises a plugin about the strings it lends: a
    /// generation's record is never removed and never changed.
    info: Arc<GenerationInfo>,
}

/// Work posted to a host thread.
struct Post {
    owner: GenerationId,
    work: Work,
    /// Runs instead of `work` when the generation retires first.
    discard: Release,
}

struct HostTables<E> {
    next_generation: u64,
    next_registration: u64,
    generations: BTreeMap<GenerationId, Generation>,
    registrations: BTreeMap<RegistrationId, OwnedRegistration<E>>,
    events: VecDeque<E>,
    posts: VecDeque<Post>,
    /// The registration whose callback is running now.
    in_flight: Option<RegistrationId>,
    /// Each plugin's place in the load order ([`GenerationHost::set_order`]). A plugin that has none comes after every one that
    /// has, in the order its number says.
    ranks: BTreeMap<PluginId, u64>,
    /// Set by [`GenerationHost::nudge`], taken by the dispatch it ends: the host thread has something to look at that no post or event
    /// carries.
    nudged: bool,
}

impl<E> HostTables<E> {
    fn owner_is_active(&self, owner: GenerationId) -> bool {
        self.generations
            .get(&owner)
            .is_some_and(|generation| generation.state == GenerationState::Active)
    }

    fn owner_is_staged(&self, owner: GenerationId) -> bool {
        self.generations
            .get(&owner)
            .is_some_and(|generation| generation.state == GenerationState::Staged)
    }

    /// The registrations of active generations that hold events to replay, in delivery order: the plugins in load order, and each
    /// plugin's registrations in the order they were made.
    fn replays_due(&self) -> Vec<RegistrationId> {
        let mut due: Vec<(u64, PluginId, RegistrationId)> = self
            .registrations
            .iter()
            .filter(|(_, registration)| {
                registration.has_held() && !registration.dead && self.owner_is_active(registration.owner)
            })
            .map(|(key, registration)| {
                let (rank, plugin) = self.rank_of(registration.owner);
                (rank, plugin, *key)
            })
            .collect();
        due.sort_unstable();
        due.into_iter().map(|(_, _, key)| key).collect()
    }

    /// Whether an active generation's registration has held events waiting.
    fn replay_pending(&self) -> bool {
        self.registrations.values().any(|registration| {
            registration.has_held() && !registration.dead && self.owner_is_active(registration.owner)
        })
    }

    /// Where the registrations of the generation `owner` come in delivery: its plugin's place in the load order.
    fn rank_of(&self, owner: GenerationId) -> (u64, PluginId) {
        let plugin = self
            .generations
            .get(&owner)
            .map_or(PluginId::MAX, |generation| generation.info.plugin);
        (self.ranks.get(&plugin).copied().unwrap_or(u64::MAX), plugin)
    }

    /// Whether `owner` is active and was made on the calling thread: a generation whose posts the calling thread's dispatch runs.
    fn active_here(&self, owner: GenerationId) -> bool {
        self.generations.get(&owner).is_some_and(|generation| {
            generation.state == GenerationState::Active && generation.thread == thread::current().id()
        })
    }
}

/// The numbers the host keeps about itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostStats {
    /// Registrations alive, across every generation.
    pub registrations: u64,
    /// Callbacks, posts and hooks run.
    pub callbacks: u64,
    /// Generations retired.
    pub retired_generations: u64,
    /// Calls refused because the calling generation had retired.
    pub stale_calls: u64,
}

/// Every generation, registration and queued event of the plugins of one host.
///
/// `E` is the event the compositor side publishes. A host is meant to live in a `static`: [`GenerationHost::new`] is `const`.
pub struct GenerationHost<E> {
    state: Mutex<HostTables<E>>,
    wake: Condvar,
    callbacks: AtomicU64,
    retired: AtomicU64,
    stale_calls: AtomicU64,
    observer: Option<&'static dyn LifecycleObserver>,
}

/// Told when a generation changes state, so state that belongs to the plugin and not to a registration (the programs it started,
/// the input claims it holds) can follow the generation. Called on the thread that changed the state, with no lock of the host
/// held; a panic in it is contained.
pub trait LifecycleObserver: Send + Sync {
    /// A generation was made, staged.
    fn staged(&self, _id: GenerationId) {}
    /// A staged generation became active. `on_host_thread` is whether the caller is the generation's own thread.
    fn activated(&self, _id: GenerationId, _on_host_thread: bool) {}
    /// A generation that served is ending: its shutdown hooks and then its entry's `shutdown` run next, while everything it
    /// registered is still in place. `successor` is the generation of the same plugin that replaces it in a reload, which passed
    /// every check and which takes over (`activated`) once the old one has ended; `None` when the plugin stops. A generation that
    /// never served (an abandoned stage) does not end: it only retires.
    fn ending(&self, _old: GenerationId, _successor: Option<GenerationId>) {}
    /// A generation retired, after every registration it owned was removed. `was` is its state before: a generation that was
    /// still staged was abandoned or failed its `init`.
    fn retired(&self, _id: GenerationId, _was: GenerationState, _on_host_thread: bool) {}
    /// The generation's `init` is about to run, on the host thread. The loader calls it, and
    /// [`init_ended`](LifecycleObserver::init_ended) when `init` has returned or failed, so a host can time it.
    fn init_begun(&self, _id: GenerationId) {}
    /// The generation's `init` returned (or failed or panicked).
    fn init_ended(&self, _id: GenerationId) {}
    /// Whether a staged generation whose `init` returned may take over a reload: `Err` says why not, and the generation that is
    /// serving keeps serving. Asked by [`Lifecycle::commit`](crate::lifecycle::Lifecycle::commit) first, before anything of either
    /// generation has changed; the first start has no generation to keep and does not ask.
    ///
    /// # Errors
    ///
    /// The reason the generation may not take over.
    fn vet(&self, _id: GenerationId) -> Result<(), String> {
        Ok(())
    }
}

impl<E> Default for GenerationHost<E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<E> GenerationHost<E> {
    /// An empty host.
    pub const fn new() -> Self {
        Self::with_observer_slot(None)
    }

    /// An empty host that tells `observer` when a generation is staged, activated and retired. The observer is part of the
    /// host's identity: it is fixed at construction, so no generation can exist that it did not see.
    pub const fn with_observer(observer: &'static dyn LifecycleObserver) -> Self {
        Self::with_observer_slot(Some(observer))
    }

    /// Tells the observer that `id`'s `init` is about to run. The loader calls it on the host thread.
    pub fn init_begun(&self, id: GenerationId) {
        if let Some(observer) = self.observer {
            contained((), "lifecycle observer", || observer.init_begun(id));
        }
    }

    /// Tells the observer that `id`'s `init` has returned, failed or panicked.
    pub fn init_ended(&self, id: GenerationId) {
        if let Some(observer) = self.observer {
            contained((), "lifecycle observer", || observer.init_ended(id));
        }
    }

    /// Tells the observer that `old` is ending, replaced by `successor` (`None`: the plugin stops). The loader calls it once, just
    /// before the generation's shutdown hooks run.
    pub fn ending(&self, old: GenerationId, successor: Option<GenerationId>) {
        if let Some(observer) = self.observer {
            contained((), "lifecycle observer", || observer.ending(old, successor));
        }
    }

    /// Asks the observer whether the staged generation `id` may take over a reload. A host without an observer, and an observer that
    /// panics, allow it.
    ///
    /// # Errors
    ///
    /// The observer's reason.
    pub fn vet(&self, id: GenerationId) -> Result<(), String> {
        match self.observer {
            Some(observer) => contained(Ok(()), "lifecycle observer", || observer.vet(id)),
            None => Ok(()),
        }
    }

    const fn with_observer_slot(observer: Option<&'static dyn LifecycleObserver>) -> Self {
        Self {
            state: Mutex::new(HostTables {
                next_generation: 1,
                next_registration: 1,
                generations: BTreeMap::new(),
                registrations: BTreeMap::new(),
                events: VecDeque::new(),
                posts: VecDeque::new(),
                in_flight: None,
                ranks: BTreeMap::new(),
                nudged: false,
            }),
            wake: Condvar::new(),
            callbacks: AtomicU64::new(0),
            retired: AtomicU64::new(0),
            stale_calls: AtomicU64::new(0),
            observer,
        }
    }

    /// The state, recovering the lock if a panic poisoned it: the state is consistent between statements.
    fn lock(&self) -> MutexGuard<'_, HostTables<E>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sets the load order: `order[0]` is the plugin whose registrations hear an event first. Within one plugin, registrations
    /// hear it in the order they were made, whichever generation made them, so a plugin's reload keeps its place. A plugin not in
    /// `order` comes after every one that is.
    pub fn set_order(&self, order: &[PluginId]) {
        let mut state = self.lock();
        state.ranks = order
            .iter()
            .enumerate()
            .map(|(rank, plugin)| (*plugin, rank as u64))
            .collect();
    }

    /// The plugin a generation belongs to, `None` for one the host never issued.
    pub fn plugin_of(&self, id: GenerationId) -> Option<PluginId> {
        self.lock()
            .generations
            .get(&id)
            .map(|generation| generation.info.plugin)
    }

    /// The active generations the calling thread made, in load order: one per running plugin of this thread's host.
    pub fn active_on_this_thread(&self) -> Vec<GenerationId> {
        let state = self.lock();
        let mut active: Vec<GenerationId> = state
            .generations
            .keys()
            .copied()
            .filter(|id| state.active_here(*id))
            .collect();
        active.sort_by_key(|id| (state.rank_of(*id), *id));
        active
    }

    /// Runs a release function, if there is one, containing a panic in it.
    fn run_release(release: Option<Release>, what: &str) {
        if let Some(release) = release {
            contained((), what, release);
        }
    }

    // ---- generations ---------------------------------------------------------------------------------------------

    /// Makes a generation for a module that is about to run, staged, owned by the calling thread (which becomes the host
    /// thread). The generation's number is its sequence number.
    pub fn new_generation(&self, info: GenerationInfo) -> GenerationId {
        let id = {
            let mut state = self.lock();
            let id = state.next_generation;
            state.next_generation += 1;
            state.generations.insert(
                id,
                Generation {
                    state: GenerationState::Staged,
                    thread: thread::current().id(),
                    info: Arc::new(info),
                },
            );
            id
        };
        if let Some(observer) = self.observer {
            contained((), "lifecycle observer", || observer.staged(id));
        }
        id
    }

    /// The state of a generation, `None` for one the host never issued.
    pub fn state_of(&self, id: GenerationId) -> Option<GenerationState> {
        self.lock().generations.get(&id).map(|generation| generation.state)
    }

    /// What a generation says about itself, `None` for one the host never issued. The host keeps its own copy of the
    /// record for as long as it lives and never changes it, so a pointer into the strings stays valid after this
    /// handle is dropped.
    pub fn info(&self, id: GenerationId) -> Option<Arc<GenerationInfo>> {
        self.lock()
            .generations
            .get(&id)
            .map(|generation| Arc::clone(&generation.info))
    }

    /// Staged to active: from now its registrations receive events.
    ///
    /// # Errors
    ///
    /// The generation is unknown or is not staged.
    pub fn activate(&self, id: GenerationId) -> Result<(), String> {
        let on_host_thread = {
            let mut state = self.lock();
            match state.generations.get_mut(&id) {
                Some(generation) if generation.state == GenerationState::Staged => {
                    generation.state = GenerationState::Active;
                    generation.thread == thread::current().id()
                }
                Some(generation) => return Err(format!("generation {id} is {:?}, not staged", generation.state)),
                None => return Err("no such context".to_owned()),
            }
        };
        // A replaying listener's held enter is due now: a dispatch that waits for work must see it.
        self.wake.notify_all();
        if let Some(observer) = self.observer {
            contained((), "lifecycle observer", || observer.activated(id, on_host_thread));
        }
        Ok(())
    }

    /// Checks that `id` names a generation the caller may use for a call named `what`. A retired generation counts as a
    /// stale call.
    ///
    /// # Errors
    ///
    /// The generation is unknown, retired, or (when `host_thread`) the caller is not its host thread.
    pub fn check(&self, id: GenerationId, host_thread: bool) -> Result<(), CtxError> {
        let state = self.lock();
        let Some(generation) = state.generations.get(&id) else {
            return Err(CtxError::Unknown(id));
        };
        if generation.state == GenerationState::Retired {
            drop(state);
            self.stale_calls.fetch_add(1, Ordering::Relaxed);
            return Err(CtxError::Retired(id));
        }
        if host_thread && generation.thread != thread::current().id() {
            return Err(CtxError::WrongThread(id));
        }
        Ok(())
    }

    /// How many registrations a generation holds (dead ones, awaiting the end of their callback, are not counted).
    pub fn registrations_of(&self, id: GenerationId) -> usize {
        self.lock()
            .registrations
            .values()
            .filter(|registration| registration.owner == id && !registration.dead)
            .count()
    }

    /// The generation that owns the registration `id`, `None` once it is gone or dead: how a host that serves a plugin in another
    /// process checks that a handle it is asked to remove is that plugin's own.
    pub fn owner_of(&self, id: RegistrationId) -> Option<GenerationId> {
        self.lock()
            .registrations
            .get(&id)
            .filter(|registration| !registration.dead)
            .map(|registration| registration.owner)
    }

    /// How many posts of a generation are waiting.
    pub fn posts_of(&self, id: GenerationId) -> usize {
        self.lock().posts.iter().filter(|post| post.owner == id).count()
    }

    /// Registrations that still exist for `id`, dead or not: what keeps a retired generation's code reachable.
    pub fn held_by(&self, id: GenerationId) -> usize {
        let state = self.lock();
        let registrations = state
            .registrations
            .values()
            .filter(|registration| registration.owner == id)
            .count();
        let posts = state.posts.iter().filter(|post| post.owner == id).count();
        registrations + posts
    }

    /// Runs every shutdown hook the generation registered, in registration order. A hook runs once.
    pub fn run_shutdown_hooks(&self, id: GenerationId) {
        loop {
            let next = {
                let mut state = self.lock();
                let found = state
                    .registrations
                    .iter()
                    .find(|(_, registration)| {
                        registration.owner == id
                            && !registration.dead
                            && matches!(registration.target, Recipient::Shutdown(Some(_)))
                    })
                    .map(|(key, _)| *key);
                found.and_then(|key| state.registrations.remove(&key))
            };
            let Some(registration) = next else { break };
            if let Recipient::Shutdown(Some(work)) = registration.target {
                contained((), "shutdown hook", work);
                self.callbacks.fetch_add(1, Ordering::Relaxed);
            }
            Self::run_release(registration.release, "release of a shutdown hook");
        }
    }

    /// Retires a generation: removes every registration it owns (running each release), drops its queued posts, and
    /// marks it so every later call from it is refused. Returns how many registrations were removed. Retiring twice does
    /// nothing the second time.
    ///
    /// A registration whose callback is running (retire called from inside it) is marked dead and removed when the
    /// callback returns.
    pub fn finish_retire(&self, id: GenerationId) -> usize {
        let (removed, posts, was, on_host_thread) = {
            let mut state = self.lock();
            let Some(generation) = state.generations.get_mut(&id) else {
                return 0;
            };
            if generation.state == GenerationState::Retired {
                return 0;
            }
            let was = generation.state;
            let on_host_thread = generation.thread == thread::current().id();
            generation.state = GenerationState::Retired;
            self.retired.fetch_add(1, Ordering::Relaxed);
            let in_flight = state.in_flight;
            let owned: Vec<RegistrationId> = state
                .registrations
                .iter()
                .filter(|(_, registration)| registration.owner == id)
                .map(|(key, _)| *key)
                .collect();
            let mut removed = Vec::new();
            for key in owned {
                if Some(key) == in_flight {
                    if let Some(registration) = state.registrations.get_mut(&key) {
                        registration.dead = true;
                    }
                } else if let Some(registration) = state.registrations.remove(&key) {
                    removed.push(registration);
                }
            }
            let (mine, rest): (VecDeque<Post>, VecDeque<Post>) = std::mem::take(&mut state.posts)
                .into_iter()
                .partition(|post| post.owner == id);
            state.posts = rest;
            (removed, mine, was, on_host_thread)
        };
        let count = removed.len();
        for registration in removed {
            Self::run_release(registration.release, "release");
        }
        for post in posts {
            Self::run_release(Some(post.discard), "discard of a posted call");
        }
        if let Some(observer) = self.observer {
            contained((), "lifecycle observer", || observer.retired(id, was, on_host_thread));
        }
        count
    }

    // ---- registrations -------------------------------------------------------------------------------------------

    /// Registers `listener` for `owner`, adopting `release`.
    ///
    /// # Errors
    ///
    /// The generation is unknown, retired, or the caller is not its host thread. `release` is not adopted then: it is
    /// returned to the caller unrun inside the error's `Err` pair.
    pub fn register_listener(
        &self,
        owner: GenerationId,
        listener: Listener<E>,
        release: Option<Release>,
    ) -> Result<RegistrationId, (CtxError, Option<Release>)> {
        self.register(owner, Recipient::Listener(listener), release, None)
    }

    /// Registers `listener` for `owner` as [`register_listener`](Self::register_listener) does, for a listener that must not miss
    /// that what it listens to was entered before its generation began to serve (a node under a resting pointer has been sent its
    /// `enter` already, and the compositor sends it once). While `owner` is staged, `crossing` classifies each event the listener
    /// matches and the host keeps only whether the last crossing was an enter; every other event is dropped, a press included.
    /// When `owner` activates, the next dispatch delivers that enter, if the thing is still entered, to this listener alone and
    /// before any event published after it. An enter followed by a leave while staged leaves nothing to deliver. Removing the
    /// listener, or retiring the generation before it activates, drops it unheard. Only the events a dispatch of an active
    /// generation takes off the queue are looked at.
    ///
    /// # Errors
    ///
    /// As [`register_listener`](Self::register_listener).
    pub fn register_replaying_listener(
        &self,
        owner: GenerationId,
        listener: Listener<E>,
        crossing: CrossingOf<E>,
        release: Option<Release>,
    ) -> Result<RegistrationId, (CtxError, Option<Release>)> {
        self.register(owner, Recipient::Listener(listener), release, Some(crossing))
    }

    /// Registers a hook that runs once when `owner` retires, adopting `release`.
    ///
    /// # Errors
    ///
    /// As [`register_listener`](Self::register_listener).
    pub fn register_shutdown(
        &self,
        owner: GenerationId,
        hook: Work,
        release: Option<Release>,
    ) -> Result<RegistrationId, (CtxError, Option<Release>)> {
        self.register(owner, Recipient::Shutdown(Some(hook)), release, None)
    }

    fn register(
        &self,
        owner: GenerationId,
        target: Recipient<E>,
        release: Option<Release>,
        replay: Option<CrossingOf<E>>,
    ) -> Result<RegistrationId, (CtxError, Option<Release>)> {
        if let Err(error) = self.check(owner, true) {
            return Err((error, release));
        }
        let mut state = self.lock();
        let id = state.next_registration;
        state.next_registration += 1;
        state.registrations.insert(
            id,
            OwnedRegistration {
                owner,
                target,
                release,
                dead: false,
                replay: replay.map(|crossing| Replay {
                    crossing,
                    entered: None,
                }),
            },
        );
        Ok(id)
    }

    /// Removes a registration, running its release. Removing the registration whose callback is running defers the release
    /// until the callback returns.
    ///
    /// # Errors
    ///
    /// The registration is gone, or the caller is not the host thread of its generation.
    pub fn remove(&self, id: RegistrationId) -> Result<(), RemoveError> {
        let removed = {
            let mut state = self.lock();
            let Some(registration) = state.registrations.get(&id) else {
                return Err(RemoveError::Gone);
            };
            let owner_thread = state
                .generations
                .get(&registration.owner)
                .map(|generation| generation.thread);
            if owner_thread != Some(thread::current().id()) {
                return Err(RemoveError::WrongThread);
            }
            if state.in_flight == Some(id) {
                if let Some(registration) = state.registrations.get_mut(&id) {
                    registration.dead = true;
                }
                None
            } else {
                state.registrations.remove(&id)
            }
        };
        if let Some(registration) = removed {
            Self::run_release(registration.release, "release");
        }
        Ok(())
    }

    /// Queues `work` for the host thread of `owner`; `discard` runs instead if the generation retires first.
    ///
    /// # Errors
    ///
    /// The generation is unknown or retired. Neither function ran or was adopted then: they are returned inside the pair.
    pub fn post(&self, owner: GenerationId, work: Work, discard: Release) -> Result<(), (CtxError, Work, Release)> {
        if let Err(error) = self.check(owner, false) {
            return Err((error, work, discard));
        }
        self.lock().posts.push_back(Post { owner, work, discard });
        self.wake.notify_all();
        Ok(())
    }

    // ---- the event queue and the dispatch loop -------------------------------------------------------------------

    /// Queues an event for the plugins, waking the dispatch loop. The compositor side calls this from any thread.
    pub fn publish(&self, event: E) {
        {
            let mut state = self.lock();
            if state.events.len() >= MAILBOX_CAP {
                state.events.pop_front();
                log::warn!("the plugin mailbox is full: dropped the oldest event");
            }
            state.events.push_back(event);
        }
        self.wake.notify_all();
    }

    /// Ends the wait of a dispatch, once, with nothing delivered: the host thread's loop has something to look at that is no post and
    /// no event (a stop, a request to reload). Any thread.
    pub fn nudge(&self) {
        self.lock().nudged = true;
        self.wake.notify_all();
    }

    /// How many events are waiting.
    pub fn queued_events(&self) -> usize {
        self.lock().events.len()
    }

    /// Whether a dispatch of `owner` has something to run now: a post of `owner` or of a generation active on the calling thread, or
    /// an event queued for the plugins or an enter held for an activated generation's replaying listener (when `owner` is active).
    pub fn has_work(&self, owner: GenerationId) -> bool {
        let state = self.lock();
        state
            .posts
            .iter()
            .any(|post| post.owner == owner || state.active_here(post.owner))
            || (state.owner_is_active(owner) && (!state.events.is_empty() || state.replay_pending()))
    }

    /// Drops every event still queued or held for a replaying listener and returns how many there were. Events belong to the host
    /// whose connections queued them: when it ends, nothing of it may reach a later generation to dispatch. Posts stay: they belong
    /// to a generation.
    pub fn discard_events(&self) -> usize {
        let mut state = self.lock();
        let mut dropped = state.events.len();
        state.events.clear();
        for replay in state
            .registrations
            .values_mut()
            .filter_map(|registration| registration.replay.as_mut())
        {
            dropped += usize::from(replay.entered.take().is_some());
        }
        dropped
    }

    /// Runs the posts of `owner` and of every other active generation of the calling thread (the plugins of one host share their
    /// thread, so one dispatch serves them all), then delivers the enters that an activated generation's replaying listeners held,
    /// then every queued event, waiting up to `timeout_ms` for the first. Returns the number of callbacks run.
    ///
    /// # Errors
    ///
    /// The generation is unknown, retired, or the caller is not its host thread.
    pub fn dispatch(&self, owner: GenerationId, timeout_ms: u32) -> Result<usize, CtxError> {
        self.check(owner, true)?;
        let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
        let (posts, events, active) = {
            let mut state = self.lock();
            let runs = |state: &HostTables<E>, post: &Post| post.owner == owner || state.active_here(post.owner);
            loop {
                let active = state.owner_is_active(owner);
                let has_posts = state.posts.iter().any(|post| runs(&state, post));
                if has_posts || (active && (!state.events.is_empty() || state.replay_pending())) || state.nudged {
                    break;
                }
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Ok(0);
                }
                state = self
                    .wake
                    .wait_timeout(state, left)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            state.nudged = false;
            let active = state.owner_is_active(owner);
            let (mine, rest): (VecDeque<Post>, VecDeque<Post>) = std::mem::take(&mut state.posts)
                .into_iter()
                .partition(|post| runs(&state, post));
            state.posts = rest;
            let events: Vec<E> = if active {
                state.events.drain(..).collect()
            } else {
                Vec::new()
            };
            (mine, events, active)
        };
        let mut called = 0;
        for post in posts {
            // The post was taken off the queue just above, so this is the only run it gets; it consumes whatever it owns.
            contained((), "post", post.work);
            self.callbacks.fetch_add(1, Ordering::Relaxed);
            called += 1;
        }
        let served = !events.is_empty();
        if active {
            called += self.replay();
        }
        for event in events {
            called += self.deliver(event);
        }
        if served {
            // A callback of the batch may have activated a generation after an event it holds had passed.
            called += self.replay();
        }
        Ok(called)
    }

    /// Delivers the enters that the replaying listeners of activated generations held: the plugins in load order, and each
    /// plugin's registrations in the order they were made.
    fn replay(&self) -> usize {
        let due = self.lock().replays_due();
        due.into_iter().map(|id| self.replay_entered(id)).sum()
    }

    /// Delivers to the registration `id` the enter it held, if it still exists and its generation is active.
    fn replay_entered(&self, id: RegistrationId) -> usize {
        let entered = {
            let mut state = self.lock();
            let owner = state
                .registrations
                .get(&id)
                .filter(|registration| !registration.dead)
                .map(|registration| registration.owner);
            if !owner.is_some_and(|owner| state.owner_is_active(owner)) {
                return 0;
            }
            state
                .registrations
                .get_mut(&id)
                .and_then(|registration| registration.replay.as_mut()?.entered.take())
        };
        entered.map_or(0, |event| self.call(id, &event))
    }

    /// Delivers one event to every matching registration of every active generation: the plugins in load order, and each plugin's
    /// registrations in the order they were made. A replaying listener of a staged generation that matches it only has its
    /// crossing state updated, and one that has activated since hears the enter it held first, so it never hears an event before
    /// an older one.
    fn deliver(&self, event: E) -> usize {
        let owned;
        let shared;
        let (event, matching): (&E, Vec<RegistrationId>) = {
            let mut state = self.lock();
            let crossings: Vec<(RegistrationId, Crossing)> = state
                .registrations
                .iter()
                .filter_map(|(key, registration)| {
                    let replay = registration.replay.as_ref()?;
                    if registration.dead || !state.owner_is_staged(registration.owner) {
                        return None;
                    }
                    match &registration.target {
                        Recipient::Listener(listener) if (listener.matches)(&event) => {
                            (replay.crossing)(&event).map(|crossing| (*key, crossing))
                        }
                        _ => None,
                    }
                })
                .collect();
            let event: &E = if crossings.is_empty() {
                owned = event;
                &owned
            } else {
                shared = Arc::new(event);
                for (id, crossing) in crossings {
                    if let Some(replay) = state
                        .registrations
                        .get_mut(&id)
                        .and_then(|registration| registration.replay.as_mut())
                    {
                        replay.entered = match crossing {
                            Crossing::Enter => Some(Arc::clone(&shared)),
                            Crossing::Leave => None,
                        };
                    }
                }
                &shared
            };
            let mut matching: Vec<(u64, PluginId, RegistrationId)> = state
                .registrations
                .iter()
                .filter(|(_, registration)| {
                    !registration.dead
                        && state.owner_is_active(registration.owner)
                        && matches!(&registration.target, Recipient::Listener(listener) if (listener.matches)(event))
                })
                .map(|(key, registration)| {
                    let (rank, plugin) = state.rank_of(registration.owner);
                    (rank, plugin, *key)
                })
                .collect();
            matching.sort_unstable();
            (event, matching.into_iter().map(|(_, _, key)| key).collect())
        };
        let mut called = 0;
        for id in matching {
            called += self.replay_entered(id);
            called += self.call(id, event);
        }
        called
    }

    /// Runs the callback of the registration `id` for `event`, if the registration still exists, is not dead and its generation is
    /// active, containing a panic. Returns how many callbacks ran (0 or 1).
    fn call(&self, id: RegistrationId, event: &E) -> usize {
        let call = {
            let mut state = self.lock();
            let call = match state.registrations.get(&id) {
                Some(registration) if !registration.dead && state.owner_is_active(registration.owner) => {
                    match &registration.target {
                        Recipient::Listener(listener) => Arc::clone(&listener.call),
                        Recipient::Shutdown(_) => return 0,
                    }
                }
                _ => return 0,
            };
            state.in_flight = Some(id);
            call
        };
        let delivery = contained(CallbackOutcome::Panicked, "callback", || call(event));
        self.callbacks.fetch_add(1, Ordering::Relaxed);
        if delivery == CallbackOutcome::Panicked {
            PANICS.fetch_add(1, Ordering::Relaxed);
            log::error!("callback of registration {id} panicked; contained, the next event is still delivered");
        }
        let finished = {
            let mut state = self.lock();
            state.in_flight = None;
            match state.registrations.get(&id) {
                Some(registration) if registration.dead => state.registrations.remove(&id),
                _ => None,
            }
        };
        if let Some(registration) = finished {
            Self::run_release(registration.release, "release");
        }
        1
    }

    // ---- numbers -------------------------------------------------------------------------------------------------

    /// The host's counters.
    pub fn stats(&self) -> HostStats {
        HostStats {
            registrations: self.lock().registrations.values().filter(|r| !r.dead).count() as u64,
            callbacks: self.callbacks.load(Ordering::Relaxed),
            retired_generations: self.retired.load(Ordering::Relaxed),
            stale_calls: self.stale_calls.load(Ordering::Relaxed),
        }
    }

    /// Every registration that exists, dead or not.
    pub fn live_registrations(&self) -> usize {
        self.lock().registrations.len()
    }
}
