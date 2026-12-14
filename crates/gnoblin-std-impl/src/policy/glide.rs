//! The motion of maximise and unmaximise (`window_state.maximise_motion`): a window that maximises grows from its rectangle to the
//! work area, and one that unmaximises shrinks back to the rectangle it floated at, over [`FULL_MS`] on an ease-out curve.
//!
//! What moves is the window's rectangle: the library writes it once a frame ([`FRAME_MS`]) as a resize drag does, so the client is
//! configured with each size and draws it when it can (a terminal in whole cells), and a frame a plugin draws round the window
//! follows its node. The `maximised` flag changes when the motion starts, so the client and every plugin know at once where the
//! window is going. The last write is the target exactly, made again [`SETTLE_MS`] later in case a late answer of the client to a
//! step took its place.
//!
//! A turn while a motion plays reverses it from where it is: the motion is a progress from 0 (floating) to 1 (maximised), and the
//! new leg starts at the progress reached and takes the share of [`FULL_MS`] left to cover, so a window that had grown a quarter
//! of the way shrinks back in a quarter of the time. While it grows, the maximised end follows the work area, so a bar that comes
//! or goes meanwhile moves where it lands.
//!
//! The motion is the library's, shared by the plugins of a session: a window one plugin maximised (a titlebar's button) is
//! turned back by another (a key), and the runtime that started the last leg writes the steps. Under reduced motion, with the
//! setting off, and for the ways out that follow the pointer (the move binding, a titlebar drag), the rectangle lands at once.

use std::rc::Rc;

use gnoblin_core::host::Rect;

use super::stack::alive;
use crate::floating::{shrink, whole_pixels};
use crate::nodes;
use crate::object::record::look;
use crate::runtime::Runtime;
use crate::state::find;

/// How long a whole maximise or unmaximise takes, in milliseconds: the overview's motion.
pub(crate) const FULL_MS: f64 = 250.0;

/// The least time between two steps, in milliseconds: one frame at 60 Hz, the rate of a resize drag.
const FRAME_MS: f64 = 16.0;

/// How long after a leg's end its target is written once more, in milliseconds. The client may still answer the size of the step
/// before the last when the target is written, and the compositor gives the window the size the client drew when that answer is the
/// newest it knows of; the second write, once that answer is in, leaves the window on the target. A floating target is a size the
/// client drew before and a maximised one is filled exactly, so the second write is never one the client rounds again.
const SETTLE_MS: f64 = 50.0;

/// The ease-out curve: fast away, slow into place.
fn ease_out(t: f64) -> f64 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// One leg of the motion: the progress from `from` to `to` over `ms`, from `started`, on the core's clock.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Leg {
    from: f64,
    to: f64,
    started: f64,
    ms: f64,
}

impl Leg {
    /// How far the motion has come at `now`.
    fn progress(&self, now: f64) -> f64 {
        if self.ms <= 0.0 {
            return self.to;
        }
        self.from + (self.to - self.from) * ease_out((now - self.started) / self.ms)
    }

    /// The leg from where this one is at `now` to `to`, over the share of `full_ms` left to cover.
    fn toward(&self, to: f64, now: f64, full_ms: f64) -> Leg {
        let from = self.progress(now);
        Leg {
            from,
            to,
            started: now,
            ms: (to - from).abs() * full_ms,
        }
    }

    /// Whether the leg has played to its end at `now`.
    fn over(&self, now: f64) -> bool {
        now - self.started >= self.ms
    }
}

/// A window's maximise or unmaximise as it plays, kept in the library's record of the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Glide {
    /// The rectangle the window floats at: progress 0.
    floating: Rect,
    /// The rectangle maximised: progress 1.
    maximised: Rect,
    leg: Leg,
    /// The runtime that writes the steps (`Rc::as_ptr` of it).
    owner: usize,
    /// When the last step was written.
    stepped: f64,
    /// When the leg ended and its target was written, while the motion waits [`SETTLE_MS`] to write it once more.
    landed: Option<f64>,
}

impl Glide {
    /// The rectangle at progress `progress`, at whole pixels.
    fn at(&self, progress: f64) -> Rect {
        let (a, b) = (&self.floating, &self.maximised);
        let mix = |from: f64, to: f64| from + (to - from) * progress;
        whole_pixels(&Rect::new(
            mix(a.x, b.x),
            mix(a.y, b.y),
            mix(a.width, b.width),
            mix(a.height, b.height),
        ))
    }

