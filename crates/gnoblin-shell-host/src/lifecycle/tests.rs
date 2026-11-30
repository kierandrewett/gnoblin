//! Tests of the lifecycle: a fake runtime runs a "script", and a recording observer and the runtime's entry points write what
//! happened, in order, to this thread's event list.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use gnoblin_core_abi::{self as abi, GnoblinApi, GnoblinCtx, GnoblinRuntimeEntry, GnoblinStr};

use super::{Lifecycle, ModuleSource};
use crate::generation::{GenerationHost, GenerationId, GenerationState, LifecycleObserver};
use crate::guard::set_error;
use crate::handle::{KIND_CTX, decode};
use crate::native::{ABORTING_TABLE, LoadError, NativeLoader};
use crate::reload::{ReloadController, ReloadError, ReloadTrigger};
use crate::runtime::LoadedRuntime;

/// The step of the next reload that says no.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RefusingStep {
    /// The runtime's `start`: the script does not evaluate.
    Start,
    /// The host's `vet`: the `init` ran past its budget.
    Vet,
    /// The runtime's `activate`.
    Activate,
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

    fn activated(&self, id: GenerationId, _on_shell_thread: bool) {
        record(format!("activated {id}"));
    }

    fn ending(&self, old: GenerationId, successor: Option<GenerationId>) {
        record(format!("ending {old} for {successor:?}"));
    }

    fn retired(&self, id: GenerationId, was: GenerationState, _on_shell_thread: bool) {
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

/// Stages the script: registers one shutdown hook, so the test sees when the generation's hooks run.
extern "C" fn start(_api: *const GnoblinApi, ctx: GnoblinCtx, _script: GnoblinStr) -> i32 {
    let id = generation(ctx);
    record(format!("start {id}"));
    if refusing(RefusingStep::Start) {
        set_error("the script did not evaluate");
        return abi::E_ERR;
    }
    let hook = HOST.register_shutdown(id, Box::new(move || record(format!("hook {id}"))), None);
    assert!(hook.is_ok(), "the staged generation registers its hook");
    abi::E_OK
}

extern "C" fn shutdown(ctx: GnoblinCtx) {
    record(format!("shutdown {}", generation(ctx)));
}

extern "C" fn activate(ctx: GnoblinCtx) -> i32 {
    let id = generation(ctx);
    if refusing(RefusingStep::Activate) {
        record(format!("activate {id} refused"));
        set_error("the runtime cannot serve it");
        return abi::E_ERR;
    }
    record(format!("activate {id}"));
    abi::E_OK
}

extern "C" fn abandon(ctx: GnoblinCtx) {
    record(format!("abandon {}", generation(ctx)));
}

static ENTRY: GnoblinRuntimeEntry = GnoblinRuntimeEntry {
    size: size_of::<GnoblinRuntimeEntry>() as u32,
    abi_major: abi::ABI_MAJOR,
    abi_minor_built: abi::ABI_MINOR,
    flags: 0,
    name: GnoblinStr::borrowed("fake"),
    extensions: GnoblinStr::borrowed("fake"),
    version: GnoblinStr::borrowed(""),
    start,
    shutdown,
    activate: Some(activate),
    abandon: Some(abandon),
    turn: None,
};

static LOADER: LazyLock<NativeLoader<()>> = LazyLock::new(|| {
    let loader = NativeLoader::new(&HOST, LazyLock::force(&ABORTING_TABLE));
    loader.add_runtime(LoadedRuntime::fake("fake", &ENTRY));
    loader
});

fn loader() -> &'static NativeLoader<()> {
    LazyLock::force(&LOADER)
}

/// A script file the fake runtime runs: the loader only needs it to exist.
struct ScriptFile {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

impl ScriptFile {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path().join("shell.fake");
        std::fs::write(&path, "fake").expect("the script");
        Self { _dir: dir, path }
    }

