//! The plugin host: the thread that runs every native plugin of the session, in the compositor's process.
//!
//! The compositor starts one thread (`gnoblin_compositor::inproc_plugin`) and runs [`run`] on it. That thread is the only place plugin
//! code runs, and the compositor's own thread never waits for it. In order:
//!
//! 1. the thread gives the core the tree link the compositor made for it ([`host::set_tree_link_provider`]), so the first read of the
//!    tree opens it, and a fresh one each time the plugins attach again after the tree was dropped ([`HostLink`]);
//! 2. std is opened on a context of the host's own ([`crate::std_host::install`]): its one object model (windows, outputs, workspaces)
//!    is shared by every plugin and outlives each of them;
//! 3. the plugin set is read from the session's configuration (`gnoblin --config FILE`, else `config.kdl`: bundled plugins first,
//!    then the blocks in the order they were written), each enabled plugin's file is looked up ([`gnoblin_plugin_lookup::find`]) and
//!    the plugins load one at a time, each into a generation chain of its own;
//! 4. the guardian is told the host is ready;
//! 5. the thread turns the one dispatch loop that serves every plugin. Between turns it serves each plugin's reload requests (its own,
//!    and its file watcher's: every enabled plugin's file is watched, a bundled one's too, and a changed file reloads the plugin),
//!    retires each plugin the callback budget degraded and starts it again after its back-off
//!    ([`crate::budget`]), and applies an edit of the configuration live: a plugin switched off retires, one switched on loads, a
//!    changed `path` reloads, a failed plugin whose block changed loads again, and a degraded plugin loads again whatever changed. The
//!    compositor's own watch says when ([`PluginControl::config_read`]): it follows every file the configuration reads (the main file,
//!    each include, and each file an include's glob matches, new ones too), and `config reload`.
//!
//! A plugin that fails to load, or that the budget degraded, is `failed` or `degraded` with its error, and the others run: one whose
//! start broke the tree link leaves the next plugin a fresh link to attach over. Every transition is one log line whose `plugin`
//! field names the plugin, and `gnoblinctl plugin list` reads the same rows ([`PluginControl`]), with each plugin's callback budget
//! as it is when the list is read.
//!
//! # A call that holds the thread
//!
//! Native code cannot be interrupted, so a callback that runs long holds this thread and every plugin waits for it. What it costs is
//! the callback budget's to say ([`crate::budget`]): a strike against its own plugin at 2 s, and three strikes degrade that plugin.
//! The compositor meanwhile only queues what it has for the host, and waits [`HOST_STALL_LIMIT`] for it to be taken, far past the
//! budget, so a slow callback never costs the other plugins. A host held for that long, by one call or a run of them, is let go:
//! the compositor releases the tree and reaps every node the plugins made. When the thread comes back, what each plugin and std's
//! shared model knew of the tree is gone with it, so the host stops every plugin, closes std's context, and starts std and every
//! plugin again over a fresh link (the plugins load new copies of their files, as a reload does). A call that never returns keeps the
//! thread for good, and the session runs without plugins: nothing can run them, and a second host thread would share this
//! one's tables (exports, events, the budget, the generations) with a call still inside them.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gnoblin_client::wire::PluginRow;
use gnoblin_compositor::inproc_plugin::{
    ExportAnswer, InProcContext, InProcPluginSpec, MailboxLimits, PluginControl, PluginError, PluginFigures,
    PluginReports,
};
use gnoblin_core_abi::GnoblinCtx;
use gnoblin_kdl::{PluginEntry, PluginSet};
use gnoblin_plugin_host::dirwatch::{Listener, Notice, Scope, Subscription, WatchHandle};
use gnoblin_plugin_host::reload::{ModuleWatch, ReloadController, ReloadTrigger};
use gnoblin_plugin_host::supervisor::SystemClock;
use gnoblin_plugin_host::watch::{RequestWatch, WatchError};
use gnoblin_plugin_lookup::PluginKind;
use gnoblin_tree_client::tree_mirror::{LinkError, TreeLink};

use crate::bridge::{Event as ProgramEvent, ProgramPlugin};
use crate::budget::{RestartVerdict, Restarts};
use crate::host::{self, AttachMode, PluginId, PluginRef, TreeLinkProvider};
use crate::{guard, log};

/// How long the loop sleeps when the kernel gave it no wake set (the process is out of descriptors): it looks again this often. With
/// the set the loop has no turn: it sleeps until a timer, a post, a message on the link, a poke ([`crate::wake::poke`]: a stop, a
/// request to reload, a read of the configuration, a call of an export) or the next deadline ([`HostThread::next_wake`]).
const NO_WAKE_SET_TURN: Duration = Duration::from_millis(100);

/// The longest sleep when nothing at all is due. Every wake that can matter is a signal; this only keeps the timeout finite.
const IDLE_CAP: Duration = Duration::from_secs(24 * 60 * 60);

/// The configuration revision the host reports: the plugins have no document of their own.
const NO_DOCUMENT: u64 = 0;

/// The quiet after the last event of a rebuild or a save before the watcher asks for a reload.
const DEBOUNCE: Duration = gnoblin_plugin_host::watch::ConfigWatcher::DEFAULT_DEBOUNCE;

/// The directories a program plugin that is a directory is not watched in: what a build, a package manager, Python and Git write.
const NOT_WATCHED: &[&str] = &["__pycache__", ".venv", "node_modules", ".git", "target"];

/// How long the compositor lets what it sent the plugin host wait untaken before it lets go of the host. A socket client is let go
/// after 5 s: it stopped reading. The host reads at every turn, and only a call it cannot interrupt keeps it from that, which the
/// callback budget times and charges to the call's own plugin (2 s, three strikes degrade it), so this limit is far past the budget
/// and only a host that is really stuck reaches it.
const HOST_STALL_LIMIT: Duration = Duration::from_secs(30);

/// The spec the compositor runs on the plugin host thread.
pub(crate) fn spec() -> InProcPluginSpec {
    let rows = Rows::default();
    let config_read = Arc::new(AtomicBool::new(false));
    let control = Arc::new(HostControl {
        rows: rows.clone(),
        config_read: Arc::clone(&config_read),
    });
    InProcPluginSpec::new("plugins", move |link, context| run(&rows, &config_read, link, context))
        .with_control(control)
        .with_limits(MailboxLimits {
            stall: HOST_STALL_LIMIT,
            ..MailboxLimits::default()
        })
}

/// What `gnoblinctl plugin list` reads: one row per plugin, in load order, written by the host thread after each change, each with
/// its plugin's number so a read adds the callback budget as it is then.
#[derive(Clone, Default)]
struct Rows(Arc<Mutex<Vec<(PluginId, PluginRow)>>>);

impl Rows {
    fn set(&self, rows: Vec<(PluginId, PluginRow)>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = rows;
    }
}

/// What `plugin.list` and `plugin.call` on the session's socket, a `call` shortcut, and the compositor's reads of the configuration
/// reach.
struct HostControl {
    rows: Rows,
    /// Set when the compositor read the configuration again; the host thread takes it between turns.
    config_read: Arc<AtomicBool>,
}

/// Adds `fact` as a line of a row's status.
fn add_fact(status: &mut String, fact: &str) {
    if !status.is_empty() && !status.ends_with('\n') {
        status.push('\n');
    }
    status.push_str(fact);
    status.push('\n');
}

impl PluginControl for HostControl {
    fn list(&self) -> Vec<PluginRow> {
        let rows = self.rows.0.lock().unwrap_or_else(PoisonError::into_inner).clone();
        rows.into_iter()
            .map(|(id, mut row)| {
                let budget = crate::budget::status(id);
                if budget.overruns > 0 {
                    add_fact(&mut row.status, &budget.to_string());
                }
                if let Some(exports) = crate::plugin_exports::describe(id) {
                    add_fact(&mut row.status, &exports);
                }
                row
            })
            .collect()
    }

