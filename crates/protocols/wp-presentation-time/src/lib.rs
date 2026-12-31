//! XML protocol `presentation_time` (`<protocol name="presentation_time">`); interfaces served: `wp_presentation`.
//!
//! `wp_presentation`: a client is told when its frame actually reached the screen.
//!
//! The protocol is a measurement, not a request: a client that wants to pace itself asks
//! for feedback on a surface, and the compositor answers with `presented` **after** the
//! frame it asked about was shown, carrying the time the frame reached the output and the
//! output's refresh rate. A client that instead used its own timer would drift against a
//! refresh rate it cannot see.
//!
//! ## What makes the timestamp real
//!
//! Every timestamp is on the clock the protocol names: `CLOCK_MONOTONIC` is the id sent in
//! `wp_presentation.clock_id`, which a client compares with its own `clock_gettime(CLOCK_MONOTONIC)`.
//!
//! - **A display that flips on its own vblank (the DRM backend).** The requests a frame answers
//!   are taken off the surfaces when the frame is queued ([`take_feedback`]), and answered when
//!   the kernel reports the page flip, with the kernel's own timestamp and vblank sequence and the
//!   `hw_clock` and `hw_completion` flags ([`answer_feedback`]). A frame that is never shown
//!   tells its requests `discarded`.
//! - **An output whose frame is as shown as it will be when it is drawn (headless).** The
//!   reply is sent from the frame hook after the backend drew the output, with a reading of
//!   Smithay's [`Clock<Monotonic>`] taken then and the compositor's own frame count
//!   ([`PresentationExt::present_feedback`]).
//! - **A nested session:** its parent shows the frame, so the backend reports what the parent's own
//!   presentation feedback said (time, refresh, sequence, flags) when it arrives, the way a flipping
//!   display does, and the requests wait for it as they do for a flip.
//!
//! # Failure modes
//!
//! 1. **A feedback is never answered.** Every request whose surface was in the frame just
//!    presented is answered in that iteration, so a client waiting for its first
//!    `presented` gets one: `presentation_feedback_reports_a_present_timestamp`.
//! 2. **A feedback for a surface nobody drew is answered.** Only the surfaces the frame
//!    drew are answered, so a feedback asked for by a hidden window stays pending until it
//!    is shown, which is the protocol's rule (a discarded frame is not presented).
//! 3. **A dead client's feedback is answered.** Smithay's `presented` looks the client up
//!    from the surface and does nothing when it is gone, so a closed connection cannot be
//!    written to.

use std::time::Duration;

use smithay::output::Output;
use smithay::reexports::wayland_protocols::wp::presentation_time::server::{wp_presentation, wp_presentation_feedback};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Dispatch, GlobalDispatch};
use smithay::utils::{Clock, Monotonic};
use smithay::wayland::GlobalData;
use smithay::wayland::compositor::with_states;
use smithay::wayland::presentation::{
    PresentationData, PresentationFeedbackCachedState, PresentationFeedbackCallback, PresentationState, Refresh,
};

use gnoblin_wayland_api::{Privilege, ProtocolInfo, Registrar, ServedInterface};

gnoblin_log::logger!(log = "wayland");

/// What this protocol advertises.
pub const PROTOCOL: ProtocolInfo = ProtocolInfo {
    name: "wp-presentation-time",
    interfaces: &[ServedInterface::new("wp_presentation", 2)],
    privilege: Privilege::Core,
};

/// The clock every timestamp this module sends is read from: `CLOCK_MONOTONIC`.
const CLOCK_MONOTONIC: u32 = 1;

/// The feedback bookkeeping the session carries between frames.
#[derive(Debug, Default)]
pub struct WpPresentationTimeTables {
    /// The sequence number of the last frame presented, which feedback reports.
    sequence: u64,
}

impl WpPresentationTimeTables {
    /// The sequence number the next frame will carry.
    pub fn next_sequence(&mut self) -> u64 {
        self.sequence = self.sequence.saturating_add(1);
        self.sequence
    }
}

