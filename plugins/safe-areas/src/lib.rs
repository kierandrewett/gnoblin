//! Bundled plugin `safe-areas` (opt-in): decides which part of each output windows may use, publishes it, and keeps windows inside it.
//!
//! ```kdl
//! safe-areas {
//!     margin top=0 right=0 bottom=0 left=0    // extra room kept free, in logical pixels
//!     keep-inside {
//!         drag true                           // pointer drags and request drags are held inside as they happen
//!         keyboard true                       // the keyboard move mode is held inside
//!         new-windows true                    // a window that opens outside is moved in
//!         area-change true                    // floating windows are fitted again when an area changes
//!         output-removed true                 // the windows of an unplugged monitor are fitted to one that remains
//!     }
//!     output "DP-1" { margin top=8 }          // every key above, for one monitor
//! }
//! ```
//!
//! Gnoblin keeps only facts: each output's rectangle and what is reserved along its edges (the screen's `reserved`: the strips of its
//! layer surfaces and the room the plugins' own bars reserve with `desks.reserve`, added up). This plugin turns them into the output's
//! `area` (the screen property that placement, maximise, snap and the layouts read) and writes it, again whenever one of them changes.
//!
//! A move is held inside as it happens through `window_state.move_limit`; the other ways a window gets outside are each fitted once,
//! when they happen: a new window opens, an area changes, a monitor goes. Layer surfaces are not moved. Maximised, snapped and tiled
//! windows are the layout's: they follow the published area by themselves. A fullscreen window covers its whole output, bars included.
//!
//! The plugin writes `area` empty again when it stops. It is opt-in (`gnoblin_kdl::OPT_IN`): with no `safe-areas` section nothing is
//! taken off the outputs and no window is held inside them. `safe-areas false` turns it off.
//!
//! To learn from: working out and writing a screen property, and limiting a move with `WindowState::set_move_limit`.

mod config;
mod geometry;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gnoblin::config::Block;
use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{LayoutRect, WindowState};
use gnoblin::tree::Window;
use gnoblin::{Client, Gnoblin, Host, LogLevel};

use config::{Rules, Settings};
use geometry::{Rect, fit_into, grow, keep_inside, safe_area, shrink, untouched};

/// The screen properties whose change moves an output's area.
const WATCHED: &[&str] = &["x", "y", "width", "height", "reserved", "enabled"];

/// One output as the plugin last worked it out.
#[derive(Clone, Debug, PartialEq)]
struct OutputArea {
    rect: Rect,
    area: Rect,
    rules: Rules,
}

/// A window a fit made smaller than its own size: the frame it had (`own`) and the frame the fit gave it (`left`).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shrunk {
    own: Rect,
    left: Rect,
}

/// What the plugin keeps, on the plugin thread.
struct Shared {
    g: Gnoblin,
    settings: Settings,
    outputs: Vec<OutputArea>,
    /// The windows a fit shrank, by node id, until they are back to their own size or someone else moved or resized them.
    shrunk: HashMap<u64, Shrunk>,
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

/// Why a window is fitted: each is a key of `keep-inside`.
#[derive(Clone, Copy, PartialEq)]
enum Why {
    NewWindow,
    AreaChange,
    OutputRemoved,
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let settings = read(g, &g.config()?);
    let state: State = Rc::new(RefCell::new(Shared {
        g: g.clone(),
        settings,
        outputs: Vec::new(),
        shrunk: HashMap::new(),
    }));
    let host = g.host();
    update(&state, host, None);