    fn call(&self, name: String, args: Vec<String>, answer: ExportAnswer) {
        crate::plugin_exports::queue(name, args, answer);
    }

    fn config_read(&self) {
        self.config_read.store(true, Ordering::Release);
        crate::wake::poke();
    }

    fn watch_figures(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        crate::figures::watch(wake);
    }

    fn node_owner(&self, node: u64) -> Option<String> {
        crate::figures::node_owner(node)
    }

    fn figures(&self) -> PluginFigures {
        let names: Vec<(PluginId, String)> = self
            .rows
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(id, row)| (*id, row.name.clone()))
            .collect();
        crate::figures::read(&names)
    }
}

/// What `tree_attach` opens: the link the compositor made for the host, and after it a fresh one over the same connection
/// ([`InProcContext::relink`]) each time the plugins attach again because the tree was dropped: the link failed, the compositor
/// refused the attach, the snapshot did not come, or the compositor let go of the host. Every plugin of the host shares the one tree,
/// so a plugin whose start broke the link would otherwise leave each plugin after it with none. Once the compositor is stopping it
/// gives no fresh one.
struct HostLink {
    first: RefCell<Option<Box<dyn TreeLink>>>,
    context: Rc<InProcContext>,
}

impl TreeLinkProvider for HostLink {
    fn open(&self, _mode: AttachMode) -> Result<Box<dyn TreeLink>, LinkError> {
        if let Some(link) = self.first.borrow_mut().take() {
            return Ok(link);
        }
        log::info!("the plugin host attaches to the tree again, over a fresh link");
        self.context
            .relink()
            .ok_or_else(|| LinkError("no fresh tree link: the compositor is stopping".to_owned()))
    }
}

/// What watches the files of a plugin and turns a change into a request on its `controller`, until it is dropped. It is no thread:
/// it is an entry on the process's one file watcher thread (`gnoblin-watch`, [`gnoblin_plugin_host::dirwatch`]), which makes the
/// request. Dropping it ends the watch, and no request is made once the drop returns.
///
/// A file whose directory does not exist yet (a first session has no `~/.config/gnoblin`) is not an error: the watch follows the
/// nearest directory on the way that exists, follows the path down as each directory appears ([`Arrival`]), and watches the files
/// from then on. A file that is already there when its directory appears is a change.
struct Watching {
    _held: Box<dyn Send>,
}

impl Watching {
    fn start(what: &str, files: &[PathBuf], controller: ReloadController) -> Option<Watching> {
        let held: Box<dyn Send> = match missing_dir(files) {
            None => match ModuleWatch::new(files, DEBOUNCE, controller) {
                Ok(watch) => Box::new(watch),
                Err(error) => {
                    log::error!("cannot watch {what}: {error}");
                    return None;
                }
            },
            Some(dir) => {
                log::info!("{what} is watched from when {} exists", dir.display());
                let (name, files) = (what.to_owned(), files.to_vec());
                match Subscription::new(|handle| Arrival::new(name, files, controller, handle)) {
                    Ok(subscription) => {
                        // The first look at the path is the watcher thread's, once the subscription is there.
                        subscription.rescan();
                        Box::new(subscription)
                    }
                    Err(error) => {
                        log::error!("cannot start the watcher for {what}: {error}");
                        return None;
                    }
                }
            }
        };
        Some(Watching { _held: held })
    }

    /// Watches the directory `dir` and every directory under it but [`NOT_WATCHED`]: a program plugin that is a directory reloads
    /// when any of its files changes.
    fn start_tree(what: &str, dir: &Path, controller: ReloadController) -> Option<Watching> {
        let root = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_owned());
        let inside = root.clone();
        let relevant = move |path: &Path| {
            path.strip_prefix(&inside).is_ok_and(|below| {
                !below
                    .components()
                    .any(|part| NOT_WATCHED.iter().any(|skip| part.as_os_str() == *skip))
            })
        };
        let watch = RequestWatch::new(&root, DEBOUNCE, relevant, move |request, dirs| {
            // A directory made since is watched from now on.
            let _ = dirs.watch_tree(NOT_WATCHED);
            controller.request(ReloadTrigger::Files(request.paths));
        })
        .map_err(|error| log::error!("cannot watch {what}: {error}"))
        .ok()?;
        if let Err(error) = watch.directories().watch_tree(NOT_WATCHED) {
            log::warn!("part of {what} is not watched: {error}");
        }
        Some(Watching { _held: Box::new(watch) })
    }
}

/// The first directory of `files` that does not exist.
fn missing_dir(files: &[PathBuf]) -> Option<PathBuf> {
    files
        .iter()
        .filter_map(|file| file.parent())
        .find(|dir| !dir.as_os_str().is_empty() && !dir.is_dir())
        .map(Path::to_path_buf)
}

/// The nearest directory on the way to `dir` that exists, `dir` itself included.
fn nearest(dir: &Path) -> Option<&Path> {
    dir.ancestors().find(|up| up.is_dir())
}

/// Waits for the directories of some files to exist, watching the nearest directory on the way that does, and then watches the
/// files. It runs on the watcher thread, as the listener of its own subscription.
struct Arrival {
    what: String,
    files: Vec<PathBuf>,
    controller: ReloadController,
    handle: WatchHandle,
    /// The directory watched now: the nearest on the way, canonical.
    watching: Option<PathBuf>,
    /// The first missing directory as the watch names it: the canonical nearest directory and what lies below it.
    target: PathBuf,
    /// The watch of the files, once every directory of them exists.
    arrived: Option<ModuleWatch>,
}

impl Arrival {
    fn new(what: String, files: Vec<PathBuf>, controller: ReloadController, handle: WatchHandle) -> Self {
        Self {
            what,
            files,
            controller,
            handle,
            watching: None,
            target: PathBuf::new(),
            arrived: None,
        }
    }

    /// Follows the path down: watches the nearest directory on the way that exists, and again when a directory has been made, until
    /// every directory of the files exists.
    fn advance(&mut self) {
        loop {
            let Some(dir) = missing_dir(&self.files) else {
                self.arrive();
                return;
            };
            let Some(ancestor) = nearest(&dir).map(Path::to_path_buf) else {
                log::error!(
                    "cannot watch {}: no directory on the way to {} exists",
                    self.what,
                    dir.display()
                );
                self.stop();
                return;
            };
            let resolved = std::fs::canonicalize(&ancestor).unwrap_or_else(|_| ancestor.clone());
            let below = dir.strip_prefix(&ancestor).map(Path::to_path_buf).unwrap_or_default();
            self.target = resolved.join(below);
            if self.watching.as_ref() != Some(&resolved) {
                if let Err(error) = self.handle.watch(&resolved, Scope::Entries) {
                    let error = WatchError::Watch {
                        path: resolved,
                        source: error,
                    };
                    log::error!("cannot watch {}: {error}", self.what);
                    self.stop();
                    return;
                }
                if let Some(above) = self.watching.replace(resolved) {
                    self.handle.unwatch(&above);
                }
            }
            // Looked at after the watch is armed, so a directory made in between is not missed. A `dir` made before the watch was
            // armed is not reported by it, so once `dir` exists the path is followed again.
            if !dir.is_dir() && nearest(&dir) == Some(ancestor.as_path()) {
                return;
            }
        }
    }

    /// Every directory exists: the files are watched from now on, and any that is there already is a change.
    fn arrive(&mut self) {
        match ModuleWatch::new(&self.files, DEBOUNCE, self.controller.clone()) {
            Ok(watch) => {
                self.arrived = Some(watch);
                self.stop();
                let there: Vec<PathBuf> = self.files.iter().filter(|file| file.exists()).cloned().collect();
                if !there.is_empty() {
                    self.controller.request(ReloadTrigger::Files(there));
                }
            }
            Err(error) => {
                log::error!("cannot watch {}: {error}", self.what);
                self.stop();
            }
        }
    }