/// What the protocol needs of the compositor: the tables it keeps between frames.
pub trait Host {
    /// The session's feedback tables.
    fn presentation_tables(&mut self) -> &mut WpPresentationTimeTables;
}

/// Creates the `wp_presentation` global.
pub fn register<D>(registrar: &Registrar<'_>) -> PresentationState
where
    D: GlobalDispatch<wp_presentation::WpPresentation, PresentationData>
        + Dispatch<wp_presentation::WpPresentation, PresentationData>
        + Dispatch<wp_presentation_feedback::WpPresentationFeedback, GlobalData>
        + 'static,
{
    PresentationState::new::<D>(registrar.display(), CLOCK_MONOTONIC)
}

/// Answers the feedback of the surfaces a frame drew.
pub trait PresentationExt: Host {
    /// Answers every feedback a client asked for on a surface this frame drew, and returns the present time it
    /// answered with, or `None` when no surface was drawn.
    ///
    /// The time is read after the frame reached the output; `output` is the one it reached, whose refresh rate the
    /// feedback carries. The same reading is what a window's `presented` publishes to the plugin
    /// (`present_frame`), so the client and the plugin are told the same instant.
    fn present_feedback(&mut self, output: &Output, surfaces: &[WlSurface], refresh: Refresh) -> Option<Duration> {
        if surfaces.is_empty() {
            return None;
        }
        let time: Duration = Clock::<Monotonic>::new().now().into();
        let sequence = self.presentation_tables().next_sequence();
        answer_feedback(take_feedback(surfaces), output, time, refresh, sequence, false, true);
        Some(time)
    }
}

impl<T: Host> PresentationExt for T {}

/// The feedback requests of the surfaces a frame drew, taken off them now.
///
/// A frame the display shows only later (a page flip) is answered when it is shown, with [`answer_feedback`]; a
/// request taken here belongs to that frame, so a commit made before the flip asks about the next frame and not this
/// one. A frame that is never shown tells each request `discarded`.
#[must_use]
pub fn take_feedback(surfaces: &[WlSurface]) -> Vec<PresentationFeedbackCallback> {
    surfaces
        .iter()
        .flat_map(|surface| {
            with_states(surface, |states| {
                let mut cached = states.cached_state.get::<PresentationFeedbackCachedState>();
                cached.current().callbacks.split_off(0)
            })
        })
        .collect()
}

/// Answers `callbacks` for a frame `output` showed at `time` (`CLOCK_MONOTONIC`) as its refresh number `sequence`.
///
/// `hardware` is whether the time and the completion are the display's own (the kernel's page-flip event, or the
/// parent compositor's feedback that said so): the feedback then carries `hw_clock` and `hw_completion`. `vsync` is
/// whether the frame was shown at a vertical blank, which tells a client it may pace against the time. Otherwise the
/// time is the compositor's reading taken once the frame was drawn.
pub fn answer_feedback(
    callbacks: Vec<PresentationFeedbackCallback>,
    output: &Output,
    time: Duration,
    refresh: Refresh,
    sequence: u64,
    hardware: bool,
    vsync: bool,
) {
    let mut kind = wp_presentation_feedback::Kind::empty();
    if vsync {
        kind |= wp_presentation_feedback::Kind::Vsync;
    }
    if hardware {
        kind |= wp_presentation_feedback::Kind::HwClock | wp_presentation_feedback::Kind::HwCompletion;
    }
    for callback in callbacks {
        log::debug!(
            area = "presentation",
            milliseconds = time.as_millis(),
            sequence,
            hardware,
            vsync,
            "a frame was presented"
        );
        callback.presented(output, time, refresh, sequence, kind);
    }
}

/// The refresh rate of an output, as a presentation feedback states it.
#[must_use]
pub fn refresh_of(output: &Output) -> Refresh {
    match output.current_mode() {
        Some(mode) if mode.refresh > 0 => {
            // The mode states the rate in millihertz, so one period is a milliard
            // nanoseconds over the rate.
            Refresh::Fixed(Duration::from_nanos(
                1_000_000_000_000 / u64::try_from(mode.refresh).unwrap_or(1),
            ))
        }
        _ => Refresh::Unknown,
    }
}
