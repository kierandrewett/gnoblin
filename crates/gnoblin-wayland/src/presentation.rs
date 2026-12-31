//! The frame's presentation answer: which surfaces a frame drew, and the time it reached the output.
//!
//! `wp_presentation` itself is `gnoblin-wayland-wp-presentation-time`. What belongs here is the part
//! that reads the compositor: the windows a frame covers and the `presented` stamp the plugin asks for.
//!
//! A backend whose frame is on the screen when `render` returns (headless) is answered at once
//! ([`State::present_frame`]). A backend that shows frames later (DRM on the display's vblank, a nested session on its
//! host's) reports when each frame it rendered was shown (`Backend::reports_presentation`): the frame's requests are
//! taken when it is queued ([`State::queue_presentation`]) and answered with the time and sequence the backend reports
//! ([`State::answer_presentation`]). DRM has one frame in flight and a nested session several.
//!
//! # Failure modes
//!
//! 1. **A client paces against the time a frame was queued.** On a flipping backend nothing is answered until the
//!    backend reports the flip, and then with its time:
//!    `a_flipping_backend_answers_feedback_with_the_flips_time_and_sequence` (`tests/frame_control.rs`).
//! 2. **A request is answered about a frame it was not in.** The requests are taken off the surfaces when the frame is
//!    queued, so one made after that waits for the next frame.
//! 3. **A request is left unanswered:** a frame that will not be shown (the output went away, or the backend is
//!    waiting for more frames than it said it would, `Backend::presentation_depth`) tells its requests `discarded`.
//! 4. **Two frames are in flight and the reports disagree about which is which:** a backend that reports presentation
//!    reports each frame it rendered, in order; the host keeps its queued frames in that order and answers the oldest
//!    first, and the draw time each waits with goes with it.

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
    /// answered when the backend reports the frame shown ([`State::answer_presentation`]), oldest frame first.
    ///
    /// `depth` is how many frames the backend may have unreported ([`gnoblin_backend::Backend::presentation_depth`]):
    /// a frame still waiting when that many newer ones are queued will not be reported any more and is discarded.
    pub(crate) fn queue_presentation(&mut self, output: OutputId, depth: usize) {
        while self
            .flips_pending
            .get(&output)
            .is_some_and(|queue| queue.len() >= depth.max(1))
        {
            self.discard_oldest_flip(output);
        }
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
        self.flips_pending.entry(output).or_default().push_back(pending);
    }

    /// Tells the requests of the oldest frame `output` has queued `discarded`, and drops the draw time it waited with.
    fn discard_oldest_flip(&mut self, output: OutputId) {
        let Some(pending) = self
            .flips_pending
            .get_mut(&output)
            .and_then(std::collections::VecDeque::pop_front)
        else {
            return;
        };
        for callback in pending.callbacks {
            callback.discarded();
        }
        self.frame_dropped(output);
    }

    /// Answers the oldest frame `output` queued for a flip: shown at `presentation`, or not at all (`None`), which tells
    /// every request it took `discarded`. Whether a frame was waiting on `output` is the answer; nothing else happens
    /// when none was.
    pub(crate) fn answer_presentation(&mut self, output: OutputId, presentation: Option<Presentation>) -> bool {
        let Some(pending) = self
            .flips_pending
            .get_mut(&output)
            .and_then(std::collections::VecDeque::pop_front)
        else {
            return false;
        };
        let Some(shown) = presentation else {
            for callback in pending.callbacks {
                callback.discarded();
            }
            return true;
        };
        // The refresh of the frame the backend saw shown, when it states one, is the one the feedback carries.
        let refresh = shown.refresh.map_or(pending.refresh, Refresh::Fixed);
        answer_feedback(
            pending.callbacks,
            &pending.output,
            shown.time,
            refresh,
            shown.sequence,
            shown.hardware_clock,
            shown.vsync,
        );
        self.stamp_presented(&pending.windows, shown.time);
        true
    }

    /// Tells every request of every frame `output` has queued `discarded`: the output went away.
    pub(crate) fn discard_presentations(&mut self, output: OutputId) {
        while self.flips_pending.get(&output).is_some_and(|queue| !queue.is_empty()) {
            self.answer_presentation(output, None);
        }
        self.flips_pending.remove(&output);
    }

    /// Tells the plugin of each of `windows` that asked (`report_presented`) the instant its frame was shown.
    fn stamp_presented(&mut self, windows: &[WindowId], time: Duration) {
        let millis = u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
        for window in windows {
            self.composer.stamp_presented(*window, millis);
        }
    }
}