    {
        let state = Rc::clone(&state);
        g.on_config(move |g, block| {
            state.borrow_mut().settings = read(g, block);
            update(&state, g.host(), None);
        })?;
    }
    {
        let state = Rc::clone(&state);
        host.on_output_created(move |host, _| update(&state, host, None))?;
    }
    {
        let state = Rc::clone(&state);
        host.on_output_destroyed(move |host, _| update(&state, host, Some(Why::OutputRemoved)))?;
    }
    for property in WATCHED {
        let state = Rc::clone(&state);
        host.on_output_changed(property, move |host, _, _| update(&state, host, None))?;
    }
    {
        let state = Rc::clone(&state);
        g.clients()?
            .on_added(move |g, client: Client, _| {
                // After every plugin placed the window: std places it as it arrives, and a plugin that has the last word on where a new
                // window goes (`window-rules`' centre and cascade) does so a turn later, once every plugin has heard of it. The fit waits
                // a turn more, so it starts from where they put the window: fitted any earlier, the rule's cascade could step it back
                // past the edge.
                let state = Rc::clone(&state);
                let _ = g.host().after(0, move |host| {
                    let _ = host.after(0, move |host| {
                        if let Ok(id) = client.id()
                            && let Ok(windows) = host.windows()
                            && let Some(window) = windows.iter().find(|window| window.id().0.to_string() == id)
                        {
                            fit(&state, window, Why::NewWindow);
                        }
                    });
                });
            })?
            .keep();
    }
    {
        let state = Rc::clone(&state);
        WindowState::get(&g.objects()?.std()?)?
            .set_move_limit(move |g, id, source, rect| Ok(limit_move(&state, g, id, &source, rect)))?;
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

/// Works out every output's area and writes the ones that changed. Floating windows on an output whose area changed are fitted again
/// (`area-change`); after a monitor went (`removed`), so are the windows that are on no monitor now (`output-removed`).
fn update(state: &State, host: &Host, removed: Option<Why>) {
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
        if matches!(output.is_enabled(), Ok(false)) {
            continue;
        }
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
        let reserved = [0, 1, 2, 3].map(|at| reserved.get(at).copied().unwrap_or(0.0));
        let area = safe_area(rect, reserved, &rules);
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
        found.push(OutputArea { rect, area, rules });
    }
    let lost = state
        .borrow()
        .outputs
        .iter()
        .any(|old| !found.iter().any(|new| new.rect == old.rect));
    state.borrow_mut().outputs = found;
    let Ok(windows) = host.windows() else {
        return;
    };
    state
        .borrow_mut()
        .shrunk
        .retain(|id, _| windows.iter().any(|window| window.id().0 == *id));
    let g = state.borrow().g.clone();
    for window in &windows {
        let Some((frame, _)) = frame_of(&g, window) else {
            continue;
        };
        let middle = frame.centre();
        if changed.iter().any(|rect| rect.distance_to(middle) == 0.0) {
            fit(state, window, Why::AreaChange);
        } else if (removed.is_some() || lost)
            && state
                .borrow()
                .outputs
                .iter()
                .all(|output| output.rect.distance_to(middle) > 0.0)
        {
            fit(state, window, Why::OutputRemoved);
        }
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
    Some((
        grow(content, inset_of(g, &window.id().0.to_string())),
        inset_of(g, &window.id().0.to_string()),
    ))
}

/// The room the frame of the window with this id takes round its content: top, right, bottom, left.
fn inset_of(g: &Gnoblin, id: &str) -> [f64; 4] {
    g.clients()
        .ok()
        .and_then(|clients| clients.get_by_id(id).ok().flatten())
        .and_then(|client| client.frame_inset().ok())
        .map_or([0.0; 4], |inset| [inset.top, inset.right, inset.bottom, inset.left])
}

/// Fits a floating window to the area of its output, shrinking it when it is larger, if the output's `keep-inside` has `why` on. A
/// window a fit shrank keeps its own size in mind: while nobody moves or resizes it, the next fit starts from that size, so an area that
/// shrinks and grows again gives the window back the size it had.
fn fit(state: &State, window: &Window, why: Why) {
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
    let id = window.id().0;
    let wanted = {
        let mut shared = state.borrow_mut();
        // A window an earlier fit shrank, untouched since, is fitted from its own size: room that comes back gives it back.
        let own = match shared.shrunk.get(&id) {
            Some(shrunk) if untouched(frame, shrunk.left) => shrunk.own,
            _ => frame,
        };
        let Some(output) = shared.output_of(frame) else {
            return;
        };
        let keep = output.rules.keep;
        let on = match why {
            Why::NewWindow => keep.new_windows,
            Why::AreaChange => keep.area_change,
            Why::OutputRemoved => keep.output_removed,
        };
        if !on {
            return;
        }
        let wanted = fit_into(own, output.area);
        if wanted.width < own.width || wanted.height < own.height {
            shared.shrunk.insert(id, Shrunk { own, left: wanted });
        } else {
            shared.shrunk.remove(&id);
        }
        wanted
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
/// inside the area of the output it is on as the output's `keep-inside` says. A window or an output the plugin knows nothing about, and
/// a kind of move (`source`: `drag` or `keyboard`) that is switched off, goes where it was going.
fn limit_move(state: &State, g: &Gnoblin, id: String, source: &str, rect: LayoutRect) -> LayoutRect {
    let inset = inset_of(g, &id);
    let frame = grow(Rect::new(rect.x, rect.y, rect.width, rect.height), inset);
    let shared = state.borrow();
    let Some(output) = shared.output_of(frame) else {
        return rect;
    };
    let keep = output.rules.keep;
    let on = if source == "keyboard" { keep.keyboard } else { keep.drag };
    if !on {
        return rect;
    }
    let moved = shrink(keep_inside(frame, output.area), inset);
    LayoutRect {
        x: moved.x,
        y: moved.y,
        width: rect.width,
        height: rect.height,
    }
}
