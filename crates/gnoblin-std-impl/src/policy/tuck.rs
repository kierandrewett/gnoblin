//! The motion of minimise and restore (`window_state.maximise_motion`): a window that minimises shrinks toward its target and fades,
//! and one that is restored grows from the target to where it was, over `window_state.maximise_duration` on the curve of
//! `window_state.maximise_easing`, as a maximise does ([`super::glide`]).
//!
//! The target is the rectangle a plugin published on the window's node as `minimise_target` (a dock publishes where the window's item
//! is); with none the window shrinks toward the bottom centre of its output. What moves is the window's picture: the library writes the
//! node's `scale`, `pivot_x`, `pivot_y` and `opacity` once a frame, and the node's rectangle stays where it is, so the client is
//! configured with nothing and the frame a plugin draws round the window shrinks with it. The scale about the pivot moves the window's
//! centre along a straight line to the target's centre while the window shrinks to the target's size.
//!
//! A window is minimised when its motion ends: `minimised` becomes true and the window is hidden in the same write, with the scale,
//! the pivot and the opacity it had put back, so a window that comes back by any way has its own look. A restore writes the shrunk
//! look, `minimised` false and the window shown in one write, then plays back. A turn while a motion plays reverses it from where it
//! is, over the share of the duration left to cover. Under reduced motion, with the setting off, for a window that is not shown (on
//! another workspace, hidden by its layout) or that has no size, the flag changes at once.
//!
//! The motion is the library's, shared by the plugins of a session: a window a titlebar button minimised is restored by the dock, and
//! the runtime that started the last leg writes the steps.

use std::rc::Rc;

use gnoblin_core::host::Rect;

use super::glide::{FRAME_MS, Leg, token};
use super::stack::{alive, on_active_workspace};
use crate::nodes;
use crate::object::record::look;
use crate::runtime::Runtime;
use crate::state::find;

/// The least a window shrinks to, as a share of its size: a scale of 0 cannot be drawn.
const LEAST_SCALE: f64 = 0.02;

/// The most a tucked window keeps of its size: a target as big as the window, or bigger, still shrinks it a little, so the
/// window's centre has somewhere to go.
const MOST_SCALE: f64 = 0.95;

/// The `window` property a plugin publishes the rectangle of the window's item in.
const TARGET: &str = "minimise_target";

/// Which way a window's motion plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Way {
    /// Shrinking toward the target: the window is minimised when it gets there.
    Minimising,
    /// Growing from the target back to where it was: the window is not minimised any more.
    Restoring,
}

impl Way {
    /// The progress the motion ends on: 1 is tucked.
    fn end(self) -> f64 {
        match self {
            Way::Minimising => 1.0,
            Way::Restoring => 0.0,
        }
    }
}

/// What a window looks like at rest, put back when the motion ends.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rest {
    scale: [f64; 3],
    pivot: [f64; 2],
    opacity: f64,
}

/// A window's minimise or restore as it plays, kept in the library's record of the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Tuck {
    way: Way,
    /// The scale along each axis when the window is tucked, as a share of its size.
    scale: [f64; 2],
    /// The point the window scales about, as a share of its width and height: the one that carries its centre to the target's.
    pivot: [f64; 2],
    rest: Rest,
    /// The progress from 0 (at rest) to 1 (tucked).
    leg: Leg,
    /// The runtime that writes the steps (`Rc::as_ptr` of it).
    owner: usize,
    /// When the last step was written.
    stepped: f64,
}

/// The motion `client` plays, if any.
fn tuck_of(rt: &Runtime, client: u64) -> Option<Tuck> {
    let std = find(rt.ctx)?;
    let st = std.st.try_borrow().ok()?;
    st.rec.get(&client).and_then(|rec| rec.tuck)
}

/// Puts `tuck` in the record of `client`, or takes the motion out with `None`.
fn put(rt: &Runtime, client: u64, tuck: Option<Tuck>) {
    let Some(std) = find(rt.ctx) else {
        return;
    };
    if let Ok(mut st) = std.st.try_borrow_mut()
        && let Some(rec) = st.rec.get_mut(&client)
    {
        rec.tuck = tuck;
    }
}

/// Whether `client` is on its way to being minimised: its `minimised` is not true yet, and a restore turns it round.
pub(super) fn minimising(rt: &Runtime, client: u64) -> bool {
    tuck_of(rt, client).is_some_and(|tuck| tuck.way == Way::Minimising)
}

