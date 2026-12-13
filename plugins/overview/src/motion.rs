//! The overview's one motion: how far it has come between the desktop (`0`, each window in its own place) and the cards (`1`,
//! each window on its workspace's card), and where it is heading.
//!
//! Opening heads for `1` and closing for `0`. A toggle while it plays turns it round from where it is: the next leg starts at the
//! progress reached and takes the share of [`FULL_S`] that is left to cover, so a tap a quarter of the way in comes back in a
//! quarter of the time. Every leg plays the same ease-out curve ([`curve`]), which the compositor plays too: the plugin writes
//! each node's end value as a timed write over the leg's seconds, and the compositor starts each from where the node is drawn,
//! so no leg starts with a jump.

use std::time::{Duration, Instant};

/// How long a whole opening or closing takes, in seconds.
pub(crate) const FULL_S: f64 = 0.25;

/// The ease-out curve as samples spread evenly over a leg: fast away, slow into place.
pub(crate) fn curve() -> Vec<f64> {
    (0..=SAMPLES)
        .map(|step| ease_out(f64::from(step) / f64::from(SAMPLES)))
        .collect()
}

/// How many steps [`curve`] has.
const SAMPLES: u32 = 16;

fn ease_out(t: f64) -> f64 {
    1.0 - (1.0 - t).powi(3)
}

/// The curve at `t` from 0 to 1, between its samples as the compositor plays it: straight from one to the next.
fn sampled(t: f64) -> f64 {
    let at = t.clamp(0.0, 1.0) * f64::from(SAMPLES);
    let step = at.floor();
    let (from, to) = (
        ease_out(step / f64::from(SAMPLES)),
        ease_out((step + 1.0).min(f64::from(SAMPLES)) / f64::from(SAMPLES)),
    );
    from + (to - from) * (at - step)
}

/// One leg of the motion: from `from` to `to` over `seconds`, from `started`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Motion {
    from: f64,
    to: f64,
    started: Instant,
    seconds: f64,
}

impl Motion {
    /// Still at `at`.
    pub(crate) fn rest(at: f64, now: Instant) -> Motion {
        Motion {
            from: at,
            to: at,
            started: now,
            seconds: 0.0,
        }
    }

    /// How far it has come at `now`.
    pub(crate) fn progress(&self, now: Instant) -> f64 {
        if self.seconds <= 0.0 {
            return self.to;
        }
        let t = now.saturating_duration_since(self.started).as_secs_f64() / self.seconds;
        self.from + (self.to - self.from) * sampled(t)
    }

    /// The leg from where it is at `now` to `to`, over the share of [`FULL_S`] left to cover.
    pub(crate) fn toward(&self, to: f64, now: Instant) -> Motion {
        let from = self.progress(now);
        Motion {
            from,
            to,
            started: now,
            seconds: (to - from).abs() * FULL_S,
        }
    }

    /// How long the leg plays, in seconds: zero for one that is already there.
    pub(crate) fn seconds(&self) -> f64 {
        self.seconds
    }

    /// How long the leg has left to play at `now`.
    pub(crate) fn left(&self, now: Instant) -> Duration {
        (self.started + Duration::from_secs_f64(self.seconds)).saturating_duration_since(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn a_leg_plays_the_curve_from_its_start_to_its_end() {
        let now = Instant::now();
        let opening = Motion::rest(0.0, now).toward(1.0, now);
        assert_eq!(opening.seconds(), FULL_S);
        assert_eq!(opening.progress(now), 0.0);
        let half = opening.progress(now + ms(125));
        assert!(
            (half - 0.875).abs() < 0.01,
            "ease-out: most of the way at half the time: {half}"
        );
        assert_eq!(opening.progress(now + ms(250)), 1.0);
        assert_eq!(opening.progress(now + ms(900)), 1.0, "it stays at its end");
        assert_eq!(opening.left(now + ms(100)), ms(150));
    }

    #[test]
    fn turning_round_starts_where_it_is_and_takes_the_share_of_the_time_it_has_come() {
        let now = Instant::now();
        let opening = Motion::rest(0.0, now).toward(1.0, now);
        let later = now + ms(50);
        let reached = opening.progress(later);
        let closing = opening.toward(0.0, later);
        assert_eq!(closing.progress(later), reached, "no jump");
        assert!((closing.seconds() - reached * FULL_S).abs() < 1e-9);
        let again = closing.toward(1.0, later + ms(10));
        assert!(again.progress(later + ms(10)) < reached, "it had turned back a little");
        assert!(again.seconds() < FULL_S);
    }

    #[test]
    fn a_leg_to_where_it_is_takes_no_time() {
        let now = Instant::now();
        let open = Motion::rest(1.0, now);
        assert_eq!(open.toward(1.0, now).seconds(), 0.0);
        assert_eq!(open.left(now), Duration::ZERO);
    }

    #[test]
    fn the_samples_are_the_curve_the_progress_follows() {
        let samples = curve();
        assert_eq!(samples.first(), Some(&0.0));
        assert_eq!(samples.last(), Some(&1.0));
        for (step, sample) in samples.iter().enumerate() {
            assert!((sampled(step as f64 / f64::from(SAMPLES)) - sample).abs() < 1e-12);
        }
    }
}
