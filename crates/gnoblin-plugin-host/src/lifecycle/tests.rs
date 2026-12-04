//! Tests of the lifecycle: a fake native plugin (an entry descriptor of this test's, run without a library behind it), and a
//! recording observer and the entry's functions write what happened, in order, to this thread's event list.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use gnoblin_core_abi::{self as abi, GnoblinApi, GnoblinCtx, GnoblinPluginEntry, GnoblinStr};

use super::Lifecycle;
use crate::generation::{GenerationHost, GenerationId, GenerationState, LifecycleObserver, PluginRef};
use crate::guard::set_error;
use crate::handle::{KIND_CTX, decode};
use crate::native::{ABORTING_TABLE, LoadError, NativeLoader};
use crate::reload::{ReloadController, ReloadError, ReloadTrigger};

/// The step of the next load or reload that says no.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RefusingStep {
    /// The module's `init`.
    Init,
    /// The host's `vet`: the `init` ran past its budget.
    Vet,
}

thread_local! {
    static EVENTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static REFUSE: Cell<Option<RefusingStep>> = const { Cell::new(None) };
}

fn record(event: String) {
    EVENTS.with(|events| events.borrow_mut().push(event));
}

fn take_events() -> Vec<String> {
    EVENTS.with(|events| std::mem::take(&mut *events.borrow_mut()))
}

fn refusing(step: RefusingStep) -> bool {
    REFUSE.get() == Some(step)
}

/// Records every phase the host tells of, and vets as [`REFUSE`] says.
struct Recorder;

impl LifecycleObserver for Recorder {
    fn staged(&self, id: GenerationId) {
        record(format!("staged {id}"));
    }

    fn activated(&self, id: GenerationId, _on_host_thread: bool) {
        record(format!("activated {id}"));
    }

    fn ending(&self, old: GenerationId, successor: Option<GenerationId>) {
        record(format!("ending {old} for {successor:?}"));
    }

    fn retired(&self, id: GenerationId, was: GenerationState, _on_host_thread: bool) {
        record(format!("retired {id} {was:?}"));
    }

    fn vet(&self, id: GenerationId) -> Result<(), String> {
        if refusing(RefusingStep::Vet) {
            record(format!("vet {id} refused"));
            return Err("had an init past its budget".to_owned());
        }
        Ok(())
    }
}

static RECORDER: Recorder = Recorder;
static HOST: GenerationHost<()> = GenerationHost::with_observer(&RECORDER);

fn generation(ctx: GnoblinCtx) -> GenerationId {
    decode(KIND_CTX, ctx).expect("a context the host made")
}

/// The plugin's `init`: registers one shutdown hook, so the test sees when the generation's hooks run.
extern "C" fn init(_api: *const GnoblinApi, ctx: GnoblinCtx) -> i32 {
    let id = generation(ctx);
    record(format!("init {id}"));
    if refusing(RefusingStep::Init) {
        set_error("the plugin refused to start");
        return abi::E_ERR;
    }
    let hook = HOST.register_shutdown(id, Box::new(move || record(format!("hook {id}"))), None);
    assert!(hook.is_ok(), "the staged generation registers its hook");
    abi::E_OK
}

extern "C" fn shutdown(ctx: GnoblinCtx) {
    record(format!("shutdown {}", generation(ctx)));
}

static ENTRY: GnoblinPluginEntry = GnoblinPluginEntry {
    size: size_of::<GnoblinPluginEntry>() as u32,
    abi_major: abi::ABI_MAJOR,
    abi_minor_built: abi::ABI_MINOR,
    flags: 0,
    init,
    shutdown,
    stats: None,
    label: GnoblinStr::borrowed("fake"),
};

static LOADER: LazyLock<NativeLoader<()>> =
    LazyLock::new(|| NativeLoader::new(&HOST, LazyLock::force(&ABORTING_TABLE)).with_fake_entry(&ENTRY));

fn loader() -> &'static NativeLoader<()> {
    LazyLock::force(&LOADER)
}