    /// The rectangle the leg ends at.
    fn target(&self) -> Rect {
        if self.leg.to >= 1.0 {
            self.maximised
        } else {
            self.floating
        }
    }
}

/// The token of `rt` that marks the motions it writes.
fn token(rt: &Runtime) -> usize {
    std::ptr::from_ref(rt) as usize
}

/// The motion `client` plays, if any.
fn glide_of(rt: &Runtime, client: u64) -> Option<Glide> {
    let std = find(rt.ctx)?;
    let st = std.st.try_borrow().ok()?;
    st.rec.get(&client).and_then(|rec| rec.glide)
}

/// Puts `glide` in the record of `client`, or takes the motion out with `None`. The motion is no change the layout pass needs to
/// hear of, so no turn of the library is asked for.
fn put(rt: &Runtime, client: u64, glide: Option<Glide>) {
    let Some(std) = find(rt.ctx) else {
        return;
    };
    if let Ok(mut st) = std.st.try_borrow_mut()
        && let Some(rec) = st.rec.get_mut(&client)
    {
        rec.glide = glide;
    }
}

/// The rectangle `client` floats at while a motion plays: the floating end of the motion, which a maximise that turns an unmaximise
/// round keeps as the rectangle to go back to.
pub(super) fn floating_end(rt: &Runtime, client: u64) -> Option<Rect> {
    glide_of(rt, client).map(|glide| glide.floating)
}

/// The maximised end of the motion `client` plays: where a maximise that an unmaximise turns round was going.
pub(super) fn maximised_end(rt: &Runtime, client: u64) -> Option<Rect> {
    glide_of(rt, client).map(|glide| glide.maximised)
}

/// Ends the motion of `client` where it is, if one plays, and answers where it was going.
pub(super) fn take(rt: &Runtime, client: u64) -> Option<Rect> {
    let glide = glide_of(rt, client)?;
    put(rt, client, None);
    Some(glide.target())
}

/// Starts or turns round the motion of `client` from `floating` to `maximised` (`maximise` true) or back. False, with any motion of
/// the window ended where it is, when the rectangle lands at once instead: the setting is off or motion is reduced. The caller then
/// writes the target itself.
pub(super) fn begin(rt: &Rc<Runtime>, client: u64, maximise: bool, floating: Rect, maximised: Rect) -> bool {
    let full_ms = crate::animation::engine::motion(&rt.g, FULL_MS);
    if !super::wm_settings(rt.ctx).maximise_motion || full_ms <= 0.0 {
        put(rt, client, None);
        return false;
    }
    let now = rt.core_now();
    let to = if maximise { 1.0 } else { 0.0 };
    let leg = match glide_of(rt, client) {
        Some(playing) => playing.leg.toward(to, now, full_ms),
        None => Leg {
            from: 1.0 - to,
            to,
            started: now,
            ms: full_ms,
        },
    };
    put(
        rt,
        client,
        Some(Glide {
            floating,
            maximised,
            leg,
            owner: token(rt),
            stepped: f64::NEG_INFINITY,
            landed: None,
        }),
    );
    let mut playing = rt.policy.borrow_mut();
    if !playing.glides.contains(&client) {
        playing.glides.push(client);
    }
    drop(playing);
    rt.schedule();
    true
}

/// Ends the motion of `client` where it is, if one plays: what writes the rectangle next (a drag) takes it from there.
pub(crate) fn stop(rt: &Runtime, client: u64) {
    if glide_of(rt, client).is_some() {
        put(rt, client, None);
    }
}

/// Ends the motion of `client` at its target at once, if one plays.
pub(super) fn land(rt: &Runtime, client: u64) {
    if let Some(glide) = glide_of(rt, client) {
        put(rt, client, None);
        nodes::write_rect_all(&rt.g, client, &glide.target());
    }
}

/// The maximised end of `client`'s motion now: the work area of its output, less its frame.
fn maximised_now(rt: &Runtime, client: u64) -> Option<Rect> {
    look(rt.ctx, |st| {
        let inset = st.inset_of(client);
        Ok(st.work_area_of_client(client).map(|area| shrink(&area, &inset)))
    })
    .ok()
    .flatten()
}

