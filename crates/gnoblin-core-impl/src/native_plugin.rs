//! The plugin host: the thread that runs every native plugin of the session, in the compositor's process.
//!
//! The compositor starts one thread (`gnoblin_compositor::inproc_plugin`) and runs [`run`] on it. That thread is the only place plugin
//! code runs, and the compositor's own thread never waits for it. In order:
//!
//! 1. the thread gives the core the tree link the compositor made for it ([`host::set_tree_link_provider`]), so the first read of the
//!    tree opens it;
//! 2. std is opened on a context of the host's own that never retires ([`crate::std_host::install`]): its one object model (windows,
//!    outputs, workspaces) is shared by every plugin and outlives each of them;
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
//! A plugin that fails to load, or that the budget degraded, is `failed` or `degraded` with its error, and the others run. Every
//! transition is one log line whose `plugin` field names the plugin, and `gnoblinctl plugin list` reads the same rows
//! ([`PluginControl`]), with each plugin's callback budget as it is when the list is read.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gnoblin_client::wire::PluginRow;
use gnoblin_compositor::inproc_plugin::{
    ExportAnswer, InProcContext, InProcPluginSpec, PluginControl, PluginError, PluginReports,
};
use gnoblin_kdl::{PluginEntry, PluginSet};
use gnoblin_plugin_host::reload::{ModuleWatch, ReloadController, ReloadTrigger};
use gnoblin_plugin_host::supervisor::SystemClock;
use gnoblin_plugin_host::watch::ConfigWatcher;
use gnoblin_tree_client::tree_mirror::{LinkError, TreeLink};

use crate::budget::{RestartVerdict, Restarts};
use crate::host::{self, AttachMode, PluginId, PluginRef, TreeLinkProvider};
use crate::{guard, log};

/// How long one turn of the dispatch loop waits for something to deliver. A stop is noticed within this.
const TURN_MS: u32 = 100;

/// The configuration revision the host reports: the plugins have no document of their own.
const NO_DOCUMENT: u64 = 0;

/// The quiet after the last event of a rebuild or a save before the watcher asks for a reload.
const DEBOUNCE: Duration = gnoblin_plugin_host::watch::ConfigWatcher::DEFAULT_DEBOUNCE;

/// How long a watcher thread waits for a change before it looks at whether it should end.
const WATCH_TURN: Duration = Duration::from_millis(200);

/// The spec the compositor runs on the plugin host thread.
pub(crate) fn spec() -> InProcPluginSpec {
    let rows = Rows::default();
    let config_read = Arc::new(AtomicBool::new(false));
    let control = Arc::new(HostControl {
        rows: rows.clone(),
        config_read: Arc::clone(&config_read),
    });
    InProcPluginSpec::new("plugins", move |link, context| run(&rows, &config_read, link, &context))
        .with_control(control)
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
    }
}

/// What `tree_attach` opens: the one link the compositor made for the host.
pub(crate) struct OneLink(pub(crate) RefCell<Option<Box<dyn TreeLink>>>);

impl TreeLinkProvider for OneLink {
    fn open(&self, _mode: AttachMode) -> Result<Box<dyn TreeLink>, LinkError> {
        self.0
            .borrow_mut()
            .take()
            .ok_or_else(|| LinkError("the tree link was used already".to_owned()))
    }
}

