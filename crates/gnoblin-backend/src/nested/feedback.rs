//! The parent's presentation feedback for the frames this session presents.
//!
//! A frame the session presents is shown by the parent, later and on the parent's clock. The session asks for the
//! parent's `wp_presentation` feedback on every frame its host queued and reports it through
//! [`Host::presented`](crate::Host::presented) when the parent answers: the time the parent's frame reached its
//! screen, the sequence and refresh period of that frame, and whether the parent said it was a vertical blank. The
//! session's own clients are then told the instants the parent gave and not the instant `render` returned.
//!
//! # Failure modes
//!
//! 1. **The parent answers a frame callback before it has shown the frame:** the next frame is presented while the
//!    last one's feedback is still on its way, so each output keeps a queue of frames in flight and reports them in the
//!    order they were presented ([`Flights`]).
//! 2. **The parent stamps its feedback on another clock:** a time is moved onto `CLOCK_MONOTONIC` by the offset
//!    between the two clocks read now ([`HostClock::to_monotonic`]); a clock that cannot be read is no clock at all and
//!    the backend reports no presentation ([`HostClock::from_wire`]).
//! 3. **A feedback that never arrives:** the queue is bounded, so a frame still unanswered when the queue is full is
//!    forgotten here and told `discarded` by the host ([`Flights::begin`]), and its late answer is ignored.
//! 4. **Answers out of order:** an answer is kept against its frame and reported only when every older frame is
//!    answered, so the host's queue and this one never disagree about which frame an answer is for
//!    ([`Flights::take_ready`]).

use std::collections::VecDeque;
use std::time::Duration;

use rustix::time::{ClockId, clock_gettime};

use crate::Presentation;

/// How many frames of one output may wait for the parent's feedback at once ([`crate::Backend::presentation_depth`]).
/// A parent that answers a frame callback when it composes the frame and the feedback when the screen shows it has two
/// in flight; the rest is room for a parent that is a frame or two behind.
pub(crate) const PRESENTATION_DEPTH: usize = 4;

/// The clock a parent states its feedback times on, by the id of `wp_presentation.clock_id`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum HostClock {
    /// `CLOCK_MONOTONIC`, the clock the session's own feedback is on.
    Monotonic,
    /// Another clock this system can read.
    Other(ClockId),
}

impl HostClock {
    /// The clock `id` names (a Linux clock id), or [`None`] for one that cannot be moved onto `CLOCK_MONOTONIC`.
    pub(crate) fn from_wire(id: u32) -> Option<Self> {
        match id {
            1 => Some(Self::Monotonic),
            0 => Some(Self::Other(ClockId::Realtime)),
            4 => Some(Self::Other(ClockId::MonotonicRaw)),
            5 => Some(Self::Other(ClockId::RealtimeCoarse)),
            6 => Some(Self::Other(ClockId::MonotonicCoarse)),
            7 => Some(Self::Other(ClockId::Boottime)),
            _ => None,
        }
    }

    /// `time`, read on this clock, as `CLOCK_MONOTONIC`.
    pub(crate) fn to_monotonic(self, time: Duration) -> Duration {
        match self {
            Self::Monotonic => time,
            Self::Other(id) => rebase(time, now(id), now(ClockId::Monotonic)),
        }
    }
}

/// The reading of a clock, as a duration since its epoch.
fn now(id: ClockId) -> Duration {
    let reading = clock_gettime(id);
    Duration::new(
        u64::try_from(reading.tv_sec).unwrap_or(0),
        u32::try_from(reading.tv_nsec).unwrap_or(0),
    )
}

/// `time` on a clock that reads `clock_now` where `CLOCK_MONOTONIC` reads `monotonic_now`, as `CLOCK_MONOTONIC`. A
/// time that would come before the monotonic clock's start is its start.
pub(crate) fn rebase(time: Duration, clock_now: Duration, monotonic_now: Duration) -> Duration {
    let nanos = |value: Duration| i128::try_from(value.as_nanos()).unwrap_or(i128::MAX);
    let moved = nanos(time) - (nanos(clock_now) - nanos(monotonic_now));
    Duration::from_nanos(u64::try_from(moved.max(0)).unwrap_or(u64::MAX))
}

/// One frame presented to the parent and what became of its feedback.
struct Flight {
    /// Which frame, as the feedback request's user data names it.
    serial: u64,
    /// The parent's answer: [`None`] while it has not come, `Some(None)` for a frame it discarded.
    answer: Option<Option<Presentation>>,
}

/// The frames of one output that were presented to the parent and are not reported to the host yet, oldest first.
#[derive(Default)]
pub(crate) struct Flights {
    queue: VecDeque<Flight>,
    next: u64,
}

impl Flights {
    /// A frame is being presented and its feedback asked for: its serial. When `depth` frames already wait the oldest is
    /// forgotten, because the host forgets it too when it queues this one ([`crate::Backend::presentation_depth`]).
    pub(crate) fn begin(&mut self, depth: usize) -> u64 {
        while self.queue.len() >= depth.max(1) {
            self.queue.pop_front();
        }
        let serial = self.next;
        self.next += 1;
        self.queue.push_back(Flight { serial, answer: None });
        serial
    }

