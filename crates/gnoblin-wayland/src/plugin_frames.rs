//! Where the frame path calls the plugins' per-frame hooks (`hook_frame`), and the frame timing they are told.
//!
//! Before an output's frame is composed ([`State::plugin_frame_before`], from `Host::frame`) the hooks of the output run with the
//! last presented frame's timing, and one that asks for the next frame has the output damaged and the loop woken once this frame
//! is drawn ([`State::plugin_frame_drawn`]), so a per-frame animation keeps the output drawing. After the frame reaches the
//! screen ([`State::plugin_frame_presented`]: at once on a backend that shows a frame when it is drawn, at the flip on one that
//! reports presentation) the hooks run with this frame's timing: its sequence, presentation time, the interval since the frame
//! before, the time spent from the compose to the end of the draw, the refresh period and whether a frame was missed.
//!
//! Nothing here runs, or measures, for an output no frame hook is registered for.

use gnoblin_types::OutputId;

use crate::State;
use crate::plugin_hooks::{FrameInfo, FramePhase, monotonic_ns};

/// What the frame hooks of one output have been told so far.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FrameClock {
    /// Frames presented since the output appeared.
    sequence: u64,
    /// When the last frame was presented, in monotonic nanoseconds.
    presented_ns: Option<u64>,
    /// When the frame being drawn was begun.
    begun_ns: Option<u64>,
    /// The time from the compose to the end of the draw of the last frame drawn.
    draw_ns: u64,
    /// The last presented frame's interval and whether it missed one.
    interval_ns: u64,
    missed: bool,
    /// Whether a hook asked for the output's next frame.
    redraw: bool,
}

impl State {
    /// The connector name and the refresh period (nanoseconds, zero when unknown) of `output`, when frame hooks are registered for it.
    fn hooked_output(&self, output: OutputId) -> Option<(String, u64)> {
        let (smithay_output, _) = self.frame_target(output)?;
        let name = smithay_output.name();
        if !self.plugin_hooks.has_frame_hooks(&name) {
            return None;
        }
        let refresh = smithay_output
            .current_mode()
            .and_then(|mode| u64::try_from(mode.refresh).ok())
            .filter(|millihertz| *millihertz > 0)
            .map_or(0, |millihertz| 1_000_000_000_000 / millihertz);
        Some((name, refresh))
    }

    /// Runs the frame hooks of `output` before its frame is composed.
    pub(crate) fn plugin_frame_before(&mut self, output: OutputId) {
        let Some((name, refresh_ns)) = self.hooked_output(output) else {
            return;
        };
        let now = monotonic_ns();
        let clock = self.plugin_frames.entry(output).or_default();
        clock.begun_ns = Some(now);
        let info = FrameInfo {
            phase: FramePhase::BeforeCompose,
            output,
            name: &name,
            sequence: clock.sequence,
            time_ns: now,
            refresh_ns,
            interval_ns: clock.interval_ns,
            draw_ns: clock.draw_ns,
            missed: clock.missed,
        };
        let redraw = self.plugin_hooks.frame(&info);
        if redraw {
            // Drawn now, whatever else changed; the draw's end wakes the loop for the next frame.
            self.composer.damage_output(output);
        }
        if let Some(clock) = self.plugin_frames.get_mut(&output) {
            clock.redraw |= redraw;
        }
    }

    /// The frame of `output` was drawn: its draw time is taken, and a next frame a hook asked for is due.
    pub(crate) fn plugin_frame_drawn(&mut self, output: OutputId) {
        let Some(clock) = self.plugin_frames.get_mut(&output) else {
            return;
        };
        if let Some(begun) = clock.begun_ns.take() {
            clock.draw_ns = monotonic_ns().saturating_sub(begun);
        }
        if std::mem::take(&mut clock.redraw) {
            self.composer.damage_output(output);
            if let Some(waker) = &self.redraw_waker {
                waker();
            }
        }
    }

    /// Runs the frame hooks of `output` after a frame reached its screen at `presented_ns` (monotonic nanoseconds).
    pub(crate) fn plugin_frame_presented(&mut self, output: OutputId, presented_ns: u64) {
        let Some((name, refresh_ns)) = self.hooked_output(output) else {
            return;
        };
        let clock = self.plugin_frames.entry(output).or_default();
        clock.sequence += 1;
        clock.interval_ns = clock
            .presented_ns
            .map_or(0, |before| presented_ns.saturating_sub(before));
        clock.presented_ns = Some(presented_ns);
        clock.missed = refresh_ns != 0 && clock.interval_ns.saturating_mul(2) > refresh_ns.saturating_mul(3);
        let info = FrameInfo {
            phase: FramePhase::Presented,
            output,
            name: &name,
            sequence: clock.sequence,
            time_ns: presented_ns,
            refresh_ns,
            interval_ns: clock.interval_ns,
            draw_ns: clock.draw_ns,
            missed: clock.missed,
        };
        self.plugin_hooks.frame(&info);
    }
}
