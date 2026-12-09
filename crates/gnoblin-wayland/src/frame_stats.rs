//! An output's frame timing for readers outside the compositor: the period's figures on the screen node
//! (`frame_draw_ms` and the other `frame_*` numbers) and, while a plugin asks with `frame_events`, each presented frame.
//!
//! Every presented frame reaches [`State::count_frame`] from `frame_timing.rs` with its [`FrameTiming`]. It is added to
//! the output's figures for the period, and reported on the screen node at once when the plugin asked for frames. The
//! figures are published at most once a period (half a second by default, [`crate::Config::frame_stats_period`]) and
//! only for an output that presented frames in it, so an idle session publishes nothing. A publication is a change batch
//! and advances the tree's serial, so a test that reads the serial sets the period to zero, which never publishes.
//!
//! # Failure modes
//!
//! 1. **An interval that spans an idle stretch.** The first frame after a pause is not drawn back to back with the one
//!    before, so its interval is the pause, not the display's pace: it is left out of the period's intervals (as
//!    `FrameTiming` leaves it out of the missed count).
//! 2. **A plugin that asked for frames and went.** `frame_events` is read only while the plugin host holds the tree, and
//!    the compositor writes it false when the plugin host lets go (`screen_switches.rs`), so no frame is reported to
//!    nobody.

use std::time::{Duration, Instant};

use gnoblin_backend::render::compose::{FrameReport, FrameSummary};
use gnoblin_types::OutputId;

use crate::State;
use crate::frame_timing::FrameTiming;

/// How often the figures are published by default.
pub(crate) const DEFAULT_PERIOD: Duration = Duration::from_millis(500);

/// What one output's frames add up to.
#[derive(Debug, Default)]
pub(crate) struct FrameStats {
    /// The frames of the period not yet published.
    period: Period,
    /// The frames that missed a refresh since the output appeared.
    missed_total: u64,
    /// The frames the output presented since it appeared.
    presented_total: u64,
    /// The figures last published, which the session snapshot's `output` objects carry too.
    published: Option<FrameSummary>,
}

impl FrameStats {
    /// The figures last published, or `None` before the output presented frames.
    pub(crate) fn published(&self) -> Option<FrameSummary> {
        self.published
    }

    /// Whether the period that is running holds frames the next publication carries.
    pub(crate) fn has_frames(&self) -> bool {
        self.period.frames > 0
    }
}

/// The frames of one period.
#[derive(Debug, Default)]
struct Period {
    frames: u32,
    draw_sum: Duration,
    draw_max: Duration,
    intervals: u32,
    interval_sum: Duration,
    interval_max: Duration,
}

impl FrameStats {
    /// Adds one presented frame. `back_to_back` is whether its draw began within a refresh of the frame before's
    /// presentation, so its interval is the display's pace.
    pub(crate) fn add(&mut self, timing: &FrameTiming, back_to_back: bool) {
        self.presented_total += 1;
        if timing.missed {
            self.missed_total += 1;
        }
        let period = &mut self.period;
        period.frames += 1;
        period.draw_sum += timing.draw;
        period.draw_max = period.draw_max.max(timing.draw);
        if let (Some(interval), true) = (timing.interval, back_to_back) {
            period.intervals += 1;
            period.interval_sum += interval;
            period.interval_max = period.interval_max.max(interval);
        }
    }

    /// The period's figures, and a new period; `None` when the period presented nothing.
    pub(crate) fn take(&mut self) -> Option<FrameSummary> {
        let period = std::mem::take(&mut self.period);
        if period.frames == 0 {
            return None;
        }
        let mean = |sum: Duration, count: u32| {
            if count == 0 { 0.0 } else { ms(sum) / f64::from(count) }
        };
        Some(FrameSummary {
            draw_ms: mean(period.draw_sum, period.frames),
            draw_max_ms: ms(period.draw_max),
            interval_ms: mean(period.interval_sum, period.intervals),
            interval_max_ms: ms(period.interval_max),
            missed_total: self.missed_total,
            presented_total: self.presented_total,
        })
    }
}

/// A duration in milliseconds.
fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

