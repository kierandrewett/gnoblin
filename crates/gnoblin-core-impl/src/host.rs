//! The host's side of the core: what the compositor, the loader and the tests call, as Rust.
//!
//! A plugin sees the C table. The code that hosts plugins (the loader, and later the compositor edge that publishes events)
//! sees this module: load a module, activate or retire a generation, publish a signal into the plugin's mailbox, read the
//! requests a plugin made (reload, exit), and lend owned buffers back to a plugin.

use std::sync::{LazyLock, Mutex, PoisonError};

use std::path::Path;

use gnoblin_compositor::inproc_plugin::PluginReports;
use gnoblin_core_abi::{GnoblinApi, GnoblinCtx};
pub use gnoblin_plugin_host::generation::{PluginId, PluginRef};
use gnoblin_plugin_host::native::NativeLoader;
pub use gnoblin_plugin_host::native::{Copying, LoadError};
pub use gnoblin_plugin_host::reload::{
    BuildFailure, BuildStep, Built, ModuleWatch, ReloadController, ReloadError, ReloadFailure, ReloadRecord,
    ReloadStatus, ReloadTrigger, Reloaded,
};
pub use gnoblin_plugin_host::retire::{RetainedStats, RetirePolicy};

use crate::catalog;
use crate::registry;

pub use crate::memory::{lend_bytes, lend_text};
pub use crate::registry::{GenerationState, OwnedValue, PluginEvent, SignalDelivery};
pub use crate::session::{AttachMode, TreeLinkProvider};

/// One loaded generation of a native plugin, in this core's host.
pub type Module = gnoblin_plugin_host::native::NativeModule<PluginEvent>;

/// The native plugin of this core: a running generation and the reload protocol over it.
pub type NativePlugin = gnoblin_plugin_host::reload::NativePlugin<PluginEvent>;

/// The one loader of the process: it loads native plugin modules into the host this core owns, initialises them with this
/// core's function table, and keeps what it cannot unmap on the bounded retire list.
static LOADER: NativeLoader<PluginEvent> = NativeLoader::new(&registry::HOST, &crate::table::API);

/// Loads a native plugin module into a staged generation and runs its `init`. See [`NativeLoader::load`].
///
/// # Errors
///
/// [`LoadError`]: the retire list is full, the copy or `dlopen` failed, the file is not a plugin, or `init` failed.
pub fn load(path: &Path, copying: Copying, reload_count: u32) -> Result<Module, LoadError> {
    LOADER.load(&PluginRef::default(), path, copying, reload_count)
}

/// Gives the plugin thread a way to reach the compositor's tree: what `tree_attach` opens. Call it on the plugin thread (the thread
/// that loads the plugin) before the plugin attaches. The provider is not `Send`, so a link over a non-`Send` handle is welcome; the
/// in-process compositor edge provides one over its tree queue, and the tests one over the fake compositor.
pub fn set_tree_link_provider(provider: Box<dyn TreeLinkProvider>) {
    crate::session::with(|session| session.set_provider(provider));
}

/// Gives the plugin thread a way to reach the compositor's verbs (`call` and `subscribe` of the table): what opens the first time a
/// plugin calls a verb or subscribes to a signal of the `gnoblin` namespace. Call it on the plugin thread, as
/// [`set_tree_link_provider`]. The in-process compositor edge provides the owner socket ([`crate::verbs::OwnerSocket`]); a test
/// provides a link that answers from a script.
pub fn set_verb_link_provider(provider: Box<dyn crate::verbs::VerbLinkProvider>) {
    crate::session::with(|session| session.set_verb_provider(provider));
}

/// Gives the plugin thread a way to reach the compositor's configuration document: what a plugin commits the
/// settings it wrote through ([`commit_document_changes`]). Call it on the plugin thread, as [`set_tree_link_provider`]. The in-process
/// compositor edge provides the owner socket ([`crate::verbs::OwnerSocket`]); a test provides a link that records the commits.
pub fn set_document_link_provider(provider: Box<dyn crate::document::DocumentLinkProvider>) {
    crate::document::set_provider(provider);
}

/// Commits to the compositor what the plugin of the generation `ctx` wrote to the settings of the devices and of the compositor since the
/// last call, if it wrote something (see [`crate::document`]). `ctx` is the generation that serves.
/// The plugin host calls it after the start of the plugin and after each turn of its dispatch loop; a plugin calls nothing.
pub fn commit_document_changes(ctx: GnoblinCtx) {
    crate::document::commit_changes(ctx);
}

