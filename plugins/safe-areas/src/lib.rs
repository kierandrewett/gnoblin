//! Bundled plugin `safe-areas` (opt-in): decides which part of each output windows may use, publishes it, and keeps windows inside it.
//!
//! ```kdl
//! safe-areas {
//!     layer-shell true                        // subtract what layer-shell surfaces (bars) reserve
//!     margin top=0 right=0 bottom=0 left=0    // extra room kept free, in logical pixels
//!     keep-windows-inside true                // hold drags, moves and new windows inside; refit when the area changes
//!     output "DP-1" { margin top=8 }          // per-output overrides of the keys above
//! }
//! ```
//!
//! Gnoblin keeps only facts: each output's rectangle, the strips its layer surfaces reserve (the screen's `reserved`) and the room
//! the plugin's own bars take (`desks.set_insets`, the screen's `bar_insets`). This plugin turns them into the output's `area`
//! (the screen property that placement, maximise, snap and the layouts read) and writes it. The room a plugin's own bars take is
//! always subtracted: a plugin asked for it with an explicit call, and `layer-shell` names only the layer-shell strips.
//!
//! With `keep-windows-inside` a window is held inside the area of its output: a move (a drag, a request's drag or the keyboard
//! mode) is limited as it happens (`window_state.move_limit`), a floating window that lands outside after any other change moves
//! back, and a new window, or the windows of an output whose area changed, are fitted to it (shrunk when larger). Layer surfaces
//! are not moved. Maximised, fullscreen, snapped and tiled windows are the layout's: they follow the published area by themselves.
//!
//! The plugin writes `area` for every output when it starts, when an output comes, changes or a bar's room changes, and when the
//! block is saved; it writes it empty again when it stops.
//!
//! To learn from: working out and writing a screen property, and limiting a move with `WindowState::set_move_limit`.
//!
//! The plugin is opt-in (`gnoblin_kdl::OPT_IN`): with no `safe-areas` section nothing is taken off the outputs and no window is
//! held inside them. `safe-areas false` turns it off.

mod config;
mod geometry;

use std::cell::RefCell;
use std::rc::Rc;

use gnoblin::config::Block;
use gnoblin::host::{Host, LogLevel, Window};
use gnoblin::std::prelude::*;
use gnoblin::std::{LayoutRect, WindowState};
use gnoblin::{Client, Gnoblin};

use config::Settings;
use geometry::{Rect, fit_into, grow, keep_inside, safe_area, shrink};

/// The screen properties whose change moves an output's area.
const WATCHED: &[&str] = &["x", "y", "width", "height", "reserved", "bar_insets"];

/// One output as the plugin last worked it out.
#[derive(Clone, Debug, PartialEq)]
struct OutputArea {
    rect: Rect,
    area: Rect,
    keep: bool,
}

/// What the plugin keeps, on the plugin thread.
struct Shared {
    g: Gnoblin,
    settings: Settings,
    outputs: Vec<OutputArea>,
}

type State = Rc<RefCell<Shared>>;

impl Shared {
    /// The output whose rectangle holds the middle of `frame`, or the nearest one.
    fn output_of(&self, frame: Rect) -> Option<&OutputArea> {
        let middle = frame.centre();
        self.outputs
            .iter()
            .min_by(|a, b| a.rect.distance_to(middle).total_cmp(&b.rect.distance_to(middle)))
    }
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let settings = read(g, &g.config()?);
    let state: State = Rc::new(RefCell::new(Shared {
        g: g.clone(),
        settings,
        outputs: Vec::new(),
    }));
    let host = g.host();
    update(&state, host, Refit::All);

    {
        let state = Rc::clone(&state);
        g.on_config(move |g, block| {
            state.borrow_mut().settings = read(g, block);
            update(&state, g.host(), Refit::All);
        })?;
    }
    {
        let state = Rc::clone(&state);
        host.on_output_created(move |host, _| update(&state, host, Refit::Changed))?;
    }
    {
        let state = Rc::clone(&state);
        host.on_output_destroyed(move |host, _| update(&state, host, Refit::Changed))?;
    }
    for property in WATCHED {
        let state = Rc::clone(&state);
        host.on_output_changed(property, move |host, _, _| update(&state, host, Refit::Changed))?;
    }
    for property in ["x", "y", "width", "height"] {
        let state = Rc::clone(&state);
        host.on_window_property_changed(property, move |_, window, _| keep(&state, window, Fit::Move))?;
    }
    {
        let state = Rc::clone(&state);
        g.clients()?
            .on_added(move |g, client: Client, _| {
                // After std placed the window.
                let state = Rc::clone(&state);
                let _ = g.host().after(0, move |_| {
                    if let Ok(id) = client.id()
                        && let Ok(windows) = state.borrow().g.host().windows()
                        && let Some(window) = windows.iter().find(|window| window.id().0.to_string() == id)
                    {
                        keep(&state, window, Fit::Shrink);
                    }
                });
            })?
            .keep();
    }
    {
        let state = Rc::clone(&state);
        WindowState::get(&g.objects()?.std()?)?
            .set_move_limit(move |g, id, rect| Ok(limit_move(&state, g, id, rect)))?;
    }
    host.on_shutdown(|host| {
        for output in host.outputs().unwrap_or_default() {
            let _ = output.set_area(&[]);
        }
    })?;
    Ok(())
}

/// The settings of `block`; every mistake is logged with its place.
fn read(g: &Gnoblin, block: &Block) -> Settings {
    let (settings, problems) = config::read(block);
    for problem in &problems {
        g.report_config(problem);
    }
    settings
}