    /// The parent answered the frame `serial`: shown at `answer`, or discarded. An answer for a frame that is forgotten
    /// is ignored.
    pub(crate) fn answer(&mut self, serial: u64, answer: Option<Presentation>) {
        if let Some(flight) = self.queue.iter_mut().find(|flight| flight.serial == serial) {
            flight.answer = Some(answer);
        }
    }

    /// The oldest frame's answer when it has come, which the host is told next; [`None`] when nothing waits or the
    /// oldest frame is not answered yet.
    pub(crate) fn take_ready(&mut self) -> Option<Option<Presentation>> {
        self.queue.front()?.answer?;
        self.queue.pop_front()?.answer
    }

    /// How many frames wait.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.queue.len()
    }
}

/// The refresh period a parent's `presented` event states, in nanoseconds (zero: it states none).
pub(crate) fn refresh_period(refresh_ns: u32) -> Option<Duration> {
    (refresh_ns > 0).then(|| Duration::from_nanos(u64::from(refresh_ns)))
}

/// A refresh period as the millihertz a mode states it in, rounded to the nearest.
pub(crate) fn period_mhz(period: Duration) -> u32 {
    let nanos = period.as_nanos().max(1);
    u32::try_from((1_000_000_000_000_u128 + nanos / 2) / nanos).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(millis: u64) -> Presentation {
        Presentation {
            time: Duration::from_millis(millis),
            sequence: millis,
            hardware_clock: true,
            refresh: Some(Duration::from_nanos(6_944_444)),
            vsync: true,
        }
    }

    #[test]
    fn monotonic_is_the_session_clock_and_an_unreadable_clock_is_none() {
        assert_eq!(HostClock::from_wire(1), Some(HostClock::Monotonic));
        assert_eq!(
            HostClock::Monotonic.to_monotonic(Duration::from_secs(5)),
            Duration::from_secs(5)
        );
        assert!(HostClock::from_wire(2).is_none(), "a process CPU clock is no wall time");
        assert!(HostClock::from_wire(99).is_none());
    }

    #[test]
    fn a_time_on_another_clock_moves_by_the_offset_between_them() {
        // Realtime reads 1000 s where monotonic reads 400 s: a stamp of 990 s is 390 s monotonic.
        let moved = rebase(
            Duration::from_secs(990),
            Duration::from_secs(1000),
            Duration::from_secs(400),
        );
        assert_eq!(moved, Duration::from_secs(390));
        // A clock behind the monotonic one moves forward.
        let moved = rebase(
            Duration::from_secs(90),
            Duration::from_secs(100),
            Duration::from_secs(400),
        );
        assert_eq!(moved, Duration::from_secs(390));
        // And a stamp from before the monotonic clock started is its start, not a wrapped number.
        assert_eq!(
            rebase(
                Duration::from_secs(1),
                Duration::from_secs(1000),
                Duration::from_secs(400)
            ),
            Duration::ZERO
        );
    }

    #[test]
    fn the_real_boottime_clock_moves_to_within_a_moment_of_monotonic() {
        let clock = HostClock::from_wire(7).expect("boottime is readable");
        let moved = clock.to_monotonic(now(ClockId::Boottime));
        let monotonic = now(ClockId::Monotonic);
        let apart = moved.abs_diff(monotonic);
        assert!(apart < Duration::from_secs(1), "{moved:?} against {monotonic:?}");
    }

    #[test]
    fn a_refresh_period_is_a_rate_in_millihertz() {
        assert_eq!(period_mhz(Duration::from_nanos(6_944_444)), 144_000);
        assert_eq!(period_mhz(Duration::from_nanos(20_000_000)), 50_000);
        assert_eq!(period_mhz(Duration::from_nanos(16_666_667)), 60_000);
        assert_eq!(refresh_period(0), None, "a parent that states none states none");
        assert_eq!(refresh_period(20_000_000), Some(Duration::from_millis(20)));
    }

    #[test]
    fn frames_are_reported_in_the_order_they_were_presented() {
        let mut flights = Flights::default();
        let first = flights.begin(4);
        let second = flights.begin(4);
        flights.answer(second, Some(shown(2)));
        assert_eq!(
            flights.take_ready(),
            None,
            "the second is answered, the first is not: nothing is reported"
        );
        flights.answer(first, Some(shown(1)));
        assert_eq!(flights.take_ready(), Some(Some(shown(1))));
        assert_eq!(flights.take_ready(), Some(Some(shown(2))));
        assert_eq!(flights.take_ready(), None);
    }

    #[test]
    fn a_discarded_frame_is_reported_as_none() {
        let mut flights = Flights::default();
        let serial = flights.begin(4);
        flights.answer(serial, None);
        assert_eq!(flights.take_ready(), Some(None));
    }

    #[test]
    fn a_full_queue_forgets_its_oldest_frame_and_ignores_its_late_answer() {
        let mut flights = Flights::default();
        let oldest = flights.begin(2);
        let middle = flights.begin(2);
        let newest = flights.begin(2);
        assert_eq!(flights.len(), 2, "the oldest made room");
        flights.answer(oldest, Some(shown(1)));
        assert_eq!(flights.take_ready(), None, "the forgotten frame answers nothing");
        flights.answer(middle, Some(shown(2)));
        flights.answer(newest, Some(shown(3)));
        assert_eq!(flights.take_ready(), Some(Some(shown(2))));
        assert_eq!(flights.take_ready(), Some(Some(shown(3))));
    }
}
