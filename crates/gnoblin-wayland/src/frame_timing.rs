//! The timing of each output's presented frames: how long the frame took to draw, when it reached the screen, how long
//! after the frame before it, and whether it missed a refresh.
//!
//! The draw time is measured around `Backend::render` in the frame loop (`frame.rs`), for a frame the host described as
//! changed and the backend drew. The presentation is the instant the frame reached the output: the kernel's flip time on a
//! backend that reports presentation (`Host::presented`), and the compositor's reading of `CLOCK_MONOTONIC` once the frame
//! is drawn on one whose frame is shown when it is drawn (headless, nested), the same instant `wp_presentation` feedback
//! carries. Each presented frame becomes one [`FrameTiming`], handed to [`State::frame_presented`], the one place every
//! reader of frame timing starts from.
//!
//! # Failure modes
//!
//! 1. **A frame that is never shown.** A flip that is discarded (a later frame queued first, the output gone) drops the
//!    draw time it waited with, so the next presentation is not credited with a draw it did not make.
//! 2. **An idle output.** Nothing is drawn, so nothing is measured or reported; the interval of the first frame after a
//!    pause spans the pause and is not counted as missed, because the output had nothing to show.
//! 3. **An output with no known refresh** (a mode of 0 mHz). Its frames have no `refresh` and are never counted missed.

use std::collections::BTreeMap;
use std::time::Duration;

use gnoblin_types::OutputId;
use gnoblin_wayland_protocols::wp_presentation_time::refresh_of;
use smithay::utils::{Clock, Monotonic};
use smithay::wayland::presentation::Refresh;

use crate::State;

/// A frame is counted missed when it reached the screen more than this many refresh periods after the frame before it.
const MISSED_PERIODS: f64 = 1.5;

/// How soon after the frame before was shown a draw must begin to count as drawn back to back, on an output whose mode
/// states no refresh rate.
const BACK_TO_BACK_UNKNOWN_REFRESH: Duration = Duration::from_millis(50);

/// One presented frame of one output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameTiming {
    /// The output the frame was shown on.
    pub output: OutputId,
    /// The frames presented on this output since it appeared, this one included (the first is 1).
    pub sequence: u64,
    /// The wall time `Backend::render` took for the frame: the compositor's own work and the renderer's submission.
    pub draw: Duration,
    /// When the frame reached the screen, in nanoseconds of `CLOCK_MONOTONIC`.
    pub presented_ns: u64,
    /// The time since the previous presentation of this output; `None` for the first.
    pub interval: Option<Duration>,
    /// The output's refresh period, from its mode; `None` when the mode states no rate.
    pub refresh: Option<Duration>,
    /// Whether the frame came more than one and a half refresh periods after the one before it although its draw began
    /// within one refresh period of that one's presentation: the output was drawing all along, and the display showed
    /// the frame before twice.
    pub missed: bool,
}

/// What the compositor keeps of one output's frame timing.
#[derive(Debug, Default)]
pub(crate) struct FrameTimingState {
    /// The draw time of each frame of this output that waits for its presentation, oldest first, and when its draw
    /// began, in nanoseconds of `CLOCK_MONOTONIC`. A backend that shows a frame when it is drawn has at most one, and
    /// one that reports presentation has as many as it has frames in flight.
    pending: std::collections::VecDeque<(Duration, u64)>,
    /// The last presented frame.
    last: Option<FrameTiming>,
    /// What the output's frames add up to, for the screen node (`frame_stats.rs`).
    stats: crate::frame_stats::FrameStats,
}

impl State {
    /// Records that the backend drew a changed frame of `output` in `draw`, which ended now and waits for its
    /// presentation.
    pub(crate) fn frame_drawn(&mut self, output: OutputId, draw: Duration) {
        let ended = monotonic_ns(Clock::<Monotonic>::new().now().into());
        let started = ended.saturating_sub(u64::try_from(draw.as_nanos()).unwrap_or(u64::MAX));
        self.frame_timing
            .entry(output)
            .or_default()
            .pending
            .push_back((draw, started));
    }