/// Gives the plugin thread a way to reach the compositor's dialog slot: what opens the first time a plugin wants to observe the
/// compositor's own dialogs (`gnoblin.dialogs`). The in-process compositor edge provides the owner socket
/// ([`crate::slots::OwnerSlots`]); a test provides a link that offers requests from a script. The provider makes the link on the
/// connection's own thread.
pub fn set_slot_link_provider(provider: std::sync::Arc<dyn crate::slots::SlotLinkProvider>) {
    crate::session::with(|session| session.set_slot_provider(provider));
}

/// Sets how long a dialog request waits for the plugin's verdict before the slot connection refuses it, and how long a claim stands while no
/// generation observes the slot. The defaults are 150 ms and 10 s. Tests shorten them.
pub fn set_slot_timings(timings: crate::slots::SlotTimings) {
    crate::session::with(|session| session.set_slot_timings(timings));
}

/// Replaces the clock this thread's timers read. Tests give a manual one so that no assertion rests on how fast the machine is.
pub fn set_clock(clock: std::sync::Arc<dyn gnoblin_plugin_host::supervisor::Clock>) {
    crate::session::with(|session| session.set_clock(clock));
}

/// Ends the plugin instance of this thread: the tree is detached and everything that belonged to it is dropped, the events its
/// connections queued and no generation has dispatched among them (the compositor releases a connection's claims by itself). The
/// provider and the clock stay. For a host that restarts its plugin and for tests.
pub fn reset_session() {
    crate::session::with(crate::session::Session::reset);
    // The session joined the threads of its connections when it dropped them, so what they queued is all there is to discard.
    crate::registry::discard_events();
    crate::budget::reset();
    crate::figures::reset();
    crate::document::reset();
    crate::plugin_exports::reset();
    crate::plugin_events::reset();
    crate::plugin_config::reset();
}

/// What the callback budget has seen of `plugin`: the limits, its strikes, whether it is degraded, and what of it ran past its limit
/// last. Its row in `gnoblinctl plugin list` carries the same text. See [`crate::budget`].
pub fn budget_status(plugin: PluginId) -> crate::budget::BudgetStatus {
    crate::budget::status(plugin)
}

/// Replaces the callback budget's limits (the design's are 2 s for a callback and 5 s for an `init`): for the tests and the scenario
/// driver, which want a budget that a test can pass in milliseconds. A session always has the design's.
pub fn set_budget_limits(limits: crate::budget::BudgetLimits) {
    crate::budget::set_limits(limits);
}

/// Opens an active generation of this thread's plugin instance, for a host that has no module to load: the tests that drive a plugin
/// over this core and the std library. `label` names it in the log.
///
/// # Errors
///
/// The generation could not be activated.
pub fn open_generation(label: &str) -> Result<GnoblinCtx, String> {
    let ctx = crate::registry::new_context(label, 0);
    crate::registry::activate(ctx)?;
    Ok(ctx)
}

/// Opens a generation that is only staged, as the loader does for a reload while the old one still serves: its claims are kept and sent
/// when [`take_over`] makes it the active one. `label` names it in the log.
pub fn stage_generation(label: &str) -> GnoblinCtx {
    crate::registry::new_context(label, 1)
}

/// A staged generation takes over from the active one: the claims of the old generation are released and the new one's go out behind
/// them in the same transaction. A reload ends the old generation's code with [`end_generation`] before this and closes it with
/// [`close_generation`] after.
///
/// # Errors
///
/// The generation is not staged.
pub fn take_over(ctx: GnoblinCtx) -> Result<(), String> {
    crate::registry::activate(ctx)
}

/// Ends a generation [`open_generation`] made: its shutdown hooks run and everything it registered is removed. Returns how many
/// registrations were removed.
pub fn close_generation(ctx: GnoblinCtx) -> usize {
    crate::registry::run_shutdown_hooks(ctx);
    crate::registry::finish_retire(ctx)
}

/// Ends a generation's code without removing what it registered: its shutdown hooks run (once; a later [`close_generation`] does not
/// run them again). A reload's commit does this before the staged generation takes over, as the loader does.
pub fn end_generation(ctx: GnoblinCtx) {
    crate::registry::run_shutdown_hooks(ctx);
}