impl State {
    /// Counts a frame `output` presented, and reports it on the screen node when the plugin asked with `frame_events`.
    pub(crate) fn count_frame(&mut self, output: OutputId, timing: &FrameTiming, back_to_back: bool) {
        self.frame_stats_of(output).add(timing, back_to_back);
        if self.composer.frame_events_wanted(output) {
            let report = FrameReport {
                sequence: timing.sequence,
                draw_ms: ms(timing.draw),
                interval_ms: timing.interval.map_or(0.0, ms),
                missed: timing.missed,
                presented_ms: timing.presented_ns as f64 / 1_000_000.0,
            };
            self.composer.report_output_frame(output, &report);
        }
    }

    /// Publishes each output's figures for the period that ended, when one did: on the screen node, and in the session
    /// snapshot the IPC's `output` objects are made from.
    ///
    /// A turn in which no publication is due only notes whether frames wait for the end of the period, so the loop is
    /// woken for it when they do and sleeps through it when none do.
    pub(crate) fn publish_frame_stats(&mut self) {
        if !self.frame_stats.due(Instant::now()) {
            let waiting = self.frame_stats.publishes()
                && self
                    .output_ids()
                    .into_iter()
                    .any(|output| self.frame_stats_of(output).has_frames());
            self.frame_stats.set_pending(waiting);
            return;
        }
        let mut published = false;
        for output in self.output_ids() {
            let stats = self.frame_stats_of(output);
            if let Some(summary) = stats.take() {
                stats.published = Some(summary);
                self.composer.set_output_frame_summary(output, &summary);
                published = true;
            }
        }
        if published {
            self.publish();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(sequence: u64, draw_ms: u64, interval_ms: Option<u64>, missed: bool) -> FrameTiming {
        FrameTiming {
            output: OutputId::new(0),
            sequence,
            draw: Duration::from_millis(draw_ms),
            presented_ns: sequence * 16_000_000,
            interval: interval_ms.map(Duration::from_millis),
            refresh: Some(Duration::from_millis(16)),
            missed,
        }
    }

    #[test]
    fn a_period_publishes_the_mean_and_the_longest_and_counts_since_the_output_appeared() {
        let mut stats = FrameStats::default();
        assert_eq!(stats.take(), None, "a period with no frame publishes nothing");
        stats.add(&frame(1, 2, None, false), false);
        stats.add(&frame(2, 4, Some(16), false), true);
        stats.add(&frame(3, 6, Some(32), true), true);
        let summary = stats.take().expect("three frames");
        assert_eq!(summary.draw_ms, 4.0);
        assert_eq!(summary.draw_max_ms, 6.0);
        assert_eq!(summary.interval_ms, 24.0);
        assert_eq!(summary.interval_max_ms, 32.0);
        assert_eq!((summary.missed_total, summary.presented_total), (1, 3));

        assert_eq!(stats.take(), None, "the next period starts empty");
        stats.add(&frame(4, 1, Some(16), false), true);
        let summary = stats.take().expect("one frame");
        assert_eq!(summary.draw_ms, 1.0);
        assert_eq!(
            (summary.missed_total, summary.presented_total),
            (1, 4),
            "the totals run on"
        );
    }

    /// The loop is woken for a period's end only while the period holds frames: publishing them takes them, and a still
    /// session has none to wake for.
    #[test]
    fn a_period_waits_for_its_publication_from_its_first_frame_until_it_is_taken() {
        let mut stats = FrameStats::default();
        assert!(!stats.has_frames());
        stats.add(&frame(1, 2, None, false), false);
        assert!(stats.has_frames());
        stats.take();
        assert!(!stats.has_frames(), "the publication took the frames");
    }

    #[test]
    fn an_interval_that_spans_an_idle_stretch_is_left_out() {
        let mut stats = FrameStats::default();
        stats.add(&frame(1, 2, None, false), false);
        stats.add(&frame(2, 2, Some(1_000), false), false);
        let summary = stats.take().expect("two frames");
        assert_eq!(summary.interval_ms, 0.0, "no interval drawn back to back");
        assert_eq!(summary.interval_max_ms, 0.0);
        assert_eq!(summary.presented_total, 2);
    }
}
