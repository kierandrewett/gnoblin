//! The motion of maximise and unmaximise (`window_state.maximise_motion`): a window that maximises grows from its rectangle to the
//! work area, and one that unmaximises shrinks back to the rectangle it floated at, over `window_state.maximise_duration` on the curve
//! of `window_state.maximise_easing` ([`DEFAULT_MS`] on [`Curve::EaseOutCubic`] when a plugin says nothing).
//!
//! What moves is the window's presented rectangle, which the compositor draws from its own clock: the library writes the target
//! rectangle once, as a timed write of `x`, `y`, `width` and `height` along the curve, and the compositor draws the window's picture
//! stretched from the rectangle it shows now to the target on every frame ([`crate::nodes::write_rect_timed`]). The client is asked
//! for the final size at once and draws it when it can, so the motion plays on the curve however slowly the client redraws, and a
//! frame a plugin draws round the window follows the presented rectangle. The `maximised` flag changes when the motion starts, so the
//! client and every plugin know at once where the window is going.
//!
//! A turn while a motion plays reverses it from the rectangle shown: the compositor starts the new timed write from the drawn
//! rectangle, and the motion is a progress from 0 (floating) to 1 (maximised), kept here only to say how much of the duration the new
//! leg takes: a window that had grown a quarter of the way shrinks back in a quarter of the time. While it grows, the maximised end
//! follows the work area, so a bar that comes or goes meanwhile moves where it lands.
//!
//! The motion is the library's, shared by the plugins of a session: a window one plugin maximised (a titlebar's button) is turned
//! back by another (a key). Under reduced motion no motion plays: the rectangle lands at once, and the compositor shows it in the first
//! frame, the client's picture stretched to it until the client draws that size ([`land_presented`]). With the setting off, and for the
//! ways out that follow the pointer (the move binding, a titlebar drag), the rectangle lands at once as a plain write.

use std::rc::Rc;

use gnoblin_core::host::Rect;

use super::stack::alive;
use crate::floating::{shrink, whole_pixels};
use crate::nodes;
use crate::object::record::look;
use crate::runtime::Runtime;
use crate::state::find;

/// How long a whole maximise or unmaximise takes when no plugin says, in milliseconds: the overview's motion.
pub(crate) const DEFAULT_MS: f64 = 250.0;

/// What `window_state.maximise_duration` takes, in milliseconds: the `range` of the property in `policy.toml`. The setter refuses a
/// value outside it, whoever writes it.
pub(crate) const DURATION_RANGE_MS: std::ops::RangeInclusive<f64> = 1.0..=10_000.0;

/// How many steps of time the curve of a timed write is sampled in: 64 steps, 65 samples with the start. The compositor draws a straight
/// line between two samples, so the steepest start (ease-out-expo) is within a pixel of the curve on a screen-wide move.
pub(crate) const SAMPLES: usize = 64;

/// How the progress of a motion follows time: `window_state.maximise_easing`. Each maps time from 0 to 1 onto progress from 0 to 1
/// and is exact at both ends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Curve {
    /// Constant speed.
    Linear,
    /// `1 - (1 - t)^2`: fast away, slow into place.
    EaseOutQuad,
    /// `1 - (1 - t)^3`: faster away, slower into place.
    #[default]
    EaseOutCubic,
    /// `1 - 2^(-10 t)`, and 1 at the end: nearly all of the way in the first third.
    EaseOutExpo,
}

impl Curve {
    /// The curve of a `motion_easing` value (counted from 1 in the catalog's order), if it is one.
    pub(crate) fn from_enum(value: u32) -> Option<Curve> {
        Some(match value {
            super::EASING_LINEAR => Curve::Linear,
            super::EASING_EASE_OUT_QUAD => Curve::EaseOutQuad,
            super::EASING_EASE_OUT_CUBIC => Curve::EaseOutCubic,
            super::EASING_EASE_OUT_EXPO => Curve::EaseOutExpo,
            _ => return None,
        })
    }

    /// The `motion_easing` value of the curve.
    pub(crate) fn to_enum(self) -> u32 {
        match self {
            Curve::Linear => super::EASING_LINEAR,
            Curve::EaseOutQuad => super::EASING_EASE_OUT_QUAD,
            Curve::EaseOutCubic => super::EASING_EASE_OUT_CUBIC,
            Curve::EaseOutExpo => super::EASING_EASE_OUT_EXPO,
        }
    }

