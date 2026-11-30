//! A transition's transaction: begin, stage, commit, abort and roll back, for every way into the library.
//!
//! The C table (`transition_begin`, `transition_commit`, `transition_abort`, and the generated `Transition.run` bracket over them), the
//! object protocol (`Transition.begin`, `commit`, `abort` and `request`) and the library's own policies (the workspace slide, the fade
//! of a closing window) all go through [`begin`], [`commit`], [`abort`] and [`run`], so a transition behaves the same whichever way it
//! was asked for:
//!
//! - [`begin`] refuses a call made while the generation already stages one, checks the options, keeps what the library holds that the
//!   staged changes may move (the styles, the workspaces' layouts, gaps and names, the displays) with the shell's `rollback` when it
//!   gave one, and opens the generation's stage;
//! - [`commit`] runs the library's passes against the staged state, ends staging and sends what was held as timed writes. A layout
//!   that fails, or a write the host refuses, fails the transition: nothing staged is sent, and it is rolled back;
//! - [`abort`] drops what was staged and rolls back.
//!
//! Rolling back puts back the library's own state first and then calls the shell's `rollback`. The TypeScript engine took the same two
//! things around its callback (`data/js/gnoblin-std/host/rollback.ts`): a snapshot of the workspaces and the styles, put back when the
//! callback or the commit threw.
//!
//! The stage belongs to the generation: each `Std` holds its [`TransitionStage`], and a write is staged into the stage of the
//! generation whose handle made it ([`staged`], [`stage_or_release`]). Two generations open during a reload never capture each other's
//! writes, and a generation that retires with a stage open has it closed and its library state put back ([`retired`]).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gnoblin_core::host::{ErrorKind, Host, LogLevel, WriteStage};
use gnoblin_core::private::ctx_of;
use gnoblin_object::{Callable, ErrorCode};
use gnoblin_std_abi as abi;

use super::easing::Easing;
use super::staging::{self, Prop, Staged};
use crate::displays::DisplaysSnapshot;
use crate::error::{Fail, Res};
use crate::state::{self, Id, Std};
use crate::style::cascade::StyleSnapshot;
use crate::turn::schedule;
use crate::workspace::WorkspaceSnapshot;

/// The member a refusal of a transition's options or of a nested call names.
pub(crate) const SITE: &str = "gnoblin.requestTransition";

/// The options `transition_options` declares (`crates/gnoblin-std-abi/schema/transition.toml`): what a transition that is given none
/// of them plays with.
pub(crate) const DEFAULT_DURATION_MS: f64 = 250.0;
pub(crate) const DEFAULT_EASING: u32 = abi::STD_EASING_EASE_OUT;
pub(crate) const DEFAULT_DELAY_MS: f64 = 0.0;
pub(crate) const DEFAULT_AUTOPLAY: bool = true;

/// The options of a transition that plays over `duration_ms` milliseconds along `easing`, with the declared defaults for the rest.
pub(crate) fn options(duration_ms: f64, easing: u32) -> abi::GnoblinStdTransitionOptions {
    abi::GnoblinStdTransitionOptions {
        size: size_of::<abi::GnoblinStdTransitionOptions>() as u32,
        autoplay: u32::from(DEFAULT_AUTOPLAY),
        easing,
        reserved: 0,
        duration_ms,
        delay_ms: DEFAULT_DELAY_MS,
    }
}

/// The checked options of a transition.
#[derive(Clone, Debug)]
pub(crate) struct Options {
    pub(crate) duration_ms: f64,
    pub(crate) delay_ms: f64,
    pub(crate) samples: Vec<f64>,
    pub(crate) autoplay: bool,
}

impl Options {
    /// Checks the caller's options as `checkOptions` does: a finite duration and delay of at least 0, a known easing. `site` names the
    /// call in the error (`gnoblin.requestTransition`), as the path of the member it was about.
    pub(crate) fn check(raw: &abi::GnoblinStdTransitionOptions, site: &str) -> Res<Options> {
        if !raw.duration_ms.is_finite() || raw.duration_ms < 0.0 {
            return Err(Fail::type_error(format!(
                "{site}: duration must be a finite number of milliseconds of at least 0"
            )));
        }
        if !raw.delay_ms.is_finite() || raw.delay_ms < 0.0 {
            return Err(Fail::type_error(format!(
                "{site}: delay must be a finite number of milliseconds of at least 0"
            )));
        }
        let easing = Easing::from_abi(raw.easing).ok_or_else(|| {
            Fail::type_error(format!(
                "{site}: easing must be one of linear, ease, ease-in, ease-out, ease-in-out"
            ))
        })?;
        Ok(Options {
            duration_ms: raw.duration_ms,
            delay_ms: raw.delay_ms,
            samples: easing.samples(),
            autoplay: raw.autoplay != 0,
        })
    }
}