    fn source(&self) -> ModuleSource {
        ModuleSource::new(&self.path).with_language("fake")
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

/// A lifecycle whose first generation serves, and that generation.
fn started(script: &ScriptFile) -> (Lifecycle<()>, GenerationId) {
    REFUSE.set(None);
    let mut lifecycle = Lifecycle::new(loader());
    let first = lifecycle.start(&script.source()).expect("the first generation starts");
    take_events();
    (lifecycle, first)
}

#[test]
fn a_reload_commits_in_one_order() {
    let script = ScriptFile::new();
    let (mut lifecycle, old) = started(&script);
    let staged = lifecycle.stage(&script.source()).expect("staged");
    let new = staged.generation();
    let reloaded = lifecycle.commit(staged).expect("committed");
    assert_eq!((reloaded.generation, reloaded.previous), (new, Some(old)));
    assert_eq!(
        take_events(),
        [
            format!("staged {new}"),
            format!("start {new}"),
            format!("activate {new}"),
            format!("ending {old} for Some({new})"),
            format!("hook {old}"),
            format!("shutdown {old}"),
            format!("activated {new}"),
            format!("retired {old} Active"),
        ],
        "the runtime serves the new generation before the old one ends, and the old one ends before the new one takes over"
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
    let script = ScriptFile::new();
    for refusal in [RefusingStep::Start, RefusingStep::Vet, RefusingStep::Activate] {
        let (mut lifecycle, old) = started(&script);
        REFUSE.set(Some(refusal));
        let outcome = match lifecycle.stage(&script.source()) {
            Ok(staged) => lifecycle.commit(staged),
            Err(error) => Err(lifecycle.failed(script.path(), ReloadError::Load(error))),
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
    let script = ScriptFile::new();
    let (mut lifecycle, old) = started(&script);
    let staged = lifecycle.stage(&script.source()).expect("staged");
    let new = staged.generation();
    take_events();
    drop(staged);
    assert_eq!(
        take_events(),
        [format!("abandon {new}"), format!("retired {new} Staged")],
        "the runtime throws it away and the host retires it, unserved"
    );
    assert_eq!(HOST.state_of(new), Some(GenerationState::Retired));
    assert_eq!(HOST.registrations_of(new), 0, "its hook was removed without running");
    assert_eq!(lifecycle.current().map(|module| module.generation()), Some(old));
    lifecycle.stop();
}

#[test]
fn an_abandoned_stage_never_ends_and_leaves_the_serving_generation_alone() {
    let script = ScriptFile::new();
    let (mut lifecycle, old) = started(&script);
    let staged = lifecycle.stage(&script.source()).expect("staged");
    let new = staged.generation();
    take_events();
    assert_eq!(lifecycle.abandon(staged), 1, "its hook is removed");
    assert_eq!(
        take_events(),
        [format!("abandon {new}"), format!("retired {new} Staged")]
    );
    assert_eq!(lifecycle.current().map(|module| module.generation()), Some(old));
    lifecycle.stop();
}

#[test]
fn a_failed_start_leaves_nothing_and_a_refused_reload_is_kept_for_the_status() {
    let script = ScriptFile::new();
    REFUSE.set(Some(RefusingStep::Start));
    let mut lifecycle = Lifecycle::new(loader());
    let error = lifecycle
        .start(&script.source())
        .expect_err("the script does not evaluate");
    REFUSE.set(None);
    assert!(matches!(error, LoadError::Init { .. }), "{error}");
    assert!(error.to_string().contains("the script did not evaluate"), "{error}");
    assert!(lifecycle.current().is_none());

    let controller = ReloadController::new();
    let mut shell = crate::reload::NativeShell::new(loader(), script.path(), controller.clone()).with_language("fake");
    let first = shell.start().expect("the shell starts");
    REFUSE.set(Some(RefusingStep::Activate));
    let failure = shell.reload(ReloadTrigger::User).expect_err("refused");
    REFUSE.set(None);
    assert!(failure.to_string().contains("the runtime cannot serve it"), "{failure}");
    let status = controller.status();
    assert_eq!((status.generation, status.failures), (Some(first), 1));
    shell.stop();
    take_events();
}