/// Throws away a generation that never took over, as a failed or abandoned reload does (`NativeModule::abandon`): none of its
/// shutdown hooks run, everything it registered is removed (each release runs, so a library hears of it through what it registered),
/// what it staged is dropped, and every later call from it is refused. Returns how many registrations were removed; abandoning twice
/// does nothing the second time. For hosts that stage generations of their own, as [`stage_generation`] makes them.
pub fn abandon_generation(ctx: GnoblinCtx) -> usize {
    crate::registry::finish_retire(ctx)
}

/// How many module libraries are still mapped after retirement, abandonment or a failed load.
pub fn retired_libraries() -> usize {
    LOADER.retained_libraries()
}

/// The numbers `gnoblinctl plugin list` shows about retention: the count, the mapped size, what was unmapped and the limit.
pub fn retained_stats() -> RetainedStats {
    LOADER.retained_stats()
}

/// The retention policy in force (default: refuse a load while 32 libraries are still mapped).
pub fn retire_policy() -> RetirePolicy {
    LOADER.retire_list().policy()
}

/// Replaces the retention policy. A load is refused once `max_retained` libraries are still mapped.
pub fn set_retire_policy(policy: RetirePolicy) {
    LOADER.retire_list().set_policy(policy);
}

/// Unmaps the retired libraries that nothing can reach (see [`NativeLoader::sweep`]). The plugin host thread calls it when
/// [`next_library_sweep`] says a library that a thread was inside is due for another look, and a stop, a reload or a load calls
/// it by itself.
pub fn sweep_libraries_due() {
    LOADER.sweep_due();
}

/// Unmaps what can be unmapped now, whatever the timer says: for a test and the scenario driver.
pub fn sweep_libraries() {
    LOADER.sweep();
}

/// How long until a retired library that a thread was inside is looked at again; `None` when none waits.
pub fn next_library_sweep() -> Option<std::time::Duration> {
    LOADER.next_sweep()
}

/// The function table this core hands to plugins.
pub fn api() -> &'static GnoblinApi {
    &crate::table::API
}

/// A hash of the schema catalog this core was built with.
pub fn catalog_hash() -> u64 {
    catalog::CATALOG_HASH
}

/// Queues a signal for the plugin, by catalog class and signal id. Any thread; wakes the plugin's dispatch loop.
pub fn publish(delivery: SignalDelivery) {
    registry::publish(delivery);
}

/// Queues a signal for the plugin by name (`("lock", "requested")`), for a caller that has no ids.
///
/// # Errors
///
/// The class or signal is not in the catalog.
pub fn publish_named(class: &str, signal: &str, node: u64, values: Vec<OwnedValue>) -> Result<(), String> {
    let class_id = catalog::class_id(class).ok_or_else(|| format!("no class `{class}` in the catalog"))?;
    let signal_id =
        catalog::signal_id(class_id, signal).ok_or_else(|| format!("class `{class}` has no signal `{signal}`"))?;
    publish(SignalDelivery {
        class: class_id,
        signal: signal_id,
        node,
        values,
    });
    Ok(())
}

/// How many published signals no `dispatch` has taken yet.
pub fn queued_events() -> usize {
    registry::queued_events()
}

/// The plugins that asked to exit, each with its code, in the order they asked: the host stops each of them and no other.
static EXIT_REQUESTS: Mutex<Vec<(PluginId, i32)>> = Mutex::new(Vec::new());

/// The reload controller of plugin 0: the plugin of a host that runs one (the test driver, `--role check`) and of the contexts the core
/// makes for itself. Clones share it. See [`ReloadController`].
pub fn reload_controller() -> ReloadController {
    plugin_controller(0)
}

/// The reload controller of plugin `plugin`: what its `request_reload`, its file watcher and a `config.kdl` change go through.
/// One per plugin, made on first use; clones share it.
pub fn plugin_controller(plugin: PluginId) -> ReloadController {
    static CONTROLLERS: LazyLock<Mutex<std::collections::HashMap<PluginId, ReloadController>>> =
        LazyLock::new(Default::default);
    CONTROLLERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(plugin)
        .or_insert_with(|| {
            let controller = ReloadController::new();
            // The host thread sleeps until something wakes it, so a request from a watcher or the compositor says so.
            controller.set_waker(crate::wake::poke);
            controller
        })
        .clone()
}