/// The scale and the pivot of a window tucked at its target, or `None` when the window has no size.
fn tucked_look(rt: &Runtime, client: u64) -> Option<([f64; 2], [f64; 2])> {
    let rect = nodes::rect_of(&rt.g, client);
    if rect.width < 1.0 || rect.height < 1.0 {
        return None;
    }
    let target = nodes::published_rect(&rt.g, client, TARGET).or_else(|| {
        // No item to go to: toward the bottom centre of the output, as a point.
        look(rt.ctx, |st| Ok(st.output_rect_of(client)))
            .ok()
            .flatten()
            .map(|output| Rect::new(output.x + output.width / 2.0, output.y + output.height, 0.0, 0.0))
    })?;
    let scale = [
        (target.width / rect.width).clamp(LEAST_SCALE, MOST_SCALE),
        (target.height / rect.height).clamp(LEAST_SCALE, MOST_SCALE),
    ];
    // The target's centre in the window's own plane.
    let centre = [
        target.x + target.width / 2.0 - rect.x,
        target.y + target.height / 2.0 - rect.y,
    ];
    // A point `p` scaled by `s` about the pivot goes to `pivot + s (p - pivot)`: the window's middle reaches the target's centre.
    let pivot = [
        (centre[0] - scale[0] * rect.width / 2.0) / (1.0 - scale[0]) / rect.width,
        (centre[1] - scale[1] * rect.height / 2.0) / (1.0 - scale[1]) / rect.height,
    ];
    Some((scale, pivot))
}

/// What `client` looks like now.
fn rest_of(rt: &Runtime, client: u64) -> Rest {
    Rest {
        scale: nodes::triple(&rt.g, client, "scale", [1.0; 3]),
        pivot: [
            nodes::number(&rt.g, client, "pivot_x"),
            nodes::number(&rt.g, client, "pivot_y"),
        ],
        opacity: nodes::number(&rt.g, client, "opacity"),
    }
}

/// Writes the look of the window at `progress` of the way to the target.
fn write_look(rt: &Runtime, client: u64, tuck: &Tuck, progress: f64) {
    let mix = |tucked: f64| 1.0 + (tucked - 1.0) * progress;
    nodes::write_triple(
        &rt.g,
        client,
        "scale",
        [
            tuck.rest.scale[0] * mix(tuck.scale[0]),
            tuck.rest.scale[1] * mix(tuck.scale[1]),
            tuck.rest.scale[2],
        ],
        [1.0; 3],
    );
    nodes::write_num(&rt.g, client, "pivot_x", tuck.pivot[0]);
    nodes::write_num(&rt.g, client, "pivot_y", tuck.pivot[1]);
    nodes::write_num(&rt.g, client, "opacity", tuck.rest.opacity * (1.0 - progress));
}

/// Puts back the scale, the pivot and the opacity the window had at rest.
fn write_rest(rt: &Runtime, client: u64, rest: &Rest) {
    nodes::write_triple(&rt.g, client, "scale", rest.scale, [1.0; 3]);
    nodes::write_num(&rt.g, client, "pivot_x", rest.pivot[0]);
    nodes::write_num(&rt.g, client, "pivot_y", rest.pivot[1]);
    nodes::write_num(&rt.g, client, "opacity", rest.opacity);
}

/// Shows or hides the window as the layout pass does, so the pass finds nothing left to write.
fn show(rt: &Runtime, client: u64, shown: bool) {
    let Some(std) = find(rt.ctx) else {
        return;
    };
    if let Ok(mut st) = std.st.try_borrow_mut() {
        st.write_shown(client, shown);
    }
}

/// Whether a motion of `client` can play from where it stands: the window is shown on the workspace on show and its layout shows it.
fn playable(rt: &Runtime, client: u64, way: Way) -> bool {
    let hidden = nodes::flag(&rt.g, client, "minimised");
    let wanted = match way {
        Way::Minimising => !hidden && nodes::visible(&rt.g, client),
        Way::Restoring => hidden,
    };
    wanted
        && on_active_workspace(rt, client)
        && look(rt.ctx, |st| {
            Ok(st.rec.get(&client).and_then(|rec| rec.shown_by_layout).unwrap_or(true))
        })
        .unwrap_or(false)
}