/// Writes one step of each motion this runtime plays, at most once a frame, and the target exactly at a leg's end.
pub(crate) fn turn(rt: &Rc<Runtime>) {
    let clients = rt.policy.borrow().glides.clone();
    if clients.is_empty() {
        return;
    }
    let now = rt.core_now();
    let mut kept = Vec::with_capacity(clients.len());
    for client in clients {
        let Some(mut glide) = glide_of(rt, client).filter(|glide| glide.owner == token(rt)) else {
            continue;
        };
        if !alive(rt, client) {
            put(rt, client, None);
            continue;
        }
        // Something else took the window (fullscreen, a snap, a layout, a maximise or unmaximise with the motion switched off): the
        // motion ends where the window is.
        let maximising = glide.leg.to >= 1.0;
        let snapped = look(rt.ctx, |st| Ok(st.snap_of(client).is_some())).unwrap_or(false);
        if snapped
            || nodes::flag(&rt.g, client, "fullscreen")
            || nodes::flag(&rt.g, client, "tiled")
            || nodes::flag(&rt.g, client, "maximised") != maximising
        {
            put(rt, client, None);
            continue;
        }
        if maximising && let Some(area) = maximised_now(rt, client) {
            glide.maximised = area;
        }
        if glide.leg.over(now) {
            // Every side of the target, whatever the tree holds now: a step still on its way must not be the last word.
            match glide.landed {
                None => {
                    nodes::write_rect_all(&rt.g, client, &glide.target());
                    glide.landed = Some(now);
                }
                Some(landed) if now - landed >= SETTLE_MS => {
                    put(rt, client, None);
                    if nodes::rect_of(&rt.g, client) != glide.target() {
                        nodes::write_rect_all(&rt.g, client, &glide.target());
                    }
                    continue;
                }
                Some(_) => {}
            }
            put(rt, client, Some(glide));
            kept.push(client);
            continue;
        }
        if now - glide.stepped >= FRAME_MS {
            glide.stepped = now;
            nodes::write_rect(&rt.g, client, &glide.at(glide.leg.progress(now)));
        }
        put(rt, client, Some(glide));
        kept.push(client);
    }
    rt.policy.borrow_mut().glides = kept;
}

/// Whether the runtime has to run every frame: a motion it writes plays.
pub(crate) fn polls(rt: &Runtime) -> bool {
    !rt.policy.borrow().glides.is_empty()
}

/// The generation ended: each motion it wrote lands at its target.
pub(crate) fn end(rt: &Runtime) {
    let clients = std::mem::take(&mut rt.policy.borrow_mut().glides);
    for client in clients {
        if glide_of(rt, client).is_some_and(|glide| glide.owner == token(rt)) {
            land(rt, client);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glide(leg: Leg) -> Glide {
        Glide {
            floating: Rect::new(100.0, 100.0, 400.0, 300.0),
            maximised: Rect::new(0.0, 30.0, 1024.0, 682.0),
            leg,
            owner: 0,
            stepped: 0.0,
            landed: None,
        }
    }

    #[test]
    fn a_leg_plays_the_ease_out_curve_from_its_start_to_its_end() {
        let leg = Leg {
            from: 0.0,
            to: 1.0,
            started: 1000.0,
            ms: FULL_MS,
        };
        assert_eq!(leg.progress(1000.0), 0.0);
        let half = leg.progress(1125.0);
        assert!((half - 0.875).abs() < 1e-9, "most of the way at half the time: {half}");
        assert_eq!(leg.progress(1250.0), 1.0);
        assert_eq!(leg.progress(2000.0), 1.0, "it stays at its end");
        assert!(leg.over(1250.0) && !leg.over(1249.0));
    }

    #[test]
    fn turning_round_starts_where_it_is_and_takes_the_share_of_the_time_it_has_come() {
        let growing = Leg {
            from: 0.0,
            to: 1.0,
            started: 0.0,
            ms: FULL_MS,
        };
        let reached = growing.progress(40.0);
        let shrinking = growing.toward(0.0, 40.0, FULL_MS);
        assert_eq!(shrinking.progress(40.0), reached, "no jump");
        assert!((shrinking.ms - reached * FULL_MS).abs() < 1e-9);
        assert_eq!(shrinking.progress(40.0 + shrinking.ms), 0.0);
    }

    #[test]
    fn the_steps_are_whole_pixels_between_the_two_rectangles_and_the_ends_are_exact() {
        let playing = glide(Leg {
            from: 0.0,
            to: 1.0,
            started: 0.0,
            ms: FULL_MS,
        });
        assert_eq!(playing.at(0.0), playing.floating);
        assert_eq!(playing.at(1.0), playing.maximised);
        let middle = playing.at(0.5);
        assert_eq!(middle, Rect::new(50.0, 65.0, 712.0, 491.0));
        assert_eq!(playing.target(), playing.maximised);
    }
}
