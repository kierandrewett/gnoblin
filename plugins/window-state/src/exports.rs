//! The functions the plugin exports, which a `call` shortcut in `config.kdl` or `gnoblinctl plugin call` runs on the window that
//! has the keyboard. Each answers in a word what it did; with no window holding the keyboard it does nothing and says so.
//!
//! - `window-state::close`: asks the window to close.
//! - `window-state::maximise`, `window-state::fullscreen`, `window-state::keep-above`, `window-state::sticky`: each turns its
//!   state on, or off when the window has it.
//! - `window-state::minimise`: hides the window (Super+Shift+H brings it back).
//! - `window-state::snap ZONE`: tiles the window to a part of its output's work area (see [`ZONES`]).
//! - `window-state::restore`: leaves fullscreen, else maximised, else the snap.
//! - `window-state::centre`: floats the window in the middle of its output's work area, at its size.
//!
//! A sticky window goes with its output: when the output shows another workspace, the window moves to it. The plugin is the one
//! that holds which windows are sticky: `window-state::sticky-rule WINDOW true|false` takes a rule's word for the window with the id
//! `WINDOW` (`window-rules` calls it for its `sticky`), and the user's choice with `window-state::sticky` wins over that word.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{ClientState, LayoutRect, SnapZone, WindowState, Workspace, Workspaces};
use gnoblin::{Client, Fail, Gnoblin, LogLevel, Val};

/// The answer of an export with no window holding the keyboard.
const NO_WINDOW: &str = "no window has the keyboard";

/// The words `window-state::snap` takes, the snap zone of each, and how it answers.
const ZONES: [(&str, SnapZone, &str); 9] = [
    ("left", SnapZone::Left, "snapped to the left half"),
    ("right", SnapZone::Right, "snapped to the right half"),
    ("top", SnapZone::TopHalf, "snapped to the top half"),
    ("bottom", SnapZone::BottomHalf, "snapped to the bottom half"),
    ("top-left", SnapZone::TopLeft, "snapped to the top-left quarter"),
    ("top-right", SnapZone::TopRight, "snapped to the top-right quarter"),
    (
        "bottom-left",
        SnapZone::BottomLeft,
        "snapped to the bottom-left quarter",
    ),
    (
        "bottom-right",
        SnapZone::BottomRight,
        "snapped to the bottom-right quarter",
    ),
    ("full", SnapZone::Top, "snapped to the whole work area"),
];

/// One window that is sticky, or that a rule or the user said something of.
struct StickyWindow {
    /// The id of the output it goes with.
    output: String,
    /// A rule's word (`window-state::sticky-rule`).
    rule: bool,
    /// The user's choice (`window-state::sticky`), which wins over the rule's word.
    choice: Option<bool>,
}

impl StickyWindow {
    fn new(output: String) -> Self {
        Self {
            output,
            rule: false,
            choice: None,
        }
    }

    /// Whether the window is sticky now.
    fn sticky(&self) -> bool {
        self.choice.unwrap_or(self.rule)
    }
}

/// What the sticky functions keep.
#[derive(Default)]
struct Sticky {
    /// The windows by id.
    windows: HashMap<String, StickyWindow>,
    /// The ids of the workspaces whose `shown` this generation hears.
    watched: HashSet<String>,
}

/// The sticky windows. Not a thread-local: an export runs on the plugin thread and a workspace's `shown` on the library's.
static STICKY: LazyLock<Mutex<Sticky>> = LazyLock::new(Mutex::default);

/// [`STICKY`], locked.
fn sticky_state() -> MutexGuard<'static, Sticky> {
    STICKY.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Registers every export and starts moving sticky windows with their output's workspace. What an earlier generation heard ended
/// with it; the windows it kept sticky stay sticky.
pub(crate) fn start(g: &Gnoblin) -> gnoblin::Result<()> {
    sticky_state().watched.clear();
    for export in [
        close,
        maximise,
        fullscreen,
        minimise,
        keep_above,
        sticky,
        sticky_rule,
        snap,
        restore,
        centre,
    ] {
        g.export(export)?;
    }
    let workspaces = Workspaces::get(&g.objects()?.std()?)?;
    watch_all(&workspaces)?;
    workspaces
        .on_added(|g, workspace| {
            if let Err(error) = watch(&workspace) {
                g.host().log_at(LogLevel::Warn, &format!("window-state: {error}"));
            }
        })?
        .keep();
    Ok(())
}

/// Hears every workspace of the list that is not heard yet.
fn watch_all(workspaces: &Workspaces) -> gnoblin::Result<()> {
    for workspace in workspaces.list()? {
        watch(&workspace)?;
    }
    Ok(())
}