    /// Stops following the path.
    fn stop(&mut self) {
        if let Some(above) = self.watching.take() {
            self.handle.unwatch(&above);
        }
    }
}

impl Listener for Arrival {
    fn notice(&mut self, notice: Notice, _now: Instant) {
        if self.arrived.is_some() {
            return;
        }
        let on_the_way = match &notice {
            Notice::Changed(path) => self.target.starts_with(path),
            Notice::Rescan => true,
        };
        if on_the_way {
            self.advance();
        }
    }
}

/// Where a plugin is in its life, as `gnoblinctl plugin list` shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PluginState {
    Disabled,
    Missing,
    /// A program plugin's process started and has not said it is ready yet.
    Starting,
    Running,
    /// The callback budget struck it out: its generation retired, and it loads again after its back-off or at the next save of
    /// `config.kdl`, whichever comes first.
    Degraded,
    /// A program plugin's process ended without being asked to, or did not get ready: its generation retired, and it starts again after
    /// its back-off, or when its file or its block in `config.kdl` changes, whichever comes first.
    Crashed,
    Failed,
    /// It asked to exit with code 0. It loads again when its block changes.
    Stopped,
}

impl PluginState {
    fn as_str(self) -> &'static str {
        match self {
            PluginState::Disabled => "disabled",
            PluginState::Missing => "missing",
            PluginState::Starting => "starting",
            PluginState::Running => "running",
            PluginState::Degraded => "degraded",
            PluginState::Crashed => "crashed",
            PluginState::Failed => "failed",
            PluginState::Stopped => "stopped",
        }
    }

    /// Whether the plugin waits for its back-off to load again.
    fn backing_off(self) -> bool {
        matches!(self, PluginState::Degraded | PluginState::Crashed)
    }
}

/// One plugin of the set and what the host has of it.
struct PluginSlot {
    id: PluginId,
    entry: PluginEntry,
    state: PluginState,
    /// Where its file came from (`bundled`, `user`, `installed`, `path`), once it was found.
    source: Option<&'static str>,
    /// Its file, once it was found.
    path: Option<PathBuf>,
    /// What its file is, once it was found.
    kind: Option<PluginKind>,
    /// A native plugin: the library the host loads.
    plugin: Option<host::NativePlugin>,
    /// A program plugin: the process the host starts.
    program: Option<ProgramPlugin>,
    error: Option<String>,
    watching: Option<Watching>,
}

impl PluginSlot {
    /// The context and the generation number that serve, of either kind.
    fn current(&self) -> Option<(GnoblinCtx, u64)> {
        if let Some(program) = &self.program {
            return program.current();
        }
        self.plugin
            .as_ref()
            .and_then(|plugin| plugin.current())
            .map(|module| (module.ctx(), module.generation()))
    }

    fn row(&self) -> (PluginId, PluginRow) {
        (
            self.id,
            PluginRow {
                name: self.entry.name.clone(),
                state: self.state.as_str().to_owned(),
                source: self.source.unwrap_or("").to_owned(),
                path: self
                    .path
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_default(),
                generation: self.current().map_or(0, |(_, generation)| generation),
                error: self.error.clone().unwrap_or_default(),
                status: self
                    .plugin
                    .as_ref()
                    .map(|plugin| plugin.controller().status().to_string())
                    .unwrap_or_default(),
                kind: self.kind.map(|kind| kind.as_str().to_owned()).unwrap_or_default(),
            },
        )
    }

    /// Retires the running generation, if there is one, and stops watching.
    fn stop(&mut self) {
        self.watching = None;
        if self.plugin.is_none() && self.program.is_none() {
            return;
        }
        let native = self.plugin.take().map_or(0, |mut plugin| plugin.stop());
        let removed = native + self.program.take().map_or(0, |mut program| program.stop());
        let name = self.entry.name.as_str();
        log::info!(
            plugin = name,
            "the plugin {name} stopped ({removed} registrations removed)"
        );
    }
}

/// Every plugin of the session, in load order.
struct HostThread {
    slots: Vec<PluginSlot>,
    ids: HashMap<String, PluginId>,
    next_id: PluginId,
    environment: gnoblin_config::Environment,
    /// When each degraded plugin loads again.
    restarts: Restarts<SystemClock>,
}

impl HostThread {
    fn new() -> HostThread {
        let mut environment = gnoblin_config::Environment::from_env();
        environment.core_libdir =
            gnoblin_plugin_host::native::library_containing(run as fn(_, _, _, _) -> _ as *const ()).and_then(|core| {
                core.parent()
                    .map(|dir| dir.canonicalize().unwrap_or_else(|_| dir.to_owned()))
            });
        HostThread {
            slots: Vec::new(),
            ids: HashMap::new(),
            next_id: 1,
            environment,
            restarts: Restarts::new(SystemClock),
        }
    }

    /// The plugin set of the session's configuration (the bundled plugins alone when there is none).
    fn read_set(&self) -> PluginSet {
        match gnoblin_config::locate(&self.environment) {
            Ok(located) if located.exists() => {
                let options = gnoblin_kdl::Options {
                    home: self.environment.home.clone(),
                    ..gnoblin_kdl::Options::default()
                };
                gnoblin_config::kdl::read(located.path(), &options).plugin_set()
            }
            _ => PluginSet::new(&[], gnoblin_kdl::BUNDLED),
        }
    }