/// What a transaction that does not commit puts back (the callback failed, the commit was refused, or it was aborted).
struct Undo {
    /// The shell's own rollback, called after the library has put back its own state and before the failing call answers.
    rollback: Option<Rc<dyn Callable>>,
    /// The styles as they were when staging began.
    styles: StyleSnapshot,
    /// The workspaces' layouts, gaps and names as they were when staging began.
    workspaces: WorkspaceSnapshot,
    /// What the displays and their viewports held when staging began.
    displays: DisplaysSnapshot,
}

/// A transaction that is open: what it was begun with and what it holds.
struct OpenTransaction {
    options: Options,
    /// The staged writes, in the order the properties were first written.
    writes: Vec<Staged>,
    undo: Undo,
    /// The core's write stage: the writes of the core's object setters (`client.opacity = 0.5`) are held with the others. None on a
    /// core built before it, whose setters send every write at once.
    hook: Option<WriteStage>,
}

thread_local! {
    /// How many stages are open on this thread: a read or a write of a generation with none skips the lookup of its stage.
    static OPEN_STAGES: Cell<usize> = const { Cell::new(0) };
}

/// One generation's transaction, when one is open, and the plain writes its engine has not looked at yet. Its `Std` holds it beside the
/// state: a pass reads and writes through it while the state is borrowed.
#[derive(Default)]
pub(crate) struct TransitionStage {
    open: RefCell<Option<OpenTransaction>>,
    released: RefCell<Vec<(u64, String)>>,
}

impl std::fmt::Debug for TransitionStage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TransitionStage")
            .field("open", &self.is_open())
            .finish_non_exhaustive()
    }
}

impl Drop for TransitionStage {
    fn drop(&mut self) {
        if self.open.get_mut().is_some() {
            OPEN_STAGES.with(|count| count.set(count.get() - 1));
        }
    }
}

impl TransitionStage {
    /// Whether a transition is being staged.
    pub(crate) fn is_open(&self) -> bool {
        self.open.borrow().is_some()
    }

    /// The staged value of `key` of `node`, if there is one.
    pub(crate) fn peek(&self, node: u64, key: &str) -> Option<Prop> {
        self.open
            .borrow()
            .as_ref()?
            .writes
            .iter()
            .find(|staged| staged.node == node && staged.key == key)
            .map(|staged| staged.value.clone())
    }

    /// Keeps a write while a transition is being staged (true): a second write of the same property replaces the first where it stands.
    pub(crate) fn keep(&self, entry: Staged) -> bool {
        let mut open = self.open.borrow_mut();
        let Some(open) = open.as_mut() else {
            return false;
        };
        match open
            .writes
            .iter_mut()
            .find(|staged| staged.node == entry.node && staged.key == entry.key)
        {
            Some(held) => *held = entry,
            None => open.writes.push(entry),
        }
        true
    }

    /// A plain write: held while a transition is being staged (true), else the caller makes it (false).
    pub(crate) fn capture(&self, node: u64, key: &str, value: &Prop) -> bool {
        self.keep(Staged {
            node,
            key: key.to_owned(),
            value: value.clone(),
            curve: None,
        })
    }

    /// A plain write of `key` of `node` was made outside staging: a transition that owns it lets it go when the engine next looks.
    pub(crate) fn release(&self, node: u64, key: &str) {
        self.released.borrow_mut().push((node, key.to_owned()));
    }

    /// The plain writes made since the last call.
    pub(crate) fn take_released(&self) -> Vec<(u64, String)> {
        std::mem::take(&mut *self.released.borrow_mut())
    }

    fn open_with(&self, open: OpenTransaction) {
        *self.open.borrow_mut() = Some(open);
        OPEN_STAGES.with(|count| count.set(count.get() + 1));
    }

    fn take(&self) -> Option<OpenTransaction> {
        let open = self.open.borrow_mut().take();
        if open.is_some() {
            OPEN_STAGES.with(|count| count.set(count.get() - 1));
        }
        open
    }
}

/// The generation whose handle `g` is, while it has a stage open.
fn staging_std(g: &Host) -> Option<Rc<Std>> {
    if OPEN_STAGES.with(Cell::get) == 0 {
        return None;
    }
    state::find(ctx_of(g)).filter(|std| std.stage.is_open())
}

/// The value `key` of `node` has in the transition `g`'s generation is staging, if it has staged one.
pub(crate) fn staged(g: &Host, node: u64, key: &str) -> Option<Prop> {
    staging_std(g)?.stage.peek(node, key)
}