/// Moves the sticky windows of an output to `workspace` each time that output shows it. A workspace heard already is left.
fn watch(workspace: &Workspace) -> gnoblin::Result<()> {
    let id = workspace.id()?;
    if !sticky_state().watched.insert(id) {
        return Ok(());
    }
    let shown = workspace.clone();
    workspace
        .on_shown(move |g, output| {
            if let Err(error) = bring_sticky(g, &shown, output) {
                g.host().log_at(LogLevel::Warn, &format!("window-state: {error}"));
            }
        })?
        .keep();
    Ok(())
}

/// Moves the sticky windows of the output `output` to `workspace`, which it shows now. A sticky window goes with the output that
/// shows it, else with the one it went with last. A window that is gone is forgotten.
fn bring_sticky(g: &Gnoblin, workspace: &Workspace, output: u64) -> gnoblin::Result<()> {
    let output = output.to_string();
    let windows: Vec<(String, String)> = sticky_state()
        .windows
        .iter()
        .filter(|(_, window)| window.sticky())
        .map(|(id, window)| (id.clone(), window.output.clone()))
        .collect();
    let clients = g.clients()?;
    for (id, went_with) in windows {
        let Some(client) = clients.get_by_id(&id)?.filter(|client| client.alive().unwrap_or(false)) else {
            sticky_state().windows.remove(&id);
            continue;
        };
        let on = output_of(&client)?.unwrap_or(went_with);
        if on == output && client.move_to_workspace(workspace)? {
            g.host().log_at(
                LogLevel::Debug,
                &format!(
                    "window-state: the sticky window {id} goes to the workspace {}",
                    workspace.id()?
                ),
            );
        }
        if let Some(window) = sticky_state().windows.get_mut(&id) {
            window.output = on;
        }
    }
    Ok(())
}

/// The id of the output that shows `client`, if one does.
fn output_of(client: &Client) -> gnoblin::Result<Option<String>> {
    client.output()?.map(|output| output.id()).transpose()
}

/// Refuses arguments for an export that takes none.
fn no_arguments(name: &str, args: &[Val]) -> gnoblin::Result<()> {
    if args.is_empty() {
        Ok(())
    } else {
        Err(Fail::err(format!(
            "{name} takes no arguments; it was given {}",
            args.len()
        )))
    }
}

/// Runs `act` on the window that has the keyboard and answers its words, or answers that there is none.
fn on_focused(g: &Gnoblin, act: impl FnOnce(&Client) -> gnoblin::Result<&'static str>) -> gnoblin::Result<Val> {
    let answer = match g.input()?.primary()?.focused_client()? {
        Some(client) => act(&client)?,
        None => NO_WINDOW,
    };
    Ok(Val::Text(answer.to_owned()))
}

/// std's window state service.
fn window_state(g: &Gnoblin) -> gnoblin::Result<WindowState> {
    WindowState::get(&g.objects()?.std()?)
}

/// The work area of the output that shows `client`, else the work area of the output under the pointer.
fn area_of(g: &Gnoblin, client: &Client) -> gnoblin::Result<LayoutRect> {
    let own = client.output()?.map(|output| output.area()).transpose()?.flatten();
    match own {
        Some(area) => Ok(area),
        None => g
            .workspaces()?
            .area()?
            .ok_or_else(|| Fail::err("the window's output has no work area")),
    }
}

#[gnoblin::export("window-state::close")]
fn close(g: &Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    no_arguments("window-state::close", args)?;
    on_focused(g, |client| {
        client.close()?;
        Ok("asked to close")
    })
}

#[gnoblin::export("window-state::maximise")]
fn maximise(g: &Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    no_arguments("window-state::maximise", args)?;
    on_focused(g, |client| {
        let state = window_state(g)?;
        if client.maximised()? {
            state.unmaximise(client)?;
            Ok("restored")
        } else {
            state.maximise(client)?;
            Ok("maximised")
        }
    })
}

#[gnoblin::export("window-state::fullscreen")]
fn fullscreen(g: &Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    no_arguments("window-state::fullscreen", args)?;
    on_focused(g, |client| {
        let state = window_state(g)?;
        if client.fullscreen()? {
            state.leave_fullscreen(client)?;
            Ok("left fullscreen")
        } else {
            state.enter_fullscreen(client)?;
            Ok("fullscreen")
        }
    })
}

#[gnoblin::export("window-state::minimise")]
fn minimise(g: &Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    no_arguments("window-state::minimise", args)?;
    on_focused(g, |client| {
        window_state(g)?.minimise(client)?;
        Ok("minimised")
    })
}

