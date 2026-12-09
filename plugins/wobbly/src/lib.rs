//! Bundled plugin `wobbly`: windows wobble like jelly when they are moved, resized or opened.
//!
//! Each window is a grid of points tied by springs (`jelly.rs`); the plugin writes the grid's offsets to the window's `mesh`, so
//! the window's content, titlebar, shadow and border bend as one sheet. A frame hook keeps frames coming while a window wobbles
//! and posts a tick to the plugin thread after each presented frame, where the springs step by the time since the last tick. A
//! window at rest has no mesh, so it is drawn as a plain rectangle again.
//!
//! ```kdl
//! wobbly {
//!     friction 3   // 0.1 (wobbles long) to 10 (barely), default 3
//!     spring 5     // 0.5 (soft) to 20 (stiff), default 5
//! }
//! ```
//!
//! A drag lags the side of the window away from the pointer. A window moved while no pointer button is held (a window placed as it
//! opens, a snap, a slide to another workspace) is not flung: it opens, and the springs start from where it stands. The software
//! renderer draws windows flat and names `mesh: unsupported-by-renderer` in their `skipped` list. Reduced motion is not wobbled: the
//! plugin writes no mesh.
//!
//! To learn from: a frame hook that drives an animation on the plugin thread, and writing a node's `mesh`.
//!
//! Turn it off with `wobbly false` in `config.kdl`.

mod jelly;
mod settings;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use gnoblin::Gnoblin;
use gnoblin::config::Block;
use gnoblin::hooks::{FrameInfo, FramePhase, InputKind, Verdict};
use gnoblin::host::{Client as Window, Host, LogLevel, Node, NodeId, Value};

use jelly::{Feel, Jelly};

/// The time a first tick advances when there was none before it: one frame at 60 Hz.
const FIRST_TICK: f64 = 1.0 / 60.0;

/// The evdev code of the first pointer button (`BTN_LEFT`); the codes after it are the other buttons.
const BUTTON_BASE: u32 = 0x110;

/// One window the plugin follows.
struct Tracked {
    /// Where the window was last seen: `x, y, width, height`.
    rect: [f64; 4],
    jelly: Jelly,
    /// Whether it wobbles now.
    moving: bool,
}

/// Everything the plugin keeps, on the plugin thread.
#[derive(Default)]
struct State {
    feel: Feel,
    windows: HashMap<u64, Tracked>,
    /// When the last tick ran, while a window wobbles.
    last_tick: Option<Instant>,
}

/// The state and the two flags the frame hook reads on the compositor thread.
#[derive(Clone, Default)]
struct Shared {
    state: Arc<Mutex<State>>,
    /// Whether any window wobbles: the hook then asks for each next frame.
    active: Arc<AtomicBool>,
    /// Whether a tick is posted and has not run yet, so frames of several outputs post one.
    pending: Arc<AtomicBool>,
    /// The pointer buttons held now, one bit each from `BUTTON_BASE` up: a window moves under a drag only while one is.
    buttons: Arc<AtomicU32>,
}

impl Shared {
    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let shared = Shared::default();
    configure(g, &shared, &g.config()?);
    let config = shared.clone();
    g.on_config(move |g, block| configure(g, &config, block))?;

    let host = g.host();
    shared.with(|state| {
        for window in host.windows().unwrap_or_default() {
            if let Some(rect) = rect_of(&window) {
                state.windows.insert(window.id().0, at_rest(rect));
            }
        }
    });

    // A host subscription lasts for the life of this generation: dropping it does not unsubscribe.
    let opened = shared.clone();
    host.on_client_created(move |host, window| {
        let Some(rect) = rect_of(window) else { return };
        let mut tracked = at_rest(rect);
        tracked.jelly.opened();
        kick(host, &opened, window.id().0, tracked);
    })?;
    let closed = shared.clone();
    host.on_client_destroyed(move |_, window| {
        closed.with(|state| state.windows.remove(&window.id().0));
    })?;
    // A move or a resize changes several of these in one batch: the first change seen applies the whole new rectangle, and the
    // rest find nothing left to do.
    for property in ["x", "y", "width", "height"] {
        let moved = shared.clone();
        host.on_window_property_changed(property, move |host, window, _: &Value| changed(host, &moved, window))?;
    }

    let (hooked, poster) = (shared.clone(), host.poster());
    host.frame_hook(None, move |frame: &FrameInfo<'_>| match frame.phase {
        FramePhase::BeforeCompose => hooked.active.load(Ordering::Acquire),
        FramePhase::Presented => {
            if hooked.active.load(Ordering::Acquire) && !hooked.pending.swap(true, Ordering::AcqRel) {
                let ticked = hooked.clone();
                // A post fails only once this generation has retired.
                let _ = poster.post(move |host| tick(host, &ticked));
            }
            false
        }
    })?;

    // A drag holds a pointer button, which a window placed as it opens does not: the filter only watches, so every event goes on.
    let watching = shared.buttons.clone();
    host.input_filter(0, move |event, _| {
        if event.kind == InputKind::PointerButton
            && let Some(bit) = event.code.checked_sub(BUTTON_BASE).filter(|bit| *bit < u32::BITS)
        {
            if event.state == 1 {
                watching.fetch_or(1 << bit, Ordering::AcqRel);
            } else {
                watching.fetch_and(!(1 << bit), Ordering::AcqRel);
            }
        }
        Verdict::Pass
    })?;

    let stopping = shared.clone();
    host.on_shutdown(move |host| {
        stopping.with(|state| {
            for (id, tracked) in &state.windows {
                if tracked.moving {
                    write_mesh(host, *id, Vec::new());
                }
            }
        });
    })?;
    g.log("wobbly: windows wobble when they move, resize or open");
    Ok(())
}