/// A write of the library's own through `g`: held when `g`'s generation is staging a transition (true); else a transition of that
/// generation that played the property lets it go, and the caller makes the write (false).
pub(crate) fn stage_or_release(g: &Host, node: u64, key: &str, value: &Prop) -> bool {
    let Some(std) = state::find(ctx_of(g)) else {
        return false;
    };
    if std.stage.capture(node, key, value) {
        return true;
    }
    std.stage.release(node, key);
    false
}

/// The core's write stage for `g`'s generation: a write an object's setter makes (a window's `opacity`) is staged when
/// `staging::check` accepts it, and a read of it sees the staged value. What the check refuses goes on as a plain write, as it does
/// without a stage. A core without the write stage leaves those writes plain.
fn write_stage(g: &Host) -> Option<WriteStage> {
    let (held, read) = (g.clone(), g.clone());
    let staged_writes = g.stage_writes(
        move |node, key, value| {
            let Some(prop) = Prop::from_value(value) else {
                return false;
            };
            staging::check(&held, node.0, key, &prop, false).is_ok()
                && staging_std(&held).is_some_and(|std| std.stage.capture(node.0, key, &prop))
        },
        move |node, key| staged(&read, node.0, key).map(|prop| prop.to_value()),
    );
    match staged_writes {
        Ok(stage) => Some(stage),
        Err(error) if error.kind() == ErrorKind::Unsupported => None,
        Err(error) => {
            g.log_at(
                LogLevel::Warn,
                &format!("gnoblin-std: a transition could not stage the writes of the core's objects: {error}"),
            );
            None
        }
    }
}

/// The refusal of a transition begun while the generation stages one.
fn nested() -> Fail {
    Fail::busy(format!(
        "{SITE}: was called inside a requestTransition callback; stage every change in the outer callback instead"
    ))
    .with_code(ErrorCode::InvalidState)
}

/// Starts staging a transition of `std`'s generation: its writes are held, and what the library holds that they may change is kept to
/// put back, with the shell's `rollback` when it gave one.
pub(crate) fn begin(
    std: &Rc<Std>,
    raw: &abi::GnoblinStdTransitionOptions,
    rollback: Option<Rc<dyn Callable>>,
) -> Res<()> {
    if std.stage.is_open() {
        return Err(nested());
    }
    let options = Options::check(raw, SITE)?;
    let (undo, g) = {
        let st = std.st.borrow();
        let undo = Undo {
            rollback,
            styles: st.styles.snapshot(),
            workspaces: st.snapshot_workspaces(),
            displays: st.snapshot_displays_value(),
        };
        (undo, st.g.clone())
    };
    let hook = write_stage(&g);
    std.stage.open_with(OpenTransaction {
        options,
        writes: Vec::new(),
        undo,
        hook,
    });
    std.st.borrow_mut().sync_observer();
    Ok(())
}

/// Ends staging: the core's write stage goes first, so nothing offered from here on is kept, and the engine's observer of the writes
/// comes back when a transition still plays.
fn close(std: &Rc<Std>) -> Option<(Options, Vec<Staged>, Undo)> {
    let OpenTransaction {
        options,
        writes,
        undo,
        hook,
    } = std.stage.take()?;
    drop(hook);
    std.st.borrow_mut().sync_observer();
    Some((options, writes, undo))
}

/// Ends staging and starts the transition the staged writes make: the layout and style passes run against the staged state, so their
/// writes are staged with the callback's, and what was held goes to the compositor as timed writes. A transition that fails is rolled
/// back.
pub(crate) fn commit(std: &Rc<Std>) -> Res<Id> {
    if !std.stage.is_open() {
        return Err(
            Fail::stale("no transition is being staged: call `transition_begin` first")
                .with_code(ErrorCode::InvalidState),
        );
    }
    std.st.borrow_mut().compute_failed = None;
    crate::turn::settle(std);
    // A listener the passes told may have aborted it.
    let Some((options, writes, undo)) = close(std) else {
        return Err(Fail::stale("no transition is being staged").with_code(ErrorCode::InvalidState));
    };
    let failed = std.st.borrow_mut().compute_failed.take();
    let result = match failed {
        // A layout that fails fails the transition. The shell's layout says it itself (`ShellLayout::compute`); a native one gives
        // its own words.
        Some(message) if message.starts_with("the layout's compute failed") => {
            Err(Fail::refused(ErrorCode::Internal, message))
        }
        Some(message) => Err(Fail::refused(
            ErrorCode::Internal,
            format!("the layout's compute failed: {message}"),
        )),
        None => std.st.borrow_mut().transition_commit(writes, &options),
    };
    match result {
        Ok(id) => {
            schedule(std);
            // A transition that committed has nothing to put back: what it kept is let go, outside every borrow (a layout it held may
            // be the last reference, and dropping it runs the shell's `drop_user`).
            drop(undo);
            Ok(id)
        }
        Err(fail) => {
            roll_back(std, undo);
            Err(fail)
        }
    }
}