/// Which windows an update fits again.
#[derive(Clone, Copy, PartialEq)]
enum Refit {
    /// Those on an output whose area changed.
    Changed,
    /// Every window.
    All,
}

/// How a window is brought inside.
#[derive(Clone, Copy, PartialEq)]
enum Fit {
    /// Moved; its size is kept.
    Move,
    /// Shrunk when larger than the area, then moved.
    Shrink,
}

/// Works out every output's area, writes the ones that changed, and fits the windows that `refit` names.
fn update(state: &State, host: &Host, refit: Refit) {
    let outputs = match host.outputs() {
        Ok(outputs) => outputs,
        Err(error) => {
            host.log_at(
                LogLevel::Warn,
                &format!("safe-areas: the outputs could not be read: {error}"),
            );
            return;
        }
    };
    let mut found = Vec::new();
    let mut changed = Vec::new();
    for output in &outputs {
        let Ok(connector) = output.connector() else {
            continue;
        };
        let rules = state.borrow().settings.rules_for(&connector);
        let pick = |own: Result<f64, _>, screen: Result<f64, _>| match own {
            Ok(value) if value != 0.0 => value,
            _ => screen.unwrap_or(0.0),
        };
        let rect = Rect::new(
            pick(output.x(), output.screen_x()),
            pick(output.y(), output.screen_y()),
            pick(output.width(), output.screen_width()),
            pick(output.height(), output.screen_height()),
        );
        if rect.width <= 0.0 || rect.height <= 0.0 {
            continue;
        }
        let reserved = output.reserved().unwrap_or_default();
        let bars = output.bar_insets().unwrap_or_default();
        let reserved = [0, 1, 2, 3].map(|at| reserved.get(at).copied().unwrap_or(0.0));
        let bars = [0, 1].map(|at| bars.get(at).copied().unwrap_or(0.0));
        let area = safe_area(rect, reserved, bars, &rules);
        let wanted = [area.x, area.y, area.width, area.height];
        if output.area().unwrap_or_default() != wanted {
            if let Err(error) = output.set_area(&wanted) {
                host.log_at(
                    LogLevel::Warn,
                    &format!("safe-areas: {connector}'s area was not written: {error}"),
                );
            }
            changed.push(rect);
        }
        found.push(OutputArea {
            rect,
            area,
            keep: rules.keep_windows_inside,
        });
    }
    state.borrow_mut().outputs = found;
    let g = state.borrow().g.clone();
    let Ok(windows) = host.windows() else {
        return;
    };
    for window in &windows {
        if refit == Refit::Changed {
            let on_changed = frame_of(&g, window).is_some_and(|(frame, _)| {
                let middle = frame.centre();
                changed.iter().any(|rect| rect.distance_to(middle) == 0.0)
            });
            if !on_changed {
                continue;
            }
        }
        keep(state, window, Fit::Shrink);
    }
}

/// The frame of a window and the room it takes round the content, `None` for one that is gone.
fn frame_of(g: &Gnoblin, window: &Window) -> Option<(Rect, [f64; 4])> {
    let content = Rect::new(
        window.x().ok()?,
        window.y().ok()?,
        window.width().ok()?,
        window.height().ok()?,
    );
    let inset = g
        .clients()
        .ok()?
        .get_by_id(&window.id().0.to_string())
        .ok()
        .flatten()
        .and_then(|client| client.frame_inset().ok())
        .map_or([0.0; 4], |inset| [inset.top, inset.right, inset.bottom, inset.left]);
    Some((grow(content, inset), inset))
}

/// Holds a floating window inside the area of its output, when the output's rules say so.
fn keep(state: &State, window: &Window, how: Fit) {
    let busy = |flag: Result<bool, _>| flag.unwrap_or(true);
    if busy(window.is_maximised())
        || busy(window.is_fullscreen())
        || busy(window.is_minimised())
        || busy(window.is_tiled())
    {
        return;
    }
    let g = state.borrow().g.clone();
    let Some((frame, inset)) = frame_of(&g, window) else {
        return;
    };
    let wanted = {
        let shared = state.borrow();
        let Some(output) = shared.output_of(frame).filter(|output| output.keep) else {
            return;
        };
        match how {
            Fit::Move => keep_inside(frame, output.area),
            Fit::Shrink => fit_into(frame, output.area),
        }
    };
    if wanted == frame {
        return;
    }
    let content = shrink(wanted, inset);
    for result in [
        window.set_x(content.x),
        window.set_y(content.y),
        window.set_width(content.width),
        window.set_height(content.height),
    ] {
        if let Err(error) = result {
            g.host()
                .log_at(LogLevel::Warn, &format!("safe-areas: a window was not moved: {error}"));
            return;
        }
    }
}

/// Where a move may put a window (`window_state.move_limit`): the content rectangle the move would write, moved so the frame stays
/// inside the area of the output it is on. A window or an output the plugin knows nothing about goes where it was going.
fn limit_move(state: &State, g: &Gnoblin, id: String, rect: LayoutRect) -> LayoutRect {
    let inset = g
        .clients()
        .ok()
        .and_then(|clients| clients.get_by_id(&id).ok().flatten())
        .and_then(|client| client.frame_inset().ok())
        .map_or([0.0; 4], |inset| [inset.top, inset.right, inset.bottom, inset.left]);
    let content = Rect::new(rect.x, rect.y, rect.width, rect.height);
    let frame = grow(content, inset);
    let shared = state.borrow();
    let Some(output) = shared.output_of(frame).filter(|output| output.keep) else {
        return rect;
    };
    let moved = shrink(keep_inside(frame, output.area), inset);
    LayoutRect {
        x: moved.x,
        y: moved.y,
        width: rect.width,
        height: rect.height,
    }
}