    /// The frame `output` just drew is not queued for a presentation (the backend kept it waiting), so its draw time has
    /// nothing to wait for.
    pub(crate) fn frame_not_queued(&mut self, output: OutputId) {
        if let Some(entry) = self.frame_timing.get_mut(&output) {
            entry.pending.pop_back();
        }
    }

    /// The oldest frame `output` has waiting for its presentation will not be shown: its draw time is dropped.
    pub(crate) fn frame_dropped(&mut self, output: OutputId) {
        if let Some(entry) = self.frame_timing.get_mut(&output) {
            entry.pending.pop_front();
        }
    }

    /// Records that the frame `output` drew reached the screen at `time` (`CLOCK_MONOTONIC`), or now when the backend
    /// states no time, and hands its timing to [`State::frame_presented`]. A frame never shown (`shown` false) only drops
    /// its draw time.
    pub(crate) fn frame_shown(&mut self, output: OutputId, shown: bool, time: Option<Duration>) {
        let refresh = self
            .frame_target(output)
            .and_then(|(smithay_output, _)| match refresh_of(&smithay_output) {
                Refresh::Fixed(period) => Some(period),
                _ => None,
            });
        let Some(entry) = self.frame_timing.get_mut(&output) else {
            return;
        };
        let Some((draw, started)) = entry.pending.pop_front() else {
            return;
        };
        if !shown {
            return;
        }
        let presented_ns = monotonic_ns(time.unwrap_or_else(|| Clock::<Monotonic>::new().now().into()));
        let drawn = Drawn {
            draw,
            started_ns: started,
            presented_ns,
            refresh,
        };
        let back_to_back = drawn.back_to_back(entry.last.as_ref());
        let timing = drawn.timing(output, entry.last.as_ref());
        self.frame_presented(output, &timing);
        self.count_frame(output, &timing, back_to_back);
    }

    /// What `output`'s frames add up to.
    pub(crate) fn frame_stats_of(&mut self, output: OutputId) -> &mut crate::frame_stats::FrameStats {
        &mut self.frame_timing.entry(output).or_default().stats
    }

    /// The frame figures last published for `output`, or `None` before it presented frames.
    pub(crate) fn published_frames(&self, output: OutputId) -> Option<gnoblin_backend::render::compose::FrameSummary> {
        self.frame_timing.get(&output).and_then(|state| state.stats.published())
    }

    /// The one place a presented frame's timing goes: it is kept as `output`'s last, and the plugins' frame hooks of the
    /// output hear it (`plugin_frames.rs`).
    pub(crate) fn frame_presented(&mut self, output: OutputId, timing: &FrameTiming) {
        self.frame_timing.entry(output).or_default().last = Some(timing.clone());
        self.plugin_frame_presented(output, timing);
    }

    /// The timing of the last frame `output` presented, if it presented one.
    #[must_use]
    pub fn last_frame_timing(&self, output: OutputId) -> Option<&FrameTiming> {
        self.frame_timing.get(&output).and_then(|entry| entry.last.as_ref())
    }

    /// An output the session removed takes its timing with it.
    pub(crate) fn forget_frame_timing(&mut self, output: OutputId) {
        self.frame_timing.remove(&output);
    }
}

/// The frame timing of every output, by output.
pub(crate) type FrameTimings = BTreeMap<OutputId, FrameTimingState>;

/// A `CLOCK_MONOTONIC` reading in whole nanoseconds.
fn monotonic_ns(time: Duration) -> u64 {
    u64::try_from(time.as_nanos()).unwrap_or(u64::MAX)
}

/// One drawn frame as it reached the screen, before it is set against the frame before it.
struct Drawn {
    draw: Duration,
    /// When the draw began, in nanoseconds of `CLOCK_MONOTONIC`.
    started_ns: u64,
    presented_ns: u64,
    refresh: Option<Duration>,
}