#[gnoblin::export("window-state::keep-above")]
fn keep_above(g: &Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    no_arguments("window-state::keep-above", args)?;
    on_focused(g, |client| {
        let above = !client.keep_above()?;
        client.set_keep_above(above)?;
        Ok(if above { "kept above" } else { "no longer kept above" })
    })
}

#[gnoblin::export("window-state::sticky")]
fn sticky(g: &Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    no_arguments("window-state::sticky", args)?;
    on_focused(g, |client| {
        // A workspace a plugin added before this one started hearing the list is heard from now.
        watch_all(&Workspaces::get(&g.objects()?.std()?)?)?;
        let id = client.id()?;
        let output = output_of(client)?.unwrap_or_default();
        let now = {
            let mut state = sticky_state();
            let window = state.windows.entry(id).or_insert_with(|| StickyWindow::new(output));
            let now = !window.sticky();
            window.choice = Some(now);
            now
        };
        Ok(if now { "sticky" } else { "no longer sticky" })
    })
}

/// A rule's word that the window with the id in the first argument is sticky (`true`) or not (`false`). It counts while the user made
/// no choice with `window-state::sticky`.
#[gnoblin::export("window-state::sticky-rule")]
fn sticky_rule(g: &Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    let (id, word) = match args {
        [Val::Text(id), Val::Bool(word)] => (id.clone(), *word),
        [Val::Int(id), Val::Bool(word)] => (id.to_string(), *word),
        [Val::Uint(id), Val::Bool(word)] => (id.to_string(), *word),
        _ => {
            return Err(Fail::err(format!(
                "window-state::sticky-rule takes a window id and true or false; it was given {args:?}"
            )));
        }
    };
    let client = g
        .clients()?
        .get_by_id(&id)?
        .filter(|client| client.alive().unwrap_or(false))
        .ok_or_else(|| Fail::err(format!("window-state::sticky-rule: there is no window {id}")))?;
    watch_all(&Workspaces::get(&g.objects()?.std()?)?)?;
    let output = output_of(&client)?.unwrap_or_default();
    let now = {
        let mut state = sticky_state();
        let window = state.windows.entry(id).or_insert_with(|| StickyWindow::new(output));
        window.rule = word;
        window.sticky()
    };
    Ok(Val::Text(if now { "sticky" } else { "not sticky" }.to_owned()))
}

#[gnoblin::export("window-state::snap")]
fn snap(g: &Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    let words = || ZONES.map(|(word, _, _)| word).join(", ");
    let word = match args {
        [Val::Text(word)] => word.as_str(),
        _ => {
            return Err(Fail::err(format!("window-state::snap takes one zone: {}", words())));
        }
    };
    let Some(&(_, zone, answer)) = ZONES.iter().find(|(known, _, _)| *known == word) else {
        return Err(Fail::err(format!(
            "window-state::snap has no zone `{word}`; the zones are {}",
            words()
        )));
    };
    on_focused(g, |client| {
        let state = window_state(g)?;
        if client.fullscreen()? {
            state.leave_fullscreen(client)?;
        }
        let area = area_of(g, client)?;
        let snapped = ClientState::of(&g.objects()?.std()?, client)?.snap_to_with(zone, &area, true)?;
        Ok(if snapped { answer } else { "not snapped" })
    })
}

#[gnoblin::export("window-state::restore")]
fn restore(g: &Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    no_arguments("window-state::restore", args)?;
    on_focused(g, |client| {
        let state = window_state(g)?;
        if client.fullscreen()? {
            state.leave_fullscreen(client)?;
            return Ok("left fullscreen");
        }
        if client.maximised()? {
            state.unmaximise(client)?;
            return Ok("restored");
        }
        if ClientState::of(&g.objects()?.std()?, client)?.unsnap()? {
            return Ok("unsnapped");
        }
        Ok("nothing to restore")
    })
}

#[gnoblin::export("window-state::centre")]
fn centre(g: &Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    no_arguments("window-state::centre", args)?;
    on_focused(g, |client| {
        if client.fullscreen()? || client.maximised()? {
            return Ok("not centred: the window fills its output");
        }
        let std = g.objects()?.std()?;
        ClientState::of(&std, client)?.forget_snap()?;
        let area = area_of(g, client)?;
        let inset = client.frame_inset()?;
        let (width, height) = (client.width()?, client.height()?);
        let rect = LayoutRect {
            x: (area.x + (area.width - width - inset.left - inset.right) / 2.0 + inset.left).round(),
            y: (area.y + (area.height - height - inset.top - inset.bottom) / 2.0 + inset.top).round(),
            width,
            height,
        };
        client.set_floating(true)?;
        client.set_floating_bounds_with(&rect)?;
        client.set_x(rect.x)?;
        client.set_y(rect.y)?;
        Ok("centred")
    })
}