    /// The progress at time `t` (from 0 to 1; outside it is clamped).
    fn ease(self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Curve::Linear => t,
            Curve::EaseOutQuad => 1.0 - (1.0 - t).powi(2),
            Curve::EaseOutCubic => 1.0 - (1.0 - t).powi(3),
            Curve::EaseOutExpo if t >= 1.0 => 1.0,
            Curve::EaseOutExpo => 1.0 - 2f64.powf(-10.0 * t),
        }
    }

    /// The curve as the samples a timed write carries: progress from 0 to 1 at [`SAMPLES`] evenly spaced steps of time, exact at both ends.
    pub(crate) fn samples(self) -> Vec<f64> {
        (0..=SAMPLES)
            .map(|step| self.ease(step as f64 / SAMPLES as f64))
            .collect()
    }
}

/// One leg of the motion: the progress from `from` to `to` over `ms`, from `started`, on the core's clock, along `curve`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Leg {
    pub(super) from: f64,
    pub(super) to: f64,
    pub(super) started: f64,
    pub(super) ms: f64,
    pub(super) curve: Curve,
}

impl Leg {
    /// How far the motion has come at `now`.
    pub(super) fn progress(&self, now: f64) -> f64 {
        if self.ms <= 0.0 {
            return self.to;
        }
        self.from + (self.to - self.from) * self.curve.ease((now - self.started) / self.ms)
    }

    /// The leg from where this one was at `at` to `to`, starting `now`, over the share of `full_ms` left to cover, on the same curve.
    pub(super) fn toward(&self, to: f64, at: f64, now: f64, full_ms: f64) -> Leg {
        let from = self.progress(at);
        Leg {
            from,
            to,
            started: now,
            ms: (to - from).abs() * full_ms,
            curve: self.curve,
        }
    }