/// Reads the plugin's block into the feel of the wobble; each mistake is reported with its place.
fn configure(g: &Gnoblin, shared: &Shared, block: &Block) {
    let (feel, problems) = settings::read(block);
    for problem in &problems {
        g.report_config(problem);
    }
    shared.with(|state| state.feel = feel);
}

fn rect_of(window: &Window) -> Option<[f64; 4]> {
    let rect = window.geometry().ok()?;
    Some([rect.x, rect.y, rect.width, rect.height])
}

fn at_rest(rect: [f64; 4]) -> Tracked {
    Tracked {
        rect,
        jelly: Jelly::new(rect[2], rect[3]),
        moving: false,
    }
}

/// A window's rectangle changed: a move lags the side away from the pointer, a resize stretches from the top-left.
fn changed(host: &Host, shared: &Shared, window: &Window) {
    let Some(rect) = rect_of(window) else { return };
    let id = window.id().0;
    let Some(mut tracked) = shared.with(|state| state.windows.remove(&id)) else {
        shared.with(|state| state.windows.insert(id, at_rest(rect)));
        return;
    };
    let old = tracked.rect;
    let (dw, dh) = (rect[2] - old[2], rect[3] - old[3]);
    let (dx, dy) = (rect[0] - old[0], rect[1] - old[1]);
    tracked.rect = rect;
    if dw == 0.0 && dh == 0.0 && dx == 0.0 && dy == 0.0 {
        shared.with(|state| state.windows.insert(id, tracked));
        return;
    }
    if dw != 0.0 || dh != 0.0 {
        tracked.jelly.resized(dw, dh);
    } else if shared.buttons.load(Ordering::Acquire) != 0 {
        tracked.jelly.moved(dx, dy, grab(host, rect));
    } else {
        // Nothing drags it: the window stands where it was put.
        shared.with(|state| state.windows.insert(id, tracked));
        return;
    }
    kick(host, shared, id, tracked);
}

/// The seat: where the pointer is and whether the user asked for reduced motion.
fn seat(host: &Host) -> Option<Node> {
    host.root()
        .ok()?
        .children()
        .ok()?
        .into_iter()
        .find(|node| node.class_name().is_ok_and(|class| class == "seat"))
}

/// Where the pointer holds a window of `rect`, from 0 to 1 across it; the middle of its top edge when the pointer is not on it.
fn grab(host: &Host, rect: [f64; 4]) -> (f64, f64) {
    let pointer = seat(host).and_then(|seat| Some((seat.get_f64("pointer_x").ok()?, seat.get_f64("pointer_y").ok()?)));
    match pointer {
        Some((x, y)) if rect[2] > 0.0 && rect[3] > 0.0 => (
            ((x - rect[0]) / rect[2]).clamp(0.0, 1.0),
            ((y - rect[1]) / rect[3]).clamp(0.0, 1.0),
        ),
        _ => (0.5, 0.0),
    }
}

/// Starts `tracked` wobbling: its jolt is written at once, and the frame hook keeps frames coming until it is at rest. With
/// reduced motion the window is left flat.
fn kick(host: &Host, shared: &Shared, id: u64, mut tracked: Tracked) {
    if seat(host).is_some_and(|seat| seat.get_bool("reduced_motion").unwrap_or(false)) {
        tracked.jelly = Jelly::new(tracked.rect[2], tracked.rect[3]);
        shared.with(|state| state.windows.insert(id, tracked));
        return;
    }
    tracked.moving = true;
    write_mesh(host, id, tracked.jelly.mesh());
    shared.with(|state| {
        state.windows.insert(id, tracked);
        state.last_tick.get_or_insert_with(Instant::now);
    });
    shared.active.store(true, Ordering::Release);
}

/// One step of every wobbling window, by the time since the last tick; a window that comes to rest loses its mesh.
fn tick(host: &Host, shared: &Shared) {
    shared.pending.store(false, Ordering::Release);
    let now = Instant::now();
    let any = shared.with(|state| {
        let seconds = state
            .last_tick
            .map_or(FIRST_TICK, |last| now.duration_since(last).as_secs_f64());
        state.last_tick = Some(now);
        let feel = state.feel;
        let mut gone = Vec::new();
        for (id, tracked) in state.windows.iter_mut().filter(|(_, tracked)| tracked.moving) {
            tracked.moving = tracked.jelly.step(seconds, feel);
            let mesh = if tracked.moving {
                tracked.jelly.mesh()
            } else {
                Vec::new()
            };
            if !write_mesh(host, *id, mesh) {
                gone.push(*id);
            }
        }
        for id in gone {
            state.windows.remove(&id);
        }
        let any = state.windows.values().any(|tracked| tracked.moving);
        if !any {
            state.last_tick = None;
        }
        any
    });
    shared.active.store(any, Ordering::Release);
}

/// Writes a window's mesh; an empty list draws it flat. Answers false when the window is gone.
fn write_mesh(host: &Host, id: u64, mesh: Vec<f64>) -> bool {
    match host.node(NodeId(id)).set("mesh", mesh) {
        Ok(()) => true,
        Err(error) => {
            host.log_at(LogLevel::Debug, &format!("wobbly: window {id}: {error}"));
            false
        }
    }
}
