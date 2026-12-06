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
//! A sticky window goes with its output: when the output shows another workspace, the window moves to it, as a window rule's
//! `sticky` does.

use std::cell::RefCell;
use std::collections::HashSet;

use gnoblin::std::prelude::*;
use gnoblin::std::{ClientState, LayoutRect, SnapZone, WindowState, Workspace, Workspaces};
use gnoblin::{Client, Fail, Gnoblin, Res, Val};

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

thread_local! {
    /// The ids of the windows this generation made sticky.
    static STICKY: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

/// Registers every export and starts moving sticky windows with their output's workspace.
pub(crate) fn start(g: &Gnoblin) -> gnoblin::Result<()> {
    STICKY.with(|ids| ids.borrow_mut().clear());
    for export in [
        close, maximise, fullscreen, minimise, keep_above, sticky, snap, restore, centre,
    ] {
        g.export(export)?;
    }
    let workspaces = Workspaces::get(&g.objects()?.std()?)?;
    for workspace in workspaces.list()? {
        watch(&workspace)?;
    }
    workspaces
        .on_added(|g, workspace| {
            if let Err(error) = watch(&workspace) {
                g.host()
                    .log_at(gnoblin::host::LogLevel::Warn, &format!("window-state: {error}"));
            }
        })?
        .keep();
    Ok(())
}

/// Moves the sticky windows of an output to `workspace` each time that output shows it.
fn watch(workspace: &Workspace) -> gnoblin::Result<()> {
    let shown = workspace.clone();
    workspace
        .on_shown(move |g, output| {
            if let Err(error) = bring_sticky(g, &shown, output) {
                g.host()
                    .log_at(gnoblin::host::LogLevel::Warn, &format!("window-state: {error}"));
            }
        })?
        .keep();
    Ok(())
}

/// Moves the sticky windows on the output `output` to `workspace`, which it shows now. A window that is gone is forgotten.
fn bring_sticky(g: &Gnoblin, workspace: &Workspace, output: u64) -> gnoblin::Result<()> {
    let ids: Vec<String> = STICKY.with(|ids| ids.borrow().iter().cloned().collect());
    let clients = g.clients()?;
    for id in ids {
        let Some(client) = clients.get_by_id(&id)?.filter(|client| client.alive().unwrap_or(false)) else {
            STICKY.with(|ids| ids.borrow_mut().remove(&id));
            continue;
        };
        let on_output = client
            .output()?
            .is_some_and(|shown| shown.id().is_ok_and(|shown| shown == output.to_string()));
        if on_output {
            client.move_to_workspace(workspace)?;
        }
    }
    Ok(())
}

/// Refuses arguments for an export that takes none.
fn no_arguments(name: &str, args: &[Val]) -> Res<()> {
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
fn on_focused(g: &Gnoblin, act: impl FnOnce(&Client) -> Res<&'static str>) -> Res<Val> {
    let answer = match g.input()?.primary()?.focused_client()? {
        Some(client) => act(&client)?,
        None => NO_WINDOW,
    };
    Ok(Val::Text(answer.to_owned()))
}

/// std's window state service.
fn window_state(g: &Gnoblin) -> Res<WindowState> {
    WindowState::get(&g.objects()?.std()?)
}

/// The work area of the output that shows `client`, else the work area of the output under the pointer.
fn area_of(g: &Gnoblin, client: &Client) -> Res<LayoutRect> {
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
fn close(g: &Gnoblin, args: &[Val]) -> Res<Val> {
    no_arguments("window-state::close", args)?;
    on_focused(g, |client| {
        client.close()?;
        Ok("asked to close")
    })
}

#[gnoblin::export("window-state::maximise")]
fn maximise(g: &Gnoblin, args: &[Val]) -> Res<Val> {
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
fn fullscreen(g: &Gnoblin, args: &[Val]) -> Res<Val> {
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
fn minimise(g: &Gnoblin, args: &[Val]) -> Res<Val> {
    no_arguments("window-state::minimise", args)?;
    on_focused(g, |client| {
        window_state(g)?.minimise(client)?;
        Ok("minimised")
    })
}

#[gnoblin::export("window-state::keep-above")]
fn keep_above(g: &Gnoblin, args: &[Val]) -> Res<Val> {
    no_arguments("window-state::keep-above", args)?;
    on_focused(g, |client| {
        let above = !client.keep_above()?;
        client.set_keep_above(above)?;
        Ok(if above { "kept above" } else { "no longer kept above" })
    })
}

#[gnoblin::export("window-state::sticky")]
fn sticky(g: &Gnoblin, args: &[Val]) -> Res<Val> {
    no_arguments("window-state::sticky", args)?;
    on_focused(g, |client| {
        let id = client.id()?;
        let now = STICKY.with(|ids| {
            let mut ids = ids.borrow_mut();
            if ids.remove(&id) {
                false
            } else {
                ids.insert(id);
                true
            }
        });
        Ok(if now { "sticky" } else { "no longer sticky" })
    })
}

#[gnoblin::export("window-state::snap")]
fn snap(g: &Gnoblin, args: &[Val]) -> Res<Val> {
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
fn restore(g: &Gnoblin, args: &[Val]) -> Res<Val> {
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
fn centre(g: &Gnoblin, args: &[Val]) -> Res<Val> {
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