    fn id_of(&mut self, name: &str) -> PluginId {
        if let Some(id) = self.ids.get(name) {
            return *id;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.ids.insert(name.to_owned(), id);
        id
    }

    /// Makes the running plugins what `set` says, in its order. Every reload or save of `config.kdl` comes here, so a degraded native
    /// plugin loads again now, whatever changed in its block, and its back-off starts over. A crashed program plugin loads again early
    /// only when its block changed: a reload that leaves the block as it was (a save that changed something else, or no edit at all)
    /// leaves it to its back-off, so a program that crashes at start is not restarted by every save.
    fn apply(&mut self, set: &PluginSet) {
        let waiting: Vec<PluginId> = self
            .slots
            .iter()
            .filter(|slot| {
                slot.program.is_some() && slot.state.backing_off() && set.get(&slot.entry.name) == Some(&slot.entry)
            })
            .map(|slot| slot.id)
            .collect();
        self.restarts.config_reloaded(&waiting);
        let mut old: Vec<PluginSlot> = std::mem::take(&mut self.slots);
        // A plugin no longer in the set (its block was removed) stops first, last loaded first.
        old.retain_mut(|slot| {
            let kept = set.get(&slot.entry.name).is_some();
            if !kept {
                slot.stop();
            }
            kept
        });
        // The order is known before any plugin starts, so an export a plugin claims while it starts is ranked against the others
        // (and logged as held or dormant) by where its block stands, not by which plugin happened to start first.
        let order: Vec<PluginId> = set.plugins().iter().map(|entry| self.id_of(&entry.name)).collect();
        host::set_plugin_order(&order);
        for (entry, &id) in set.plugins().iter().zip(&order) {
            // The block a generation of the plugin reads from now on, the one that starts below included.
            crate::plugin_config::set_block(id, &entry.block);
            let slot = match old.iter().position(|slot| slot.entry.name == entry.name) {
                Some(at) => {
                    let mut slot = old.remove(at);
                    let edited = slot.entry != *entry;
                    let keys_changed = slot.entry.settings != entry.settings;
                    slot.entry = entry.clone();
                    self.update(&mut slot, edited, keys_changed);
                    if slot.state.backing_off() && !waiting.contains(&slot.id) {
                        let name = slot.entry.name.clone();
                        log::info!(
                            plugin = name.as_str(),
                            "the plugin {name} loads again before its back-off ends: config.kdl was saved"
                        );
                        start(&mut slot);
                    }
                    slot
                }
                None => {
                    let mut slot = PluginSlot {
                        id,
                        entry: entry.clone(),
                        state: PluginState::Disabled,
                        source: None,
                        path: None,
                        kind: None,
                        plugin: None,
                        program: None,
                        error: None,
                        watching: None,
                    };
                    self.update(&mut slot, true, false);
                    slot
                }
            };
            self.slots.push(slot);
        }
    }

    /// Brings one plugin in line with its entry. `edited`: its entry changed (or it is new). `keys_changed`: the plugin's own keys
    /// changed, which a running plugin hears through its `on_config` callbacks, or by a reload when it has none.
    fn update(&self, slot: &mut PluginSlot, edited: bool, keys_changed: bool) {
        let name = slot.entry.name.clone();
        if !slot.entry.enabled {
            if slot.state != PluginState::Disabled {
                slot.stop();
                log::info!(plugin = name.as_str(), "the plugin {name} is disabled");
            }
            slot.state = PluginState::Disabled;
            slot.error = None;
            return;
        }
        let found = match gnoblin_plugin_lookup::find(&self.environment, &name, slot.entry.path.as_deref()) {
            Ok(found) => found,
            Err(error) => {
                slot.stop();
                slot.state = PluginState::Missing;
                slot.error = Some(error.to_string());
                log::warn!(plugin = name.as_str(), "the plugin {name} is missing: {error}");
                return;
            }
        };
        for replaced in &found.replaces {
            log::info!(
                plugin = name.as_str(),
                "{} replaces {}",
                found.path.display(),
                replaced.display()
            );
        }
        let moved = slot.path.as_deref() != Some(found.path.as_path());
        slot.source = Some(found.source.as_str());
        slot.path = Some(found.path.clone());
        // A plugin whose file changed between a library and a program starts again as the other kind.
        if slot
            .kind
            .is_some_and(|kind| kind.is_program() != found.kind.is_program())
        {
            slot.stop();
        }
        slot.kind = Some(found.kind);
        if found.kind.is_program() {
            update_program(slot, &self.environment, &found.path, edited, keys_changed, moved);
        } else {
            match slot.plugin.as_mut() {
                Some(plugin) if plugin.current().is_some() => {
                    if moved {
                        plugin.set_path(&found.path);
                        plugin.controller().request(host::ReloadTrigger::Config);
                    } else if keys_changed && !told(slot.id, &name) {
                        plugin.controller().request(host::ReloadTrigger::Config);
                    }
                }
                Some(plugin) if edited || moved => {
                    // A failed plugin whose block changed loads again.
                    plugin.set_path(&found.path);
                    start(slot);
                }
                Some(_) => {}
                None => {
                    slot.plugin = Some(host::native_plugin(PluginRef::new(slot.id, name.clone()), &found.path));
                    start(slot);
                }
            }
        }
        // Every enabled plugin's file is watched, a bundled one's too: a rebuild, or a package update that replaces it, reloads it. A
        // program plugin that is a directory is watched with every directory under it.
        if slot.watching.is_none() || moved {
            log::info!(plugin = name.as_str(), "watching {} for a change", found.path.display());
            let controller = host::plugin_controller(slot.id);
            let what = found.path.display().to_string();
            slot.watching = if found.path.is_dir() {
                Watching::start_tree(&what, &found.path, controller)
            } else {
                Watching::start(&what, std::slice::from_ref(&found.path), controller)
            };
        }
    }

    fn rows(&self) -> Vec<(PluginId, PluginRow)> {
        self.slots.iter().map(PluginSlot::row).collect()
    }

    /// Commits what each running generation wrote to its settings.
    fn commit_settings(&self) {
        for slot in &self.slots {
            if let Some((ctx, _)) = slot.current() {
                host::commit_document_changes(ctx);
            }
        }
    }

    /// Serves the reload request each plugin has waiting. True when something changed.
    fn serve_requests(&mut self) -> bool {
        let mut changed = false;
        for slot in &mut self.slots {
            if slot.program.is_some() {
                changed |= serve_program_request(slot, &mut self.restarts);
                continue;
            }
            let Some(plugin) = slot.plugin.as_mut() else {
                continue;
            };
            let name = slot.entry.name.clone();
            if plugin.current().is_none() {
                // A failed or degraded plugin loads again when its watched file changes. A request its retired generation made
                // before it retired is dropped: a degraded plugin waits for its back-off.
                if plugin
                    .controller()
                    .take_request()
                    .is_some_and(|trigger| !matches!(trigger, ReloadTrigger::Plugin))
                {
                    self.restarts.cancel(slot.id);
                    start(slot);
                    changed = true;
                }
                continue;
            }
            match plugin.serve_requests() {
                Some(Ok(reloaded)) => {
                    log::info!(
                        plugin = name.as_str(),
                        "the plugin {name} reloaded: generation {}",
                        reloaded.generation
                    );
                    slot.error = None;
                    changed = true;
                }
                Some(Err(failure)) => {
                    log::warn!(
                        plugin = name.as_str(),
                        "the plugin {name} did not reload and keeps running: {failure}"
                    );
                    slot.error = Some(failure.to_string());
                    changed = true;
                }
                None => {}
            }
        }
        changed
    }

    /// The plugin `id` asked to exit with `code`: it stops, `stopped` for 0 and `failed` with the code otherwise, and the others run
    /// on. True when it was running.
    fn exited(&mut self, id: PluginId, code: i32) -> bool {
        let Some(slot) = self.slots.iter_mut().find(|slot| slot.id == id) else {
            return false;
        };
        if slot.state != PluginState::Running {
            return false;
        }
        slot.stop();
        let name = slot.entry.name.as_str();
        if code == 0 {
            slot.state = PluginState::Stopped;
            slot.error = None;
            log::info!(
                plugin = name,
                "the plugin {name} asked to exit and stopped; the others run"
            );
        } else {
            slot.state = PluginState::Failed;
            slot.error = Some(format!("the plugin asked to exit with code {code}"));
            log::error!(
                plugin = name,
                "the plugin {name} asked to exit with code {code} and stopped; the others run"
            );
        }
        true
    }

    /// The callback budget degraded the plugin `id`: its generation retires (its registrations go, its kept state stays) and it
    /// loads again after its back-off, or it gives up and is `failed`. Nothing of the other plugins changes. True when it was
    /// running.
    fn degrade(&mut self, id: PluginId) -> bool {
        let Some(slot) = self.slots.iter_mut().find(|slot| slot.id == id) else {
            return false;
        };
        if slot.state != PluginState::Running {
            return false;
        }
        let Some(plugin) = slot.plugin.as_mut() else {
            return false;
        };
        let removed = plugin.stop();
        let name = slot.entry.name.as_str();
        let budget = crate::budget::status(id);
        let mut why = format!(
            "its callbacks ran past the {:?} budget three times within 30 s",
            budget.limits.callback
        );
        if let Some(last) = &budget.last {
            why.push_str(&format!(" (last: {last})"));
        }
        match self.restarts.degraded(id) {
            RestartVerdict::RestartIn(wait) => {
                slot.state = PluginState::Degraded;
                slot.error = Some(format!("{why}; restarting in {} s", wait.as_secs()));
                log::warn!(
                    plugin = name,
                    "the plugin {name} is degraded and its generation retired ({removed} registrations removed): {why}; it \
                     restarts in {} s, or at the next config.kdl save; the others run",
                    wait.as_secs()
                );
            }
            RestartVerdict::GiveUp => {
                slot.state = PluginState::Failed;
                slot.error = Some(format!(
                    "{why}; it was degraded three times within 30 s and was not restarted: edit its block in config.kdl, or \
                     replace its file (rebuild it), to try again"
                ));
                log::error!(
                    plugin = name,
                    "the plugin {name} was degraded three times within 30 s and is not restarted ({removed} registrations \
                     removed): {why}; edit its block in config.kdl, or replace its file (rebuild it), to try again; the others run"
                );
            }
        }
        true
    }

    /// Starts each degraded plugin whose back-off has passed. True when one did.
    fn restart_due(&mut self) -> bool {
        let mut changed = false;
        for id in self.restarts.due_now() {
            let Some(slot) = self.slots.iter_mut().find(|slot| slot.id == id) else {
                continue;
            };
            if !slot.state.backing_off() {
                continue;
            }
            let name = slot.entry.name.clone();
            log::info!(
                plugin = name.as_str(),
                "the plugin {name} loads again: its back-off has passed"
            );
            start(slot);
            changed = true;
        }
        changed
    }

    /// How long the host loop may sleep: until the first of the next restart that is due and what the programs need by a time. A program's
    /// messages and the end of its process post the bridge's job and wake the loop themselves; the times are the grace of a program
    /// told to stop, an export call's deadline, the end of the quiet after a socket closed, and the time a program has to say it is
    /// ready. `None` when nothing is due.
    fn next_wake(&self) -> Option<Duration> {
        let now = Instant::now();
        let ready = self
            .slots
            .iter()
            .filter_map(|slot| slot.program.as_ref()?.next_deadline())
            .min()
            .map(|at| at.saturating_duration_since(now));
        [
            self.restarts.next_due(),
            crate::bridge::next_deadline(),
            ready,
            host::next_library_sweep(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Hears what each program plugin did since the last turn: a generation that took over, a start or a reload that failed, a
    /// program that ended. A program that ended starts again after its back-off, and the third end within 30 s is `failed`. True
    /// when something changed.
    fn serve_programs(&mut self) -> bool {
        let mut changed = false;
        for slot in &mut self.slots {
            let Some(program) = slot.program.as_mut() else {
                continue;
            };
            let name = slot.entry.name.clone();
            let path = program.path().display().to_string();
            for event in program.poll() {
                changed = true;
                match event {
                    ProgramEvent::Started(generation) => {
                        slot.state = PluginState::Running;
                        slot.error = None;
                        log::info!(
                            plugin = name.as_str(),
                            "the plugin {name} runs from {path} (generation {generation})"
                        );
                    }
                    ProgramEvent::Reloaded(generation) => {
                        slot.error = None;
                        log::info!(
                            plugin = name.as_str(),
                            "the plugin {name} reloaded: generation {generation}"
                        );
                    }
                    ProgramEvent::ReloadFailed(why) => {
                        log::warn!(
                            plugin = name.as_str(),
                            "the plugin {name} did not reload and keeps running: {why}"
                        );
                        slot.error = Some(format!("the reload did not take over: {why}"));
                    }
                    ProgramEvent::Failed(why) => {
                        log::error!(
                            plugin = name.as_str(),
                            "the plugin {name} did not start, the others run: {why}"
                        );
                        slot.state = PluginState::Failed;
                        slot.error = Some(why);
                    }
                    ProgramEvent::Crashed(why) => match self.restarts.degraded(slot.id) {
                        RestartVerdict::RestartIn(wait) => {
                            log::warn!(
                                plugin = name.as_str(),
                                "the plugin {name} crashed: {why}; it starts again in {} s, or when its file or its block in \
                                 config.kdl changes; the others run",
                                wait.as_secs()
                            );
                            slot.state = PluginState::Crashed;
                            slot.error = Some(format!("{why}; starting again in {} s", wait.as_secs()));
                        }
                        RestartVerdict::GiveUp => {
                            log::error!(
                                plugin = name.as_str(),
                                "the plugin {name} crashed three times within 30 s and is not started again: {why}; edit its \
                                 block in config.kdl, or change its file, to try again; the others run"
                            );
                            slot.state = PluginState::Failed;
                            slot.error = Some(format!(
                                "{why}; it crashed three times within 30 s and was not started again: edit its block in \
                                 config.kdl, or change its file, to try again"
                            ));
                        }
                    },
                }
            }
        }
        changed
    }

    /// Stops every plugin, the last loaded first.
    fn stop(&mut self) {
        for slot in self.slots.iter_mut().rev() {
            slot.stop();
        }
    }
}

/// Starts the slot's plugin: `running`, or `failed` with the loader's text. The other plugins are untouched either way. A plugin
/// that starts afresh (after a failure, a degradation or an exit) starts with no strikes against its callback budget.
fn start(slot: &mut PluginSlot) {
    let name = slot.entry.name.clone();
    if slot.program.is_some() {
        start_program(slot);
        return;
    }
    let Some(plugin) = slot.plugin.as_mut() else {
        return;
    };
    if plugin.current().is_none() {
        crate::budget::restarted(slot.id);
    }
    match plugin.start() {
        Ok(generation) => {
            slot.state = PluginState::Running;
            slot.error = None;
            log::info!(
                plugin = name.as_str(),
                "the plugin {name} runs from {} (generation {generation})",
                plugin.path().display()
            );
        }
        Err(error) => {
            slot.state = PluginState::Failed;
            slot.error = Some(error.to_string());
            log::error!(
                plugin = name.as_str(),
                "the plugin {name} did not start, the others run: {error}"
            );
        }
    }
}

/// Starts the slot's program plugin: `starting` until it says it is ready, or `failed` when the program cannot start at all. Beside a
/// generation that serves, this is a reload: the new one takes over once it is ready, and the old one serves until then.
fn start_program(slot: &mut PluginSlot) {
    let name = slot.entry.name.clone();
    let Some(program) = slot.program.as_mut() else {
        return;
    };
    let fresh = program.current().is_none();
    if fresh {
        crate::budget::restarted(slot.id);
    }
    match program.start() {
        Ok(generation) => {
            if fresh {
                slot.state = PluginState::Starting;
                slot.error = None;
            }
            log::info!(
                plugin = name.as_str(),
                "the plugin {name} starts {} (generation {generation})",
                program.path().display()
            );
        }
        Err(error) if fresh => {
            slot.state = PluginState::Failed;
            log::error!(
                plugin = name.as_str(),
                "the plugin {name} did not start, the others run: {error}"
            );
            slot.error = Some(error);
        }
        Err(error) => {
            log::warn!(
                plugin = name.as_str(),
                "the plugin {name} did not reload and keeps running: {error}"
            );
            slot.error = Some(format!("the reload did not take over: {error}"));
        }
    }
}

/// A running plugin's keys in `config.kdl` changed: its `on_config` callbacks hear it, and false when it has none (it reloads instead).
fn told(id: PluginId, name: &str) -> bool {
    if crate::plugin_config::changed(id) {
        log::info!(
            plugin = name,
            "the plugin {name} was told its keys in config.kdl changed"
        );
        true
    } else {
        log::info!(
            plugin = name,
            "the plugin {name} reloads: its keys in config.kdl changed and it has no on_config callback"
        );
        false
    }
}

/// Brings a program plugin in line with its entry, as [`HostThread::update`] does a native one: `path` is its file or directory, and
/// `environment` the session's, which a new program plugin is started in.
fn update_program(
    slot: &mut PluginSlot,
    environment: &gnoblin_config::Environment,
    path: &Path,
    edited: bool,
    keys_changed: bool,
    moved: bool,
) {
    let name = slot.entry.name.clone();
    match slot.program.as_mut() {
        Some(program) if program.current().is_some() || program.starting() => {
            if moved {
                program.set_path(path);
                host::plugin_controller(slot.id).request(ReloadTrigger::Config);
            } else if keys_changed && !told(slot.id, &name) {
                host::plugin_controller(slot.id).request(ReloadTrigger::Config);
            }
        }
        Some(program) if edited || moved => {
            // A failed or crashed program whose block changed starts again.
            program.set_path(path);
            start(slot);
        }
        Some(_) => {}
        None => {
            slot.program = Some(ProgramPlugin::new(
                PluginRef::new(slot.id, name),
                path,
                environment.clone(),
            ));
            start(slot);
        }
    }
}

/// Serves a program plugin's reload request: its file changed, its block changed, or it asked. One that runs (or is starting)
/// starts a new generation beside the one that serves; a crashed or failed one starts again when its file or block changed. True when
/// something changed.
fn serve_program_request(slot: &mut PluginSlot, restarts: &mut Restarts<SystemClock>) -> bool {
    let Some(program) = slot.program.as_ref() else {
        return false;
    };
    let live = program.current().is_some() || program.starting();
    let Some(trigger) = host::plugin_controller(slot.id).take_request() else {
        return false;
    };
    if !live && matches!(trigger, ReloadTrigger::Plugin) {
        // A request its ended generation made before it ended: a crashed plugin waits for its back-off.
        return false;
    }
    if !live {
        restarts.cancel(slot.id);
    }
    let name = slot.entry.name.as_str();
    log::info!(plugin = name, "the plugin {name} starts again: {trigger:?}");
    start(slot);
    true
}

/// Runs on the plugin host thread: open std, load the set, report, serve, stop.
fn run(
    rows: &Rows,
    config_read: &AtomicBool,
    link: Box<dyn TreeLink>,
    context: InProcContext,
) -> Result<(), PluginError> {
    host::reset_session();
    crate::wake::host_loop(true);
    // A stop is a poke: a host with no generation to dispatch for sleeps on no link, so it is told.
    context.stop.on_request(crate::wake::poke);
    let context = Rc::new(context);
    host::set_tree_link_provider(Box::new(HostLink {
        first: RefCell::new(Some(link)),
        context: Rc::clone(&context),
    }));
    host::set_verb_link_provider(Box::new(crate::verbs::OwnerSocket::from_environment()));
    host::set_document_link_provider(Box::new(crate::verbs::OwnerSocket::from_environment()));
    host::set_slot_link_provider(Arc::new(crate::slots::OwnerSlots::from_environment()));
    let outcome = serve(
        rows,
        config_read,
        &Watched {
            stopped: &|| context.stop.requested(),
            let_go: &|| context.detached(),
        },
        Arc::clone(&context.reports),
    );
    // The tree is detached by the compositor when this thread returns; what belongs to the plugins goes with it.
    host::reset_session();
    crate::wake::host_loop(false);
    outcome
}

/// What the host thread asks of the compositor between turns.
struct Watched<'a> {
    /// Whether the compositor asked the host to stop.
    stopped: &'a dyn Fn() -> bool,
    /// Why the compositor let go of the host, while it has ([`InProcContext::detached`]).
    let_go: &'a dyn Fn() -> Option<String>,
}

/// Why the dispatch loop stopped turning.
enum Turned {
    /// The compositor asked the host to stop.
    Stopped,
    /// The compositor let go of the host, for the reason given: a call held the thread past [`HOST_STALL_LIMIT`], or too much
    /// waited for it.
    LetGo(String),
}

/// Opens std on a context of the host's own ([`crate::std_host`]) and says how it went. The context, when std registered on it.
fn open_std() -> Option<GnoblinCtx> {
    match crate::std_host::install() {
        crate::std_host::StdHostOutcome::Installed { path, ctx } => {
            log::info!("std's object model is shared by every plugin ({})", path.display());
            Some(ctx)
        }
        crate::std_host::StdHostOutcome::CoreOnly(why) => {
            log::warn!(
                "libgnoblin-std is not loaded ({why}): plugins that use std will not start, windows are placed at the origin by NullWm and portal requests are refused no-ui"
            );
            None
        }
    }
}

/// The host thread's whole life. It runs the plugin set until the compositor stops it, and again from the start each time the
/// compositor lets go of it (see "A call that holds the thread" above).
fn serve(
    rows: &Rows,
    config_read: &AtomicBool,
    watched: &Watched<'_>,
    reports: Arc<dyn PluginReports>,
) -> Result<(), PluginError> {
    host::set_reports(Arc::clone(&reports));
    let mut plugins = HostThread::new();
    let mut ready = false;
    loop {
        let std = open_std();
        plugins.apply(&plugins.read_set());
        rows.set(plugins.rows());
        plugins.commit_settings();
        if !ready {
            ready = true;
            match host::reported_revision() {
                Some(revision) => reports.ready(revision),
                None => {
                    reports.config_accepted(NO_DOCUMENT);
                    reports.ready(NO_DOCUMENT);
                }
            }
        }
        // The session's configuration (`config.kdl`, or the file `gnoblin --config` named, and every file either includes) is the
        // only control: each time the compositor reads it again, the set is read again and applied.
        let outcome = turn_until_done(&mut plugins, rows, config_read, watched);
        plugins.stop();
        rows.set(plugins.rows());
        let why = match outcome? {
            Turned::Stopped => return Ok(()),
            Turned::LetGo(why) => why,
        };
        log::error!(
            "the compositor let go of the plugin host ({why}), so every plugin stops and starts again over a fresh link"
        );
        // Std's model, the tree session and the tables the plugins filled describe the tree the compositor let go of: they go, and
        // the next pass builds them again. The plugin set, its watches and the back-offs stay.
        if let Some(ctx) = std {
            host::close_generation(ctx);
        }
        host::reset_session();
    }
}

/// Turns the dispatch loop until the compositor stops the host or lets go of it. A plugin that asks to exit, or that the callback
/// budget degrades, stops alone.
///
/// A turn sleeps until the first of a timer, a post, a message on the link, a poke and the next restart that is due
/// ([`HostThread::next_wake`]); there is no fixed turn.
fn turn_until_done(
    plugins: &mut HostThread,
    rows: &Rows,
    config_read: &AtomicBool,
    watched: &Watched<'_>,
) -> Result<Turned, PluginError> {
    loop {
        if (watched.stopped)() {
            // The compositor stops the host with events it delivered a moment ago still unread (a plugin thread that had no processor
            // for a while has a backlog): the plugins hear them before they are stopped, as the mailbox's contract says, and not never.
            // A key typed just before the session ends is one of them.
            crate::registry::dispatch_waiting();
            return Ok(Turned::Stopped);
        }
        let wait = plugins.next_wake().unwrap_or(IDLE_CAP);
        let turn =
            crate::registry::dispatch_any(u32::try_from(wait.as_nanos().div_ceil(1_000_000)).unwrap_or(u32::MAX));
        // A call that held the thread past the compositor's patience got the host let go while it ran: nothing the plugins do from
        // here reaches the tree, so they all start again.
        if let Some(why) = (watched.let_go)() {
            return Ok(Turned::LetGo(why));
        }
        // Taken before anything is looked at, so a poke that lands while the turn's work runs ends the next sleep at once.
        crate::wake::take_poke();
        crate::wake::drain();
        plugins.commit_settings();
        let mut changed = false;
        // What the programs sent is served by the bridge's job inside the turn; this hears which programs ended, kills the ones that
        // ran past their grace, answers the export calls that ran out of time, and commits the generations that are ready.
        crate::bridge::tick();
        changed |= plugins.serve_programs();
        for (plugin, code) in host::take_exit_requests() {
            changed |= plugins.exited(plugin, code);
        }
        for plugin in crate::budget::take_degraded() {
            changed |= plugins.degrade(plugin);
        }
        changed |= plugins.restart_due();
        changed |= plugins.serve_requests();
        // A retired plugin's library that a thread was inside is looked at again on its timer; the rest is unmapped at the stop,
        // the reload and the load itself.
        host::sweep_libraries_due();
        if config_read.swap(false, Ordering::AcqRel) {
            log::info!("the configuration was read again: applying its plugin set");
            let set = plugins.read_set();
            plugins.apply(&set);
            changed = true;
        }
        if changed {
            rows.set(plugins.rows());
            plugins.commit_settings();
        }
        // Calls of exports (`gnoblinctl plugin call`, a `call` shortcut) run after the turn's changes, so a call follows a restart.
        if crate::plugin_exports::serve_queued() {
            plugins.commit_settings();
        }
        // Events between plugins are delivered after the turn, so an emit from a callback never runs a listener inside it.
        crate::plugin_events::serve_queued();
        match turn {
            Some(code) if code < 0 => {
                if (watched.stopped)() {
                    return Ok(Turned::Stopped);
                }
                // The core's last-error text for this thread says why the link ended.
                return Err(format!("the plugin host's dispatch loop ended: {}", guard::last_error()).into());
            }
            Some(_) => {}
            None => {
                // No generation to dispatch for: nothing reads the link or fires timers, so the set holds neither, and the sleep ends
                // on a poke (or the next restart that is due).
                match crate::wake::get() {
                    Ok(set) => {
                        crate::wake::sync(None, None);
                        // The set exists before the flag is looked at, so a poke from here on signals it and the sleep ends at once.
                        if !crate::wake::poked() {
                            set.sleep(wait);
                        }
                    }
                    Err(_) => std::thread::sleep(wait.min(NO_WAKE_SET_TURN)),
                }
            }
        }
    }
}

/// The file of a plugin, for a caller that names one by path: the dry run (`--role check`).
pub(crate) fn plugin_name(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().trim_start_matches("lib").to_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    const PATIENCE: Duration = Duration::from_secs(10);
    const QUIET: Duration = Duration::from_millis(700);

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gnoblin-watching-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("a scratch directory");
        fs::canonicalize(&dir).expect("the scratch directory resolves")
    }

    /// The request `controller` has by the time `wait` has passed, if one comes.
    fn request(controller: &ReloadController, wait: Duration) -> Option<ReloadTrigger> {
        let deadline = Instant::now() + wait;
        loop {
            if let Some(trigger) = controller.take_request() {
                return Some(trigger);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_plugin_file_whose_directories_do_not_exist_yet_is_watched_as_each_one_appears() {
        let root = scratch("arrival");
        let file = root.join("config/gnoblin/plugins/libplug.so");
        let controller = ReloadController::new();
        let _watching = Watching::start("plug", std::slice::from_ref(&file), controller.clone()).expect("a watch");
        assert_eq!(request(&controller, QUIET), None, "nothing is there yet");

        fs::create_dir(root.join("config")).expect("the first directory");
        fs::create_dir(root.join("config/gnoblin")).expect("the second directory");
        fs::create_dir(root.join("config/gnoblin/plugins")).expect("the last directory");
        assert_eq!(request(&controller, QUIET), None, "a directory is not the file");
        fs::write(&file, b"v1").expect("the file arrives");
        assert_eq!(
            request(&controller, PATIENCE),
            Some(ReloadTrigger::Files(vec![file.clone()])),
            "the file's arrival is a change"
        );
        fs::write(&file, b"v2").expect("the file is rebuilt");
        assert_eq!(
            request(&controller, PATIENCE),
            Some(ReloadTrigger::Files(vec![file])),
            "once its directories exist the file is watched itself"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_file_that_is_there_already_when_its_directory_appears_is_a_change() {
        let root = scratch("moved-in");
        let file = root.join("plugins/libplug.so");
        fs::create_dir_all(root.join("staged")).expect("a staged directory");
        fs::write(root.join("staged/libplug.so"), b"v1").expect("a staged file");
        let controller = ReloadController::new();
        let _watching = Watching::start("plug", std::slice::from_ref(&file), controller.clone()).expect("a watch");
        fs::rename(root.join("staged"), root.join("plugins")).expect("the directory moves in whole");
        assert_eq!(
            request(&controller, PATIENCE),
            Some(ReloadTrigger::Files(vec![file])),
            "a directory that brings its file with it is a change"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_watch_that_is_dropped_asks_for_nothing_more_while_the_others_still_do() {
        let root = scratch("dropped");
        let (one, other) = (root.join("libone.so"), root.join("libother.so"));
        fs::write(&one, b"v1").expect("a file");
        fs::write(&other, b"v1").expect("another file");
        let (one_controller, other_controller) = (ReloadController::new(), ReloadController::new());
        let gone = Watching::start("one", std::slice::from_ref(&one), one_controller.clone()).expect("a watch");
        let _kept = Watching::start("other", std::slice::from_ref(&other), other_controller.clone()).expect("a watch");
        drop(gone);
        fs::write(&one, b"v2").expect("the dropped one's file changes");
        fs::write(&other, b"v2").expect("the kept one's file changes");
        assert_eq!(
            request(&other_controller, PATIENCE),
            Some(ReloadTrigger::Files(vec![other]))
        );
        assert_eq!(request(&one_controller, QUIET), None);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_directory_plugin_is_watched_below_its_root_and_reloads_on_a_new_subdirectory_file() {
        let root = scratch("tree");
        fs::create_dir_all(root.join("src")).expect("a source directory");
        let controller = ReloadController::new();
        let _watching = Watching::start_tree("tree", &root, controller.clone()).expect("a watch");
        fs::write(root.join("src/main.py"), b"1").expect("a file below the root");
        assert!(
            request(&controller, PATIENCE).is_some(),
            "a file below the root is a change"
        );
        fs::create_dir(root.join("src/pkg")).expect("a new directory");
        assert!(request(&controller, PATIENCE).is_some(), "a new directory is a change");
        fs::write(root.join("src/pkg/mod.py"), b"1").expect("a file in it");
        assert!(
            request(&controller, PATIENCE).is_some(),
            "the new directory is watched from the request that saw it"
        );
        fs::create_dir(root.join("target")).expect("a skipped directory");
        let _ = request(&controller, QUIET);
        fs::write(root.join("target/out.py"), b"1").expect("a file in it");
        assert_eq!(request(&controller, QUIET), None, "a skipped directory is not watched");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_host_with_library_plugins_and_nothing_due_has_no_turn() {
        let mut plugins = HostThread::new();
        assert_eq!(
            plugins.next_wake(),
            None,
            "nothing is due: the loop sleeps until something wakes it"
        );
        // A plugin the budget degraded loads again after its back-off, and that is the one thing the loop must wake for by itself.
        let _ = plugins.restarts.degraded(5);
        let wait = plugins.next_wake().expect("a restart is due");
        assert!(
            wait <= Duration::from_secs(1) && wait > Duration::from_millis(500),
            "{wait:?}"
        );
        plugins.restarts.cancel(5);
        assert_eq!(plugins.next_wake(), None);
    }

    // ---- the host loop with no turn: what it wakes for by itself --------------------------------------------------------------
    //
    // Each runs the real loop (`turn_until_done`) on this thread, the plugin host thread of the test, until the state it waits for is
    // there. With no turn the loop sleeps until a deadline of the bridge: it acts on the deadline then, or not until something else
    // wakes it. A watchdog pokes it `WATCHDOG_AFTER` past the deadline, which turns a missing deadline into a late answer instead of
    // a hang.

    /// How long past its deadline the watchdog pokes a loop that has not acted on it.
    const WATCHDOG_AFTER: Duration = Duration::from_secs(30);

    /// How late a deadline may be acted on: well before the watchdog. How late a thread runs on a loaded machine is the scheduler's
    /// (a thread that waits for a CPU can come back a second late); a deadline the loop did not sleep for is answered by the
    /// watchdog, `WATCHDOG_AFTER` late, so a bound at half of it tells the two apart at any load.
    const LATE: Duration = Duration::from_secs(15);

    /// Turns the host loop of `plugins` until `done` (given the rows the loop publishes) says so; when it did, or `None` once `limit` has
    /// passed.
    fn turn_until(plugins: &mut HostThread, limit: Duration, done: impl Fn(&Rows) -> bool) -> Option<Instant> {
        let rows = Rows::default();
        rows.set(plugins.rows());
        let (cancel, cancelled) = std::sync::mpsc::channel::<()>();
        let watchdog = std::thread::spawn(move || {
            if cancelled.recv_timeout(limit) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                crate::wake::poke();
            }
        });
        let begun = Instant::now();
        let reached = std::cell::Cell::new(None);
        let stopped = || {
            if reached.get().is_none() && done(&rows) {
                reached.set(Some(Instant::now()));
            }
            reached.get().is_some() || begun.elapsed() >= limit
        };
        crate::wake::host_loop(true);
        let watched = Watched {
            stopped: &stopped,
            let_go: &|| None,
        };
        let _ = turn_until_done(plugins, &rows, &AtomicBool::new(false), &watched);
        crate::wake::host_loop(false);
        drop(cancel);
        watchdog.join().expect("the watchdog");
        reached.get()
    }

    /// An executable `name` under `root` that runs `body` as a shell script: a program plugin that speaks no bridge.
    fn program_file(root: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = root.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("the program is written");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("the program is executable");
        path
    }

    /// Starts the program at `path` as a plugin of `plugins`. Returns when it started.
    fn start_program_slot(plugins: &mut HostThread, path: &Path) -> Instant {
        let id: PluginId = 1;
        let entry = PluginEntry {
            name: "prog".to_owned(),
            enabled: true,
            bundled: false,
            configured: true,
            path: Some(path.display().to_string()),
            settings: String::new(),
            block: String::new(),
        };
        let mut slot = PluginSlot {
            id,
            entry,
            state: PluginState::Disabled,
            source: Some("path"),
            path: Some(path.to_owned()),
            kind: None,
            plugin: None,
            program: Some(ProgramPlugin::new(
                PluginRef::new(id, "prog".to_owned()),
                path,
                gnoblin_config::Environment::from_env(),
            )),
            error: None,
            watching: None,
        };
        let started = Instant::now();
        start(&mut slot);
        assert_eq!(slot.state, PluginState::Starting, "{:?}", slot.error);
        plugins.slots.push(slot);
        started
    }

    /// Runs the host loop with the program at `path` until its plugin is `crashed`; returns how long that took from the start.
    fn crashed_after(path: &Path, limit: Duration) -> Duration {
        let _serial = crate::tests::serial();
        host::reset_session();
        let mut plugins = HostThread::new();
        let started = start_program_slot(&mut plugins, path);
        let reached = turn_until(&mut plugins, limit, |rows| {
            rows.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .any(|(_, row)| row.state == "crashed")
        });
        plugins.stop();
        reached.expect("the plugin never crashed").duration_since(started)
    }

    #[test]
    fn a_program_that_never_says_it_is_ready_is_given_up_at_its_deadline_with_no_turn() {
        let root = scratch("ready");
        let program = program_file(&root, "silent", "sleep 60");
        let took = crashed_after(&program, crate::bridge::testing::READY_WITHIN + WATCHDOG_AFTER);
        let due = crate::bridge::testing::READY_WITHIN;
        assert!(
            took >= due && took < due + LATE,
            "it was counted failed after {took:?}, due {due:?}"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_program_whose_socket_closed_counts_as_gone_when_the_close_grace_has_passed_with_no_turn() {
        let root = scratch("closed");
        // It closes its end of the bridge (descriptor 3) and runs on: no message, no end of the process, only the closed socket.
        let program = program_file(&root, "closer", "exec 3>&-\nsleep 60");
        let took = crashed_after(&program, crate::bridge::testing::CLOSED_GRACE + WATCHDOG_AFTER);
        let due = crate::bridge::testing::CLOSED_GRACE;
        assert!(
            took >= due && took < due + LATE,
            "it was counted gone after {took:?}, due {due:?}"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_program_told_to_stop_that_outlives_its_grace_is_killed_at_the_end_of_it_with_no_turn() {
        let _serial = crate::tests::serial();
        host::reset_session();
        let mut plugins = HostThread::new();
        let due = crate::bridge::testing::process_told_to_stop(&[
            "sh",
            "-c",
            "trap '' TERM; while :; do sleep 31.5005; done",
        ]);
        let reached = turn_until(
            &mut plugins,
            crate::bridge::testing::STOP_GRACE + WATCHDOG_AFTER,
            |_| crate::bridge::testing::processes_running() == 0,
        )
        .expect("the program was never killed");
        assert!(
            reached >= due && reached < due + LATE,
            "it was killed {:?} after its grace",
            reached.duration_since(due)
        );
    }

    #[test]
    fn an_export_call_nobody_answers_is_answered_with_an_error_at_its_deadline_with_no_turn() {
        let _serial = crate::tests::serial();
        host::reset_session();
        let mut plugins = HostThread::new();
        let answered = Arc::new(Mutex::new(None::<Result<String, String>>));
        let answer = Arc::clone(&answered);
        let due = crate::bridge::testing::unanswered_export(Box::new(move |outcome| {
            *answer.lock().unwrap_or_else(PoisonError::into_inner) = Some(outcome);
        }));
        let reached = turn_until(
            &mut plugins,
            crate::bridge::testing::EXPORT_WITHIN + WATCHDOG_AFTER,
            |_| answered.lock().unwrap_or_else(PoisonError::into_inner).is_some(),
        )
        .expect("the call was never answered");
        assert!(
            reached >= due && reached < due + LATE,
            "it was answered {:?} after its deadline",
            reached.duration_since(due)
        );
        let outcome = answered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .expect("an answer");
        assert!(outcome.expect_err("an error").contains("did not answer within"));
    }

    #[test]
    #[allow(unsafe_code)]
    fn what_the_compositor_delivered_before_it_stopped_the_host_is_heard_before_the_host_returns() {
        use crate::tests::{Gen, api, serial};
        use gnoblin_core_abi::{self as abi, GnoblinEvent};
        use std::sync::atomic::AtomicUsize;

        unsafe extern "C" fn counted(user: *mut core::ffi::c_void, _event: *const GnoblinEvent) -> i32 {
            // SAFETY: `user` is the `AtomicUsize` the test keeps alive.
            unsafe { &*user.cast::<AtomicUsize>() }.fetch_add(1, Ordering::SeqCst);
            abi::E_OK
        }

        let _serial = serial();
        let generation = Gen::active();
        let seen = AtomicUsize::new(0);
        let class = crate::catalog::class_id("lock").unwrap();
        let signal = crate::catalog::signal_id(class, "requested").unwrap();
        // SAFETY: `on_signal` is a function of the core's table; `seen` outlives the registration (the generation retires first).
        let reg = unsafe {
            (api().on_signal)(
                generation.ctx,
                0,
                class,
                signal,
                counted,
                core::ptr::from_ref(&seen).cast_mut().cast(),
                None,
            )
        };
        assert_ne!(reg, 0);
        // The event is queued for the plugin, and the host is already stopped when its loop looks: a plugin thread that was behind.
        host::publish_named("lock", "requested", 0, vec![]).unwrap();
        let rows = Rows::default();
        let watched = Watched {
            stopped: &|| true,
            let_go: &|| None,
        };
        let turned = turn_until_done(&mut HostThread::new(), &rows, &AtomicBool::new(false), &watched);
        assert!(matches!(turned, Ok(Turned::Stopped)));
        assert_eq!(
            seen.load(Ordering::SeqCst),
            1,
            "the plugin heard what waited before the stop"
        );
    }
}