/// Starts the motion of `client` in `way`, or turns round the one that plays the other way, from where it is. False, with nothing
/// written, when the window changes at once instead: the setting is off, motion is reduced, or the window is not shown. A restore
/// that plays has written `minimised` false and shown the window.
fn start(rt: &Rc<Runtime>, client: u64, way: Way) -> bool {
    let settings = super::wm_settings(rt.ctx);
    let full_ms = crate::animation::engine::motion(&rt.g, settings.maximise_ms);
    if !settings.maximise_motion || full_ms <= 0.0 {
        return false;
    }
    let now = rt.core_now();
    let tuck = match tuck_of(rt, client) {
        Some(playing) if playing.way == way => return true,
        // A turn round: from the step last written, over the share of the duration left to cover.
        Some(playing) => {
            let at = if playing.stepped.is_finite() {
                playing.stepped
            } else {
                now
            };
            Tuck {
                way,
                leg: playing.leg.toward(way.end(), at, now, full_ms),
                owner: token(rt),
                stepped: f64::NEG_INFINITY,
                ..playing
            }
        }
        None => {
            if !playable(rt, client, way) {
                return false;
            }
            let Some((scale, pivot)) = tucked_look(rt, client) else {
                return false;
            };
            Tuck {
                way,
                scale,
                pivot,
                rest: rest_of(rt, client),
                leg: Leg {
                    from: 1.0 - way.end(),
                    to: way.end(),
                    started: now,
                    ms: full_ms,
                    curve: settings.maximise_easing,
                },
                owner: token(rt),
                stepped: f64::NEG_INFINITY,
            }
        }
    };
    if way == Way::Restoring && tuck_of(rt, client).is_none() {
        // The window comes back tucked, in the write that shows it, so no frame shows it anywhere else.
        write_look(rt, client, &tuck, 1.0);
        nodes::write_flag(&rt.g, client, "minimised", false);
        show(rt, client, true);
    }
    put(rt, client, Some(tuck));
    let mut playing = rt.policy.borrow_mut();
    if !playing.tucks.contains(&client) {
        playing.tucks.push(client);
    }
    drop(playing);
    rt.schedule();
    true
}

/// Starts the minimise motion of `client`, or turns a restore round. False when the window is minimised at once instead: the caller
/// writes the flag.
pub(super) fn minimise(rt: &Rc<Runtime>, client: u64) -> bool {
    start(rt, client, Way::Minimising)
}

/// Starts the restore motion of `client`, or turns a minimise round. False when the window is restored at once instead: the caller
/// writes the flag.
pub(super) fn restore(rt: &Rc<Runtime>, client: u64) -> bool {
    start(rt, client, Way::Restoring)
}

/// Ends the motion of `client` where it was going: a minimised window is hidden with its flag and its own look back, a restored one
/// has its own look back.
fn finish(rt: &Runtime, client: u64, tuck: &Tuck) {
    write_rest(rt, client, &tuck.rest);
    if tuck.way == Way::Minimising {
        show(rt, client, false);
        nodes::write_flag(&rt.g, client, "minimised", true);
    }
}

/// Writes one step of each motion this runtime plays, at most once a frame, and the end exactly at a leg's end.
pub(crate) fn turn(rt: &Rc<Runtime>) {
    let clients = rt.policy.borrow().tucks.clone();
    if clients.is_empty() {
        return;
    }
    let now = rt.core_now();
    let mut kept = Vec::with_capacity(clients.len());
    for client in clients {
        let Some(mut tuck) = tuck_of(rt, client).filter(|tuck| tuck.owner == token(rt)) else {
            continue;
        };
        if !alive(rt, client) {
            put(rt, client, None);
            continue;
        }
        // Something else minimised the window (the flag is false while a motion plays either way): it has nothing left to play.
        if nodes::flag(&rt.g, client, "minimised") {
            put(rt, client, None);
            write_rest(rt, client, &tuck.rest);
            continue;
        }
        if tuck.leg.over(now) {
            put(rt, client, None);
            finish(rt, client, &tuck);
            continue;
        }
        if now - tuck.stepped >= FRAME_MS {
            tuck.stepped = now;
            write_look(rt, client, &tuck, tuck.leg.progress(now));
        }
        put(rt, client, Some(tuck));
        kept.push(client);
    }
    rt.policy.borrow_mut().tucks = kept;
}

/// Whether the runtime has to run every frame: a motion it writes plays.
pub(crate) fn polls(rt: &Runtime) -> bool {
    !rt.policy.borrow().tucks.is_empty()
}

/// The generation ended: each motion it wrote ends where it was going.
pub(crate) fn end(rt: &Runtime) {
    let clients = std::mem::take(&mut rt.policy.borrow_mut().tucks);
    for client in clients {
        if let Some(tuck) = tuck_of(rt, client).filter(|tuck| tuck.owner == token(rt)) {
            put(rt, client, None);
            if alive(rt, client) {
                finish(rt, client, &tuck);
            }
        }
    }
}