    /// Whether the leg has played to its end at `now`.
    pub(super) fn over(&self, now: f64) -> bool {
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
    /// Where the presented rectangle is, which the compositor plays: this is the same curve on the core's clock.
    leg: Leg,
    /// The runtime that follows the motion (`Rc::as_ptr` of it).
    owner: usize,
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
pub(super) fn token(rt: &Runtime) -> usize {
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

/// Starts or turns round the motion of `client` from `floating` to `maximised` (`maximise` true) or back. Under reduced motion no
/// motion plays: any motion of the window ends, the rectangle is written to land at once ([`land_presented`]) and the answer is true.
/// False, with any motion of the window ended where it is, when the setting is off: the rectangle lands at once instead and the caller
/// writes the target itself.
pub(super) fn begin(rt: &Rc<Runtime>, client: u64, maximise: bool, floating: Rect, maximised: Rect) -> bool {
    let settings = super::wm_settings(rt.ctx);
    if !settings.maximise_motion {
        put(rt, client, None);
        return false;
    }
    let full_ms = crate::animation::engine::motion(&rt.g, settings.maximise_ms);
    if full_ms <= 0.0 {
        put(rt, client, None);
        land_presented(&rt.g, client, if maximise { &maximised } else { &floating });
        return true;
    }
    let now = rt.core_now();
    let to = if maximise { 1.0 } else { 0.0 };
    let leg = match glide_of(rt, client) {
        // The turn starts from the rectangle shown, which the compositor draws from its own clock on the same curve.
        Some(playing) => playing.leg.toward(to, now, now, full_ms),
        None => Leg {
            from: 1.0 - to,
            to,
            started: now,
            ms: full_ms,
            curve: settings.maximise_easing,
        },
    };
    let glide = Glide {
        floating,
        maximised,
        leg,
        owner: token(rt),
    };
    put(rt, client, Some(glide));
    // The target is written once: the compositor plays it from the rectangle drawn now.
    nodes::write_rect_timed(
        &rt.g,
        client,
        &whole_pixels(&glide.target()),
        leg.ms,
        &leg.curve.samples(),
    );
    let mut playing = rt.policy.borrow_mut();
    if !playing.glides.contains(&client) {
        playing.glides.push(client);
    }
    drop(playing);
    rt.schedule();
    true
}

/// Ends the motion of `client` where it is shown, if one plays: what writes the rectangle next (a drag) takes it from there. The
/// rectangle shown is written plainly, which ends the compositor's motion and has the client draw that size.
pub(crate) fn stop(rt: &Runtime, client: u64) {
    if let Some(glide) = glide_of(rt, client) {
        put(rt, client, None);
        nodes::write_rect_all(&rt.g, client, &glide.at(glide.leg.progress(rt.core_now())));
    }
}

/// Moves `client` to `rect` over the motion of `window_state.maximise_motion` when it is on and motion is not reduced. Under reduced
/// motion the window lands on `rect` at once ([`land_presented`]); with the setting off the library writes `rect` plainly. A snap to a
/// zone of the work area, and back out of it, moves this way. The compositor plays the move from the rectangle drawn now.
pub(crate) fn move_to(g: &gnoblin_core::host::Host, settings: &super::WmSettings, client: u64, rect: &Rect) {
    if !settings.maximise_motion {
        nodes::write_rect(g, client, rect);
        return;
    }
    let ms = crate::animation::engine::motion(g, settings.maximise_ms);
    if ms > 0.0 {
        nodes::write_rect_timed(g, client, &whole_pixels(rect), ms, &settings.maximise_easing.samples());
    } else {
        land_presented(g, client, rect);
    }
}

/// The length of the write of a rectangle that lands at once, in milliseconds: the shortest a timed write can be.
const LANDING_MS: f64 = 1.0;

/// Writes `rect` as the shortest timed write, for the window to land on it with no motion: the compositor lands a timed write at once
/// under reduced motion, and shows the rectangle in the first frame, the picture its client drew stretched to it until the client
/// draws that size. A plain write would leave the old picture at the new corner until then.
fn land_presented(g: &gnoblin_core::host::Host, client: u64, rect: &Rect) {
    nodes::write_rect_timed(g, client, &whole_pixels(rect), LANDING_MS, &Curve::Linear.samples());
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

/// Follows each motion this runtime plays: a leg that has run its time is over (the compositor lands the target exactly), and a
/// maximise follows the work area when it changes while the window grows.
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
        if glide.leg.over(now) {
            put(rt, client, None);
            continue;
        }
        if maximising
            && let Some(area) = maximised_now(rt, client)
            && area != glide.maximised
        {
            // A bar came or went: the rectangle drawn now goes on to the new work area over the time that is left.
            glide.maximised = area;
            let left = (glide.leg.ms - (now - glide.leg.started)).max(1.0);
            nodes::write_rect_timed(&rt.g, client, &whole_pixels(&area), left, &glide.leg.curve.samples());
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

    const FULL_MS: f64 = DEFAULT_MS;

    /// A leg of the whole motion up, from 0 at `started`, along `curve`.
    fn growing(started: f64, curve: Curve) -> Leg {
        Leg {
            from: 0.0,
            to: 1.0,
            started,
            ms: FULL_MS,
            curve,
        }
    }

    fn glide(leg: Leg) -> Glide {
        Glide {
            floating: Rect::new(100.0, 100.0, 400.0, 300.0),
            maximised: Rect::new(0.0, 30.0, 1024.0, 682.0),
            leg,
            owner: 0,
        }
    }

    #[test]
    fn a_leg_plays_the_ease_out_curve_from_its_start_to_its_end() {
        let leg = growing(1000.0, Curve::default());
        assert_eq!(leg.progress(1000.0), 0.0);
        let half = leg.progress(1125.0);
        assert!((half - 0.875).abs() < 1e-9, "most of the way at half the time: {half}");
        assert_eq!(leg.progress(1250.0), 1.0);
        assert_eq!(leg.progress(2000.0), 1.0, "it stays at its end");
        assert!(leg.over(1250.0) && !leg.over(1249.0));
    }

    #[test]
    fn each_curve_is_its_formula_and_exact_at_both_ends() {
        let at = |curve: Curve, t: f64| growing(0.0, curve).progress(t * FULL_MS);
        for curve in [
            Curve::Linear,
            Curve::EaseOutQuad,
            Curve::EaseOutCubic,
            Curve::EaseOutExpo,
        ] {
            assert_eq!(at(curve, 0.0), 0.0, "{curve:?} starts at 0");
            assert_eq!(at(curve, 1.0), 1.0, "{curve:?} ends at 1");
            assert_eq!(at(curve, 3.0), 1.0, "{curve:?} stays at 1 past its end");
        }
        for t in [0.1, 0.2, 0.25, 0.5, 0.75, 0.9] {
            assert!((at(Curve::Linear, t) - t).abs() < 1e-12);
            assert!((at(Curve::EaseOutQuad, t) - (1.0 - (1.0 - t) * (1.0 - t))).abs() < 1e-12);
            assert!((at(Curve::EaseOutCubic, t) - (1.0 - (1.0 - t).powi(3))).abs() < 1e-12);
            assert!((at(Curve::EaseOutExpo, t) - (1.0 - 2f64.powf(-10.0 * t))).abs() < 1e-12);
        }
        // The numbers a plugin that expects ease-out-quad can check by hand: 36 % of the way after a fifth of the time.
        assert!((at(Curve::EaseOutQuad, 0.2) - 0.36).abs() < 1e-12);
        assert!((at(Curve::EaseOutQuad, 0.5) - 0.75).abs() < 1e-12);
        assert!(
            at(Curve::EaseOutQuad, 0.2) < at(Curve::EaseOutCubic, 0.2),
            "quad is the gentler start"
        );
    }

    #[test]
    fn the_curves_are_the_values_of_the_motion_easing_enum_and_back() {
        for curve in [
            Curve::Linear,
            Curve::EaseOutQuad,
            Curve::EaseOutCubic,
            Curve::EaseOutExpo,
        ] {
            assert_eq!(Curve::from_enum(curve.to_enum()), Some(curve));
        }
        assert_eq!(Curve::from_enum(0), None);
        assert_eq!(Curve::from_enum(5), None);
        assert_eq!(Curve::default(), Curve::EaseOutCubic, "the documented default");
    }

    #[test]
    fn turning_round_starts_where_it_is_and_takes_the_share_of_the_time_it_has_come() {
        for curve in [Curve::EaseOutQuad, Curve::EaseOutCubic] {
            let growing = growing(0.0, curve);
            let reached = growing.progress(40.0);
            let shrinking = growing.toward(0.0, 40.0, 40.0, FULL_MS);
            assert_eq!(shrinking.curve, curve, "the leg back keeps the curve");
            assert_eq!(shrinking.progress(40.0), reached, "no jump");
            assert!((shrinking.ms - reached * FULL_MS).abs() < 1e-9);
            assert_eq!(shrinking.progress(40.0 + shrinking.ms), 0.0);
        }
    }

    #[test]
    fn turning_round_starts_from_the_step_last_written() {
        let growing = growing(0.0, Curve::default());
        let written = growing.progress(40.0);
        let shrinking = growing.toward(0.0, 40.0, 60.0, FULL_MS);
        assert_eq!(
            shrinking.progress(60.0),
            written,
            "it turns where the last step put the window, not where the leg got to since"
        );
        assert!((shrinking.ms - written * FULL_MS).abs() < 1e-9);
    }

    #[test]
    fn a_longer_duration_stretches_the_same_curve() {
        let long = Leg {
            ms: 1000.0,
            ..growing(0.0, Curve::EaseOutQuad)
        };
        let short = growing(0.0, Curve::EaseOutQuad);
        for t in [0.1, 0.4, 0.8] {
            assert!((long.progress(t * 1000.0) - short.progress(t * FULL_MS)).abs() < 1e-12);
        }
        assert!(long.over(1000.0) && !long.over(999.0));
    }

    #[test]
    fn the_default_duration_is_inside_the_range_the_setter_takes() {
        assert!(DURATION_RANGE_MS.contains(&DEFAULT_MS));
        assert_eq!((*DURATION_RANGE_MS.start(), *DURATION_RANGE_MS.end()), (1.0, 10_000.0));
    }

    #[test]
    fn the_steps_are_whole_pixels_between_the_two_rectangles_and_the_ends_are_exact() {
        let playing = glide(growing(0.0, Curve::default()));
        assert_eq!(playing.at(0.0), playing.floating);
        assert_eq!(playing.at(1.0), playing.maximised);
        let middle = playing.at(0.5);
        assert_eq!(middle, Rect::new(50.0, 65.0, 712.0, 491.0));
        assert_eq!(playing.target(), playing.maximised);
    }
}