impl Drawn {
    /// Whether the draw began within a refresh period of `previous`'s presentation (50 ms when the refresh is unknown):
    /// the output was drawing all along, so the interval is the display's pace and not an idle stretch.
    fn back_to_back(&self, previous: Option<&FrameTiming>) -> bool {
        let within = self.refresh.unwrap_or(BACK_TO_BACK_UNKNOWN_REFRESH);
        previous.is_some_and(|last| Duration::from_nanos(self.started_ns.saturating_sub(last.presented_ns)) <= within)
    }

    /// The frame's timing after `previous`, the last frame `output` presented.
    fn timing(&self, output: OutputId, previous: Option<&FrameTiming>) -> FrameTiming {
        let interval = previous.map(|last| Duration::from_nanos(self.presented_ns.saturating_sub(last.presented_ns)));
        // A draw that began more than a refresh period after the frame before was shown follows an idle stretch: its
        // interval spans the stretch, and no refresh was missed for it.
        let drawing = |refresh: Duration| {
            previous
                .is_some_and(|last| Duration::from_nanos(self.started_ns.saturating_sub(last.presented_ns)) <= refresh)
        };
        let missed = matches!((interval, self.refresh), (Some(interval), Some(refresh))
            if drawing(refresh) && interval.as_secs_f64() > refresh.as_secs_f64() * MISSED_PERIODS);
        FrameTiming {
            output,
            sequence: previous.map_or(1, |last| last.sequence + 1),
            draw: self.draw,
            presented_ns: self.presented_ns,
            interval,
            refresh: self.refresh,
            missed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;
    /// A 60 Hz refresh, rounded to whole milliseconds to keep the sums readable.
    const REFRESH: Duration = Duration::from_millis(16);

    fn drawn(started_ms: u64, presented_ms: u64) -> Drawn {
        Drawn {
            draw: Duration::from_millis(2),
            started_ns: started_ms * MS,
            presented_ns: presented_ms * MS,
            refresh: Some(REFRESH),
        }
    }

    #[test]
    fn the_first_frame_has_no_interval_and_misses_nothing() {
        let first = drawn(0, 3).timing(OutputId::new(0), None);
        assert_eq!(first.sequence, 1);
        assert_eq!(first.interval, None);
        assert!(!first.missed);
        assert_eq!(first.draw, Duration::from_millis(2));
    }

    #[test]
    fn a_frame_one_refresh_after_the_last_is_on_time_and_one_two_refreshes_after_is_missed() {
        let output = OutputId::new(0);
        let first = drawn(0, 3).timing(output, None);
        let on_time = drawn(5, 19).timing(output, Some(&first));
        assert_eq!(on_time.sequence, 2);
        assert_eq!(on_time.interval, Some(Duration::from_millis(16)));
        assert!(!on_time.missed);
        // Drawn straight after the last one was shown, and shown two refreshes later: the display showed the frame
        // before twice.
        let late = drawn(20, 51).timing(output, Some(&on_time));
        assert_eq!(late.interval, Some(Duration::from_millis(32)));
        assert!(late.missed);
    }

    #[test]
    fn the_first_frame_after_an_idle_stretch_is_not_missed() {
        let output = OutputId::new(0);
        let first = drawn(0, 3).timing(output, None);
        // Nothing changed for a second; the next draw began long after the last presentation.
        let after_idle = drawn(1_000, 1_005).timing(output, Some(&first));
        assert_eq!(after_idle.interval, Some(Duration::from_millis(1_002)));
        assert!(!after_idle.missed);
        assert!(
            !drawn(1_000, 1_005).back_to_back(Some(&first)),
            "a draw after a pause is not back to back"
        );
        assert!(
            drawn(5, 19).back_to_back(Some(&first)),
            "a draw within a refresh of the last is"
        );
        assert!(!drawn(0, 3).back_to_back(None), "nor is the first");
    }

    #[test]
    fn an_output_with_no_known_refresh_never_misses() {
        let output = OutputId::new(0);
        let mut unknown = drawn(0, 3);
        unknown.refresh = None;
        let first = unknown.timing(output, None);
        let mut later = drawn(4, 100);
        later.refresh = None;
        assert!(!later.timing(output, Some(&first)).missed);
    }
}