/// Ends staging, drops what was staged and rolls back. Nothing happens when no transition is being staged.
pub(crate) fn abort(std: &Rc<Std>) {
    if let Some((_, _, undo)) = close(std) {
        roll_back(std, undo);
    }
}

/// Begins a transition, runs `body` and commits what it staged, or aborts when `body` fails: the object protocol's `request` and the
/// library's own transitions.
pub(crate) fn run<E: From<Fail>>(
    std: &Rc<Std>,
    raw: &abi::GnoblinStdTransitionOptions,
    rollback: Option<Rc<dyn Callable>>,
    body: impl FnOnce() -> Result<(), E>,
) -> Result<Id, E> {
    begin(std, raw, rollback)?;
    match body() {
        Ok(()) => commit(std).map_err(E::from),
        Err(fail) => {
            abort(std);
            Err(fail)
        }
    }
}

/// The generation retires: a transition it left staging is closed, and the library's state is put back before it is handed on. The
/// shell's rollback is not called; its generation is ending.
pub(crate) fn retired(std: &Rc<Std>) {
    if let Some((_, _, undo)) = close(std) {
        let Undo {
            rollback,
            styles,
            workspaces,
            displays,
        } = undo;
        put_back(std, styles, workspaces, displays);
        drop(rollback);
    }
}

/// Puts back the library's own state as a transaction kept it.
fn put_back(std: &Rc<Std>, styles: StyleSnapshot, workspaces: WorkspaceSnapshot, displays: DisplaysSnapshot) {
    let mut st = std.st.borrow_mut();
    st.styles.restore(styles);
    st.restore_workspaces(workspaces);
    st.restore_displays_value(displays, true);
}

/// Puts back what a transaction that does not commit changed: the library's own state first, then the shell's, by its rollback. A
/// rollback that fails is reported and does not stop the failure that called it.
fn roll_back(std: &Rc<Std>, undo: Undo) {
    let Undo {
        rollback,
        styles,
        workspaces,
        displays,
    } = undo;
    put_back(std, styles, workspaces, displays);
    // The layouts a transition's callback gave are dropped outside every borrow: dropping one runs the shell's `drop_user`.
    std.drain();
    schedule(std);
    if let Some(rollback) = rollback
        && let Err(fail) = rollback.call(0, &[])
    {
        std.g().log_at(
            crate::object::failure_level(fail.code),
            &format!("gnoblin-std: a transition's rollback failed: {}", fail.message),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CATALOG: &str = include_str!("../../../gnoblin-std-abi/schema/transition.toml");

    /// The defaults `transition_options` declares, by property: the catalog is what every language's generated options read.
    fn declared() -> Vec<(String, String)> {
        let block = CATALOG
            .split("[[object]]")
            .find(|block| block.contains("name = \"transition_options\""))
            .expect("the catalog declares `transition_options`");
        block
            .split("[[object.property]]")
            .skip(1)
            .map(|property| {
                let value = |field: &str| {
                    property
                        .lines()
                        .find_map(|line| line.trim().strip_prefix(&format!("{field} = ")))
                        .map(|value| value.trim_matches('"').to_owned())
                        .unwrap_or_default()
                };
                (value("name"), value("default"))
            })
            .collect()
    }

    /// The names of the catalog's `easing` enum, in the order of the ABI's numbers.
    fn easings() -> Vec<String> {
        CATALOG
            .split("[[enum]]")
            .find(|block| block.contains("name = \"easing\""))
            .expect("the catalog declares `easing`")
            .lines()
            .skip_while(|line| !line.trim_start().starts_with("values = ["))
            .skip(1)
            .take_while(|line| line.trim() != "]")
            .filter(|line| !line.trim_start().starts_with('#'))
            .map(|line| line.trim().trim_end_matches(',').trim_matches('"').to_owned())
            .collect()
    }

    #[test]
    fn the_defaults_are_the_ones_the_catalog_declares() {
        let easing = easings()[DEFAULT_EASING as usize].clone();
        assert_eq!(
            declared(),
            [
                ("duration".to_owned(), format!("{DEFAULT_DURATION_MS:?}")),
                ("easing".to_owned(), easing),
                ("delay".to_owned(), format!("{DEFAULT_DELAY_MS:?}")),
                ("autoplay".to_owned(), DEFAULT_AUTOPLAY.to_string()),
            ]
        );
    }
}