/// A thread that turns a change of some files into a request on `controller`, until it is dropped.
///
/// A file whose directory does not exist yet (a first session has no `~/.config/gnoblin`) is not an error: the thread watches the
/// nearest directory on the way that exists, follows the path down as each directory appears, and watches the files from then on. A
/// file that is already there when its directory appears is a change.
struct Watching {
    ended: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Watching {
    fn start(what: &str, files: &[PathBuf], controller: ReloadController) -> Option<Watching> {
        let ready = match missing_dir(files) {
            None => match ModuleWatch::new(files, DEBOUNCE) {
                Ok(watch) => Some(watch),
                Err(error) => {
                    log::error!("cannot watch {what}: {error}");
                    return None;
                }
            },
            Some(dir) => {
                log::info!("{what} is watched from when {} exists", dir.display());
                None
            }
        };
        let ended = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&ended);
        let what_owned = what.to_owned();
        let files = files.to_vec();
        let thread = std::thread::Builder::new()
            .name("gnoblin-plugin-watch".to_owned())
            .spawn(move || {
                let watch = match ready {
                    Some(watch) => watch,
                    None => {
                        let Some(watch) = arrive(&what_owned, &files, &flag) else {
                            return;
                        };
                        let there: Vec<PathBuf> = files.iter().filter(|file| file.exists()).cloned().collect();
                        if !there.is_empty() {
                            controller.request(ReloadTrigger::Files(there));
                        }
                        watch
                    }
                };
                while !flag.load(Ordering::Acquire) {
                    watch.forward_to(&controller, WATCH_TURN);
                }
            })
            .map_err(|error| log::error!("cannot start the watcher thread for {what}: {error}"))
            .ok()?;
        Some(Watching {
            ended,
            thread: Some(thread),
        })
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

/// Waits, watching the nearest directory that exists, until every directory of `files` exists, and returns the watch of the files;
/// `None` when `ended` is set first or a watch cannot be made (logged).
fn arrive(what: &str, files: &[PathBuf], ended: &AtomicBool) -> Option<ModuleWatch> {
    loop {
        let Some(dir) = missing_dir(files) else {
            return ModuleWatch::new(files, DEBOUNCE)
                .map_err(|error| log::error!("cannot watch {what}: {error}"))
                .ok();
        };
        let nearest = |dir: &Path| dir.ancestors().find(|up| up.is_dir()).map(Path::to_path_buf);
        let Some(ancestor) = nearest(&dir) else {
            log::error!(
                "cannot watch {what}: no directory on the way to {} exists",
                dir.display()
            );
            return None;
        };
        let resolved = std::fs::canonicalize(&ancestor).unwrap_or_else(|_| ancestor.clone());
        let below = dir.strip_prefix(&ancestor).map(Path::to_path_buf).unwrap_or_default();
        let target = resolved.join(below);
        let watcher = match ConfigWatcher::new(&ancestor, DEBOUNCE, move |path| target.starts_with(path)) {
            Ok(watcher) => watcher,
            Err(error) => {
                log::error!("cannot watch {what}: {error}");
                return None;
            }
        };
        // Looked at after the watch is armed, so a directory made in between is not missed.
        while nearest(&dir).as_ref() == Some(&ancestor) {
            if ended.load(Ordering::Acquire) {
                return None;
            }
            watcher.next_request(WATCH_TURN);
        }
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        self.ended.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Where a plugin is in its life, as `gnoblinctl plugin list` shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PluginState {
    Disabled,
    Missing,
    Running,
    /// The callback budget struck it out: its generation retired, and it loads again after its back-off or at the next save of
    /// `config.kdl`, whichever comes first.
    Degraded,
    Failed,
    /// It asked to exit with code 0. It loads again when its block changes.
    Stopped,
}

impl PluginState {
    fn as_str(self) -> &'static str {
        match self {
            PluginState::Disabled => "disabled",
            PluginState::Missing => "missing",
            PluginState::Running => "running",
            PluginState::Degraded => "degraded",
            PluginState::Failed => "failed",
            PluginState::Stopped => "stopped",
        }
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
    plugin: Option<host::NativePlugin>,
    error: Option<String>,
    watching: Option<Watching>,
}

impl PluginSlot {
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
                generation: self
                    .plugin
                    .as_ref()
                    .and_then(|plugin| plugin.current())
                    .map_or(0, |module| module.generation()),
                error: self.error.clone().unwrap_or_default(),
                status: self
                    .plugin
                    .as_ref()
                    .map(|plugin| plugin.controller().status().to_string())
                    .unwrap_or_default(),
            },
        )
    }

    /// Retires the running generation, if there is one, and stops watching.
    fn stop(&mut self) {
        self.watching = None;
        if let Some(mut plugin) = self.plugin.take() {
            let removed = plugin.stop();
            let name = self.entry.name.as_str();
            log::info!(
                plugin = name,
                "the plugin {name} stopped ({removed} registrations removed)"
            );
        }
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

    /// Makes the running plugins what `set` says, in its order. Every reload or save of `config.kdl` comes here, so a degraded plugin
    /// loads again now, whatever changed in its block, and its back-off starts over.
    fn apply(&mut self, set: &PluginSet) {
        self.restarts.config_reloaded();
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
                    if slot.state == PluginState::Degraded {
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
                        plugin: None,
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
        if slot.entry.isolate || slot.entry.command.is_some() {
            slot.stop();
            slot.state = PluginState::Failed;
            slot.error = Some(if slot.entry.isolate {
                "`isolate true`: plugins in a process of their own are not available in this build".to_owned()
            } else {
                "`command`: program plugins are not available in this build".to_owned()
            });
            log::error!(
                plugin = name.as_str(),
                "the plugin {name} cannot run: {}",
                slot.error.as_deref().unwrap_or("")
            );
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
        match slot.plugin.as_mut() {
            Some(plugin) if plugin.current().is_some() => {
                if moved {
                    plugin.set_path(&found.path);
                    plugin.controller().request(host::ReloadTrigger::Config);
                } else if keys_changed {
                    if crate::plugin_config::changed(slot.id) {
                        log::info!(
                            plugin = name.as_str(),
                            "the plugin {name} was told its keys in config.kdl changed"
                        );
                    } else {
                        log::info!(
                            plugin = name.as_str(),
                            "the plugin {name} reloads: its keys in config.kdl changed and it has no on_config callback"
                        );
                        plugin.controller().request(host::ReloadTrigger::Config);
                    }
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
        // Every enabled plugin's file is watched, a bundled one's too: a rebuild, or a package update that replaces it, reloads it.
        if slot.watching.is_none() || moved {
            log::info!(plugin = name.as_str(), "watching {} for a change", found.path.display());
            let controller = host::plugin_controller(slot.id);
            slot.watching = Watching::start(
                &found.path.display().to_string(),
                std::slice::from_ref(&found.path),
                controller,
            );
        }
    }

    fn rows(&self) -> Vec<(PluginId, PluginRow)> {
        self.slots.iter().map(PluginSlot::row).collect()
    }

    /// Commits what each running generation wrote to its settings.
    fn commit_settings(&self) {
        for slot in &self.slots {
            if let Some(module) = slot.plugin.as_ref().and_then(|plugin| plugin.current()) {
                host::commit_document_changes(module.ctx());
            }
        }
    }

    /// Serves the reload request each plugin has waiting. True when something changed.
    fn serve_requests(&mut self) -> bool {
        let mut changed = false;
        for slot in &mut self.slots {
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
            if slot.state != PluginState::Degraded {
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

/// Runs on the plugin host thread: open std, load the set, report, serve, stop.
fn run(
    rows: &Rows,
    config_read: &AtomicBool,
    link: Box<dyn TreeLink>,
    context: &InProcContext,
) -> Result<(), PluginError> {
    host::reset_session();
    host::set_tree_link_provider(Box::new(OneLink(RefCell::new(Some(link)))));
    host::set_verb_link_provider(Box::new(crate::verbs::OwnerSocket::from_environment()));
    host::set_document_link_provider(Box::new(crate::verbs::OwnerSocket::from_environment()));
    host::set_slot_link_provider(Arc::new(crate::slots::OwnerSlots::from_environment()));
    let outcome = serve(
        rows,
        config_read,
        &|| context.stop.requested(),
        Arc::clone(&context.reports),
    );
    // The tree is detached by the compositor when this thread returns; what belongs to the plugins goes with it.
    host::reset_session();
    outcome
}

/// The host thread's whole life.
fn serve(
    rows: &Rows,
    config_read: &AtomicBool,
    stopped: &dyn Fn() -> bool,
    reports: Arc<dyn PluginReports>,
) -> Result<(), PluginError> {
    host::set_reports(Arc::clone(&reports));
    match crate::std_host::install() {
        crate::std_host::StdHostOutcome::Installed(path) => {
            log::info!("std's object model is shared by every plugin ({})", path.display());
        }
        crate::std_host::StdHostOutcome::CoreOnly(why) => {
            log::warn!(
                "libgnoblin-std is not loaded ({why}): plugins that use std will not start, windows are placed at the origin by NullWm and portal requests are refused no-ui"
            );
        }
    }
    let mut plugins = HostThread::new();
    plugins.apply(&plugins.read_set());
    rows.set(plugins.rows());
    plugins.commit_settings();
    match host::reported_revision() {
        Some(revision) => reports.ready(revision),
        None => {
            reports.config_accepted(NO_DOCUMENT);
            reports.ready(NO_DOCUMENT);
        }
    }
    // The session's configuration (`config.kdl`, or the file `gnoblin --config` named, and every file either includes) is the only
    // control: each time the compositor reads it again, the set is read again and applied.
    let outcome = turn_until_done(&mut plugins, rows, config_read, stopped);
    plugins.stop();
    rows.set(plugins.rows());
    outcome
}

/// Turns the dispatch loop until the compositor stops it. A plugin that asks to exit, or that the callback budget degrades, stops
/// alone.
fn turn_until_done(
    plugins: &mut HostThread,
    rows: &Rows,
    config_read: &AtomicBool,
    stopped: &dyn Fn() -> bool,
) -> Result<(), PluginError> {
    loop {
        if stopped() {
            return Ok(());
        }
        let turn = crate::registry::dispatch_any(TURN_MS);
        plugins.commit_settings();
        let mut changed = false;
        for (plugin, code) in host::take_exit_requests() {
            changed |= plugins.exited(plugin, code);
        }
        for plugin in crate::budget::take_degraded() {
            changed |= plugins.degrade(plugin);
        }
        changed |= plugins.restart_due();
        changed |= plugins.serve_requests();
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
        match turn {
            Some(code) if code < 0 => {
                if stopped() {
                    return Ok(());
                }
                // The core's last-error text for this thread says why: the link ended (the compositor detached the host for not
                // draining its mailbox, or went away).
                return Err(format!("the plugin host's dispatch loop ended: {}", guard::last_error()).into());
            }
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(u64::from(TURN_MS))),
        }
    }
}

/// The file of a plugin, for a caller that names one by path: the dry run (`--role check`).
pub(crate) fn plugin_name(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().trim_start_matches("lib").to_owned())
        .unwrap_or_default()
}