/// The reload request of plugin 0 nobody has served yet, once: what asked for it. The host reloads between dispatches
/// ([`NativePlugin::serve_requests`] does both).
pub fn take_reload_request() -> Option<ReloadTrigger> {
    reload_controller().take_request()
}

/// The native plugin `plugin`, which loads `path` into this core's host and reloads through the plugin's own controller: the host thread's
/// handle on its running generation. Call [`NativePlugin::start`] on the host thread, after [`set_tree_link_provider`], and
/// [`NativePlugin::serve_requests`] between dispatches.
pub fn native_plugin(plugin: PluginRef, path: impl Into<std::path::PathBuf>) -> NativePlugin {
    let controller = plugin_controller(plugin.id);
    NativePlugin::new(&LOADER, plugin, path, controller)
}

/// Delivery order across plugins: the generations of the plugins in `order` are served in that order, then registration order. The
/// same order decides which plugin holds an export two of them claim: the earlier one.
pub fn set_plugin_order(order: &[PluginId]) {
    registry::HOST.set_order(order);
    crate::plugin_exports::set_order(order);
    crate::hooks::set_order(order);
}

/// The plugins that asked to exit since the last call, each with the code it asked for, in the order they asked.
pub fn take_exit_requests() -> Vec<(PluginId, i32)> {
    std::mem::take(&mut *EXIT_REQUESTS.lock().unwrap_or_else(PoisonError::into_inner))
}

/// `request_reload`.
pub(crate) fn request_reload(ctx: GnoblinCtx) -> i32 {
    if let Err(code) = check_live(ctx, "request_reload") {
        return code;
    }
    let plugin = registry::generation_of(ctx).and_then(registry::plugin_of).unwrap_or(0);
    plugin_controller(plugin).request(ReloadTrigger::Plugin);
    gnoblin_core_abi::E_OK
}

/// `request_exit`: the plugin of `ctx` asks to stop. The host stops that plugin only, between dispatches.
pub(crate) fn request_exit(ctx: GnoblinCtx, code: i32) -> i32 {
    if let Err(rc) = check_live(ctx, "request_exit") {
        return rc;
    }
    let plugin = registry::generation_of(ctx).and_then(registry::plugin_of).unwrap_or(0);
    EXIT_REQUESTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((plugin, code));
    gnoblin_core_abi::E_OK
}

/// Gives the plugin thread where its reports to the guardian go: `report_config` and `report_config_rejected` of the table, and the
/// host's own `ready`. Call it on the plugin thread, as [`set_tree_link_provider`]. A plugin run with no guardian to tell reports
/// nothing.
pub fn set_reports(reports: std::sync::Arc<dyn PluginReports>) {
    crate::session::with(|session| session.set_reports(reports));
}

/// The configuration revision the plugin of this thread reported accepted (`report_config`), if it reported one. A plugin that has no
/// configuration document of its own reports none.
pub fn reported_revision() -> Option<u64> {
    crate::session::with(|session| session.reported_revision())
}

/// `report_config`: the plugin committed `document` as configuration `revision`, and the guardian is told.
pub(crate) fn report_config(ctx: GnoblinCtx, revision: u64, document: &[u8]) -> i32 {
    if let Err(code) = check_live(ctx, "report_config") {
        return code;
    }
    // The report is written after the borrow of the session ends: the sink writes to a descriptor and may call anything.
    let reports = crate::session::with(|session| {
        session.note_reported(revision);
        session.reports()
    });
    if let Some(reports) = reports {
        reports.config_committed(revision, document);
    }
    gnoblin_core_abi::E_OK
}

/// `report_config_rejected`: the plugin refused a configuration revision and the last accepted one stays in force.
pub(crate) fn report_config_rejected(ctx: GnoblinCtx, revision: u64, reason: &str) -> i32 {
    if let Err(code) = check_live(ctx, "report_config_rejected") {
        return code;
    }
    if let Some(reports) = crate::session::with(|session| session.reports()) {
        reports.config_rejected(revision, reason);
    }
    gnoblin_core_abi::E_OK
}

/// A request is only honoured from a generation that has not retired; a retired one is counted as a stale call.
fn check_live(ctx: GnoblinCtx, what: &str) -> Result<(), i32> {
    registry::check_ctx(ctx, what, false).map(|_| ())
}