/// The module file the fake plugin is loaded from: the loader only needs it to exist.
struct ModuleFile {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

impl ModuleFile {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path().join("libfake.so");
        std::fs::write(&path, "fake").expect("the module file");
        Self { _dir: dir, path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

/// The plugin these tests load.
fn fake() -> PluginRef {
    PluginRef::new(1, "fake")
}

/// A lifecycle whose first generation serves, and that generation.
fn started(module: &ModuleFile) -> (Lifecycle<()>, GenerationId) {
    REFUSE.set(None);
    let mut lifecycle = Lifecycle::new(loader(), fake());
    let first = lifecycle.start(module.path()).expect("the first generation starts");
    take_events();
    (lifecycle, first)
}

#[test]
fn a_reload_commits_in_one_order() {
    let module = ModuleFile::new();
    let (mut lifecycle, old) = started(&module);
    let staged = lifecycle.stage(module.path()).expect("staged");
    let new = staged.generation();
    let reloaded = lifecycle.commit(staged).expect("committed");
    assert_eq!((reloaded.generation, reloaded.previous), (new, Some(old)));
    assert_eq!(
        take_events(),
        [
            format!("staged {new}"),
            format!("init {new}"),
            format!("ending {old} for Some({new})"),
            format!("hook {old}"),
            format!("shutdown {old}"),
            format!("activated {new}"),
            format!("retired {old} Active"),
        ],
        "the new generation is staged and initialised before the old one ends, and the old one ends before the new one takes over"
    );
    assert_eq!(lifecycle.current().map(|module| module.generation()), Some(new));

    assert_eq!(
        lifecycle.stop(),
        0,
        "the hook was the generation's one registration and has run"
    );
    assert_eq!(
        take_events(),
        [
            format!("ending {new} for None"),
            format!("hook {new}"),
            format!("shutdown {new}"),
            format!("retired {new} Active"),
        ]
    );
}

#[test]
fn every_refusal_comes_before_the_first_shutdown_hook() {
    let module = ModuleFile::new();
    for refusal in [RefusingStep::Init, RefusingStep::Vet] {
        let (mut lifecycle, old) = started(&module);
        REFUSE.set(Some(refusal));
        let outcome = match lifecycle.stage(module.path()) {
            Ok(staged) => lifecycle.commit(staged),
            Err(error) => Err(lifecycle.failed(module.path(), ReloadError::Load(error))),
        };
        REFUSE.set(None);
        let failure = outcome.expect_err("the reload is refused");
        assert_eq!(failure.running, Some(old), "{refusal:?}: {failure}");
        let events = take_events();
        assert!(
            !events.iter().any(|event| event.contains(&format!("ending {old}"))
                || event.contains(&format!("hook {old}"))
                || event.contains(&format!("shutdown {old}"))),
            "{refusal:?}: the old generation's end never began: {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| event.ends_with(" Staged") && event.starts_with("retired ")),
            "{refusal:?}: the staged generation retired unserved: {events:?}"
        );
        let current = lifecycle.current().expect("the old generation serves on");
        assert_eq!(current.generation(), old, "{refusal:?}");
        assert_eq!(current.state(), GenerationState::Active, "{refusal:?}");
        lifecycle.stop();
        assert!(
            take_events().contains(&format!("hook {old}")),
            "{refusal:?}: the old generation still holds its hook, and runs it when it does end"
        );
    }
}

#[test]
fn an_unconsumed_staged_token_abandons_its_generation_when_dropped() {
    let module = ModuleFile::new();
    let (mut lifecycle, old) = started(&module);
    let staged = lifecycle.stage(module.path()).expect("staged");
    let new = staged.generation();
    take_events();
    drop(staged);
    assert_eq!(
        take_events(),
        [format!("retired {new} Staged")],
        "the host retires it, unserved, and nothing of it runs"
    );
    assert_eq!(HOST.state_of(new), Some(GenerationState::Retired));
    assert_eq!(HOST.registrations_of(new), 0, "its hook was removed without running");
    assert_eq!(lifecycle.current().map(|module| module.generation()), Some(old));
    lifecycle.stop();
}

#[test]
fn an_abandoned_stage_never_ends_and_leaves_the_serving_generation_alone() {
    let module = ModuleFile::new();
    let (mut lifecycle, old) = started(&module);
    let staged = lifecycle.stage(module.path()).expect("staged");
    let new = staged.generation();
    take_events();
    assert_eq!(lifecycle.abandon(staged), 1, "its hook is removed");
    assert_eq!(take_events(), [format!("retired {new} Staged")]);
    assert_eq!(lifecycle.current().map(|module| module.generation()), Some(old));
    lifecycle.stop();
}

#[test]
fn a_failed_start_leaves_nothing_and_a_refused_reload_is_kept_for_the_status() {
    let module = ModuleFile::new();
    REFUSE.set(Some(RefusingStep::Init));
    let mut lifecycle = Lifecycle::new(loader(), fake());
    let error = lifecycle.start(module.path()).expect_err("the plugin refuses to start");
    REFUSE.set(None);
    assert!(matches!(error, LoadError::Init { .. }), "{error}");
    assert!(error.to_string().contains("the plugin refused to start"), "{error}");
    assert!(lifecycle.current().is_none());

    let controller = ReloadController::new();
    let mut plugin = crate::reload::NativePlugin::new(loader(), fake(), module.path(), controller.clone());
    let first = plugin.start().expect("the plugin starts");
    REFUSE.set(Some(RefusingStep::Vet));
    let failure = plugin.reload(ReloadTrigger::Config).expect_err("refused");
    REFUSE.set(None);
    assert!(failure.to_string().contains("had an init past its budget"), "{failure}");
    let status = controller.status();
    assert_eq!((status.generation, status.failures), (Some(first), 1));
    plugin.stop();
    take_events();
}

#[test]
fn two_plugins_each_have_a_chain_and_a_reload_or_failure_of_one_leaves_the_other_alone() {
    let module = ModuleFile::new();
    REFUSE.set(None);
    let mut first = Lifecycle::new(loader(), PluginRef::new(1, "first"));
    let mut second = Lifecycle::new(loader(), PluginRef::new(2, "second"));
    let a = first.start(module.path()).expect("the first plugin starts");
    let b = second.start(module.path()).expect("the second plugin starts");
    assert_eq!(HOST.plugin_of(a), Some(1));
    assert_eq!(HOST.plugin_of(b), Some(2));
    assert_eq!((HOST.registrations_of(a), HOST.registrations_of(b)), (1, 1));
    take_events();

    // The first plugin reloads: its old generation ends and retires; the second plugin's hook is never run and still there.
    let staged = first.stage(module.path()).expect("staged");
    let a2 = staged.generation();
    first.commit(staged).expect("committed");
    assert_eq!(HOST.plugin_of(a2), Some(1), "a reload stays in its plugin's chain");
    assert_eq!(HOST.state_of(a), Some(GenerationState::Retired));
    assert_eq!(HOST.state_of(b), Some(GenerationState::Active));
    assert_eq!(HOST.registrations_of(b), 1);
    assert!(
        take_events().iter().all(|event| !event.ends_with(&format!(" {b}"))),
        "nothing happened to the second plugin's generation"
    );

    // A reload of the second plugin that fails leaves the first one serving, untouched.
    REFUSE.set(Some(RefusingStep::Init));
    assert!(second.stage(module.path()).is_err());
    REFUSE.set(None);
    assert_eq!(HOST.state_of(a2), Some(GenerationState::Active));
    assert_eq!(HOST.registrations_of(a2), 1);
    assert_eq!(second.current().map(|module| module.generation()), Some(b));

    // Stopping one ends only its own generation.
    second.stop();
    assert_eq!(HOST.state_of(b), Some(GenerationState::Retired));
    assert_eq!(HOST.state_of(a2), Some(GenerationState::Active));
    first.stop();
    take_events();
}
