//! Where the frame path calls the plugins' per-frame hooks (`hook_frame`), and the frame timing they are told.
//!
//! Before an output's frame is composed ([`State::plugin_frame_before`], from `Host::frame`) the hooks of the output run with the
//! last presented frame's timing ([`State::last_frame_timing`]), and one that asks for the next frame has what it animates
//! damaged (`Composer::damage_for_frame_hook`: the nodes a mesh bends, or the whole output
//! when it bends none) and the loop woken once this frame is drawn ([`State::plugin_frame_drawn`]), so a per-frame animation
//! keeps the output drawing without repainting what does not move.
//! After the frame reaches the screen the hooks run with this frame's [`FrameTiming`], from [`State::frame_presented`]: its
//! sequence, presentation time, the interval since the frame before, the draw time, the refresh period and whether a frame was
//! missed. The timing is the compositor's one measurement of presented frames (`frame_timing.rs`), the same the screen node's
//! frame statistics count.
//!
//! Nothing here runs for an output no frame hook is registered for.

use std::time::Duration;

use gnoblin_types::OutputId;

use crate::State;
use crate::frame_timing::FrameTiming;
use crate::plugin_hooks::{FrameInfo, FramePhase, monotonic_ns};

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

    /// Runs the frame hooks of `output` before its frame is composed, with the timing of the last frame it presented.
    pub(crate) fn plugin_frame_before(&mut self, output: OutputId) {
        let Some((name, refresh_ns)) = self.hooked_output(output) else {
            return;
        };
        let last = self.last_frame_timing(output);
        let info = FrameInfo {
            phase: FramePhase::BeforeCompose,
            output,
            name: &name,
            sequence: last.map_or(0, |timing| timing.sequence),
            time_ns: monotonic_ns(),
            refresh_ns,
            interval_ns: last.and_then(|timing| timing.interval).map_or(0, nanos),
            draw_ns: last.map_or(0, |timing| nanos(timing.draw)),
            missed: last.is_some_and(|timing| timing.missed),
        };
        if self.plugin_hooks.frame(&info) {
            // The next frame is drawn, whatever else changed; the draw's end wakes the loop for it.
            self.composer.damage_for_frame_hook(output);
            self.plugin_frame_redraws.insert(output);
        }
    }

    /// The frame of `output` was drawn: a next frame a hook asked for is due.
    pub(crate) fn plugin_frame_drawn(&mut self, output: OutputId) {
        if self.plugin_frame_redraws.remove(&output) {
            self.composer.damage_for_frame_hook(output);
            if let Some(waker) = &self.redraw_waker {
                waker();
            }
        }
    }

    /// Runs the frame hooks of `output` after a frame reached its screen, with that frame's `timing`.
    pub(crate) fn plugin_frame_presented(&mut self, output: OutputId, timing: &FrameTiming) {
        let Some((name, refresh_ns)) = self.hooked_output(output) else {
            return;
        };
        let info = FrameInfo {
            phase: FramePhase::Presented,
            output,
            name: &name,
            sequence: timing.sequence,
            time_ns: timing.presented_ns,
            refresh_ns,
            interval_ns: timing.interval.map_or(0, nanos),
            draw_ns: nanos(timing.draw),
            missed: timing.missed,
        };
        self.plugin_hooks.frame(&info);
    }
}

/// A duration in whole nanoseconds.
fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}
