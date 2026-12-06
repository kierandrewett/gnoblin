//! The frame's presentation answer: which surfaces a frame drew, and the time it reached the output.
//!
//! `wp_presentation` itself is `gnoblin-wayland-wp-presentation-time`. What belongs here is the part
//! that reads the compositor: the windows a frame covers and the `presented` stamp the plugin asks for.
//!
//! A backend whose frame is on the screen when `render` returns (headless, nested) is answered at once
//! ([`State::present_frame`]). A backend that flips on the display's vblank (DRM) reports when each frame it
//! rendered was shown (`Backend::reports_presentation`): the frame's requests are taken when it is queued
//! ([`State::queue_presentation`]) and answered with the kernel's time and sequence when the flip completes
//! ([`State::answer_presentation`]).
//!
//! # Failure modes
//!
//! 1. **A client paces against the time a frame was queued.** On a flipping backend nothing is answered until the
//!    backend reports the flip, and then with its time:
//!    `a_flipping_backend_answers_feedback_with_the_flips_time_and_sequence` (`tests/frame_control.rs`).
//! 2. **A request is answered about a frame it was not in.** The requests are taken off the surfaces when the frame is
//!    queued, so one made after that waits for the next frame.
//! 3. **A request is never answered.** A frame that will not be shown (the output went away, or a later frame was
//!    queued before its flip was reported) tells its requests `discarded`.

use std::time::Duration;

use gnoblin_backend::Presentation;
use gnoblin_types::{OutputId, WindowId};
use gnoblin_wayland_protocols::wp_presentation_time::{
    PresentationExt as _, answer_feedback, refresh_of, take_feedback,
};
use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::presentation::{PresentationFeedbackCallback, Refresh};

use crate::State;

/// A frame queued for a page flip: the feedback requests it answers and the windows whose plugin may be told when
/// it was shown.
pub(crate) struct PendingPresentation {
    output: Output,
    refresh: Refresh,
    callbacks: Vec<PresentationFeedbackCallback>,
    windows: Vec<WindowId>,
}

impl State {
    /// Answers the feedback of every surface this frame put on an output, and stamps `presented` on the nodes of the
    /// windows whose plugin asked for it (`report_presented`).
    ///
    /// The surfaces are the mapped windows whose geometry covers part of the output: a
    /// window that is hidden, minimised or on another output was not drawn, so a feedback
    /// it asked for stays pending, which is what the protocol wants.
    pub(crate) fn present_frame(&mut self, output: OutputId) {
        // The plugins' frame hooks hear of the frame whatever surfaces it carried.
        self.plugin_frame_presented(output, crate::plugin_hooks::monotonic_ns());
        let Some((smithay_output, rect)) = self.frame_target(output) else {
            return;
        };
        let drawn = self.drawn_windows(rect);
        let surfaces: Vec<WlSurface> = drawn.iter().map(|(_, surface)| surface.clone()).collect();
        let refresh = refresh_of(&smithay_output);
        let Some(time) = self.present_feedback(&smithay_output, &surfaces, refresh) else {
            return;
        };
        let windows: Vec<WindowId> = drawn.iter().map(|(window, _)| *window).collect();
        self.stamp_presented(&windows, time);
    }

    /// Takes the feedback requests of the surfaces the frame just queued on `output` puts on the screen, to be
    /// answered when the backend reports the flip ([`State::answer_presentation`]). A frame still waiting for its
    /// flip on the same output will not be reported any more and is discarded.
    pub(crate) fn queue_presentation(&mut self, output: OutputId) {
        self.answer_presentation(output, None);
        let Some((smithay_output, rect)) = self.frame_target(output) else {
            return;
        };
        let drawn = self.drawn_windows(rect);
        let surfaces: Vec<WlSurface> = drawn.iter().map(|(_, surface)| surface.clone()).collect();
        let pending = PendingPresentation {
            refresh: refresh_of(&smithay_output),
            output: smithay_output,
            callbacks: take_feedback(&surfaces),
            windows: drawn.into_iter().map(|(window, _)| window).collect(),
        };
        self.flips_pending.insert(output, pending);
    }

    /// Answers the frame `output` queued for a flip: shown at `presentation`, or never (`None`), which tells every
    /// request it took `discarded`. Nothing happens when no frame is waiting on `output`.
    pub(crate) fn answer_presentation(&mut self, output: OutputId, presentation: Option<Presentation>) {
        let Some(pending) = self.flips_pending.remove(&output) else {
            return;
        };
        let Some(shown) = presentation else {
            for callback in pending.callbacks {
                callback.discarded();
            }
            return;
        };
        answer_feedback(
            pending.callbacks,
            &pending.output,
            shown.time,
            pending.refresh,
            shown.sequence,
            shown.hardware_clock,
        );
        self.stamp_presented(&pending.windows, shown.time);
        self.plugin_frame_presented(output, u64::try_from(shown.time.as_nanos()).unwrap_or(u64::MAX));
    }

    /// Tells the plugin of each of `windows` that asked (`report_presented`) the instant its frame was shown.
    fn stamp_presented(&mut self, windows: &[WindowId], time: Duration) {
        let millis = u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
        for window in windows {
            self.composer.stamp_presented(*window, millis);
        }
    }
}
