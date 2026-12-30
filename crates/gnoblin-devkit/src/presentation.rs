//! What the desktop does with the devkit's pictures: the refresh rate of the monitor the window is on, and when each
//! frame was shown.
//!
//! The session's clients pace by the refresh rate the session states for its output and by the presentation feedback it
//! gives them. A devkit that left both to the session would have them say 60 Hz and the time a frame was sent, whatever
//! the desktop does with the window. So the devkit asks the desktop (`wp_presentation`) about the frames its window
//! paints, on the second queue it has on winit's `wl_display` ([`crate::host`]):
//!
//! - before the window paints a picture that holds frames of the session, [`HostPresentation::request`] asks for the
//!   desktop's feedback of that paint;
//! - the feedback says when the desktop showed it, the refresh period of the monitor that showed it and whether that was
//!   a vertical blank ([`crate::display::Shown`]). A desktop that states no period for the frame still names the output
//!   it showed it on (`sync_output`), whose current mode has one;
//! - until a frame is shown, a desktop with exactly one output has that output's refresh.
//!
//! # Outputs
//!
//! The devkit binds no `wl_output` on winit's connection. A compositor tells a surface which outputs it is on
//! (`wl_surface.enter`) for every `wl_output` its client bound, and winit turns each one into a monitor of the window:
//! an output winit did not make has none of the data winit keeps, and the window's next question about its monitor
//! (`current_monitor().size()`) panics. So the outputs the devkit reads are read where winit cannot see them:
//!
//! - the refresh of the one output before a frame is shown is read once on a connection of the devkit's own
//!   ([`lone_output_refresh`]), which has no surface and so is told nothing of entering;
//! - the output a frame was shown on is winit's own `wl_output` (`sync_output` names the client's object), and its
//!   refresh is read from the data winit keeps for it, if it keeps any. Nothing is held past the answer, so an output
//!   that goes away leaves nothing to ask.
//!
//! Only the root window is asked: the other outputs' windows are on the monitor the root window is on, as far as the
//! devkit knows. A desktop without `wp_presentation` leaves the session's clients with the rate it started with.
//!
//! # Failure modes
//!
//! 1. **A frame the window never paints:** a window the desktop holds back paints nothing, so no feedback is asked for
//!    and none comes. The frames wait in the app until a paint, and the session bounds its queue of unreported frames,
//!    so it does not wait for them.
//! 2. **A desktop that discards the feedback:** the frame was not shown, and the session is told the frame was shown
//!    with no time, which it stamps with its own clock.
//! 3. **A clock the devkit cannot read:** only `CLOCK_MONOTONIC` is converted; a time on another clock is no time.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use smithay_client_toolkit::output::OutputData;
use wayland_client::backend::ObjectId;
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, Proxy as _, QueueHandle, WEnum};
use wayland_protocols::wp::presentation_time::client::wp_presentation::{self, WpPresentation};
use wayland_protocols::wp::presentation_time::client::wp_presentation_feedback::{self, WpPresentationFeedback};

use crate::host::HostState;
use gnoblin_devkit::display::Shown;

/// The `wl_output` version the devkit's own connection binds: 2 has the `done` event a mode change ends with.
const OUTPUT_VERSION: u32 = 2;

/// The monotonic clock's id in `wp_presentation.clock_id`.
const CLOCK_MONOTONIC: u32 = 1;

/// What a request is told: the frames that were uploaded for one paint.
type Done = Vec<(u64, Option<Shown>)>;

/// What the reader thread and the window share.
#[derive(Default)]
struct Shared {
    inner: Mutex<Inner>,
    /// Feedback requests the desktop has not answered, so the reader polls the desktop at a short turn while one waits.
    outstanding: AtomicUsize,
}

#[derive(Default)]
struct Inner {
    next: u64,
    done: Done,
    /// The refresh rate the desktop last stated for a frame the window painted, in millihertz.
    refresh_mhz: u32,
    /// The refresh rate of the desktop's one output when the devkit started, in millihertz; zero when it had none or
    /// several.
    fallback_mhz: u32,
}

fn lock(shared: &Shared) -> std::sync::MutexGuard<'_, Inner> {
    shared.inner.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the reader thread keeps of the desktop's presentation: its clock and the answers it owes the window.
pub(crate) struct Binding {
    presentation: Option<WpPresentation>,
    clock: Option<u32>,
    /// The refresh rate of the output a frame was shown on in millihertz, by request, from `sync_output`.
    synced: HashMap<u64, u32>,
    shared: Arc<Shared>,
}

impl Binding {
    /// A binding for a desktop whose one output refreshes at `lone_output_mhz` millihertz (zero: it has none or several).
    pub(crate) fn new(lone_output_mhz: u32) -> Self {
        Self {
            presentation: None,
            clock: None,
            synced: HashMap::new(),
            shared: Arc::new(Shared {
                inner: Mutex::new(Inner {
                    fallback_mhz: lone_output_mhz,
                    ..Inner::default()
                }),
                outstanding: AtomicUsize::new(0),
            }),
        }
    }

    /// Binds the global of the registry the presentation needs: the desktop's `wp_presentation`. Never an output.
    pub(crate) fn bind(
        &mut self,
        registry: &WlRegistry,
        name: u32,
        interface: &str,
        version: u32,
        handle: &QueueHandle<HostState>,
    ) {
        if interface == WpPresentation::interface().name && self.presentation.is_none() {
            self.presentation = Some(registry.bind(name, version.min(2), handle, ()));
        }
    }

    /// The handle the window asks for feedback and reads answers through.
    pub(crate) fn handle(&self, connection: &Connection, queue: &QueueHandle<HostState>) -> HostPresentation {
        HostPresentation {
            connection: connection.clone(),
            queue: queue.clone(),
            presentation: self.presentation.clone(),
            shared: Arc::clone(&self.shared),
        }
    }

    /// Whether a feedback request waits for the desktop.
    pub(crate) fn waiting(&self) -> bool {
        self.shared.outstanding.load(Ordering::Relaxed) > 0
    }
}

/// The window's end of the desktop's presentation feedback. Clones share one binding.
#[derive(Clone)]
pub struct HostPresentation {
    connection: Connection,
    queue: QueueHandle<HostState>,
    presentation: Option<WpPresentation>,
    shared: Arc<Shared>,
}

impl std::fmt::Debug for HostPresentation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HostPresentation")
            .field("offered", &self.presentation.is_some())
            .finish_non_exhaustive()
    }
}

impl HostPresentation {
    /// Asks the desktop for the feedback of the next picture `window` paints, and answers the request's number. [`None`]
    /// when the desktop has no `wp_presentation` or the window is not on Wayland.
    ///
    /// The request must be made before the paint is committed: the desktop answers the commit that follows it.
    pub fn request(&self, window: &impl HasWindowHandle) -> Option<u64> {
        let presentation = self.presentation.as_ref()?;
        let surface = surface_of(&self.connection, window)?;
        let tag = {
            let mut inner = lock(&self.shared);
            inner.next += 1;
            inner.next
        };
        self.shared.outstanding.fetch_add(1, Ordering::Relaxed);
        presentation.feedback(&surface, &self.queue, tag);
        // The reader flushes on its turn; the paint's commit follows on the same connection, so the request is sent with
        // it at the latest.
        Some(tag)
    }

    /// The requests the desktop answered since the last call: their number, and what it said (`None`: it discarded the
    /// frame).
    #[must_use]
    pub fn take_done(&self) -> Vec<(u64, Option<Shown>)> {
        std::mem::take(&mut lock(&self.shared).done)
    }

    /// The refresh rate of the monitor the window is on in millihertz, as the desktop last said it: of a frame shown, or
    /// of the desktop's one output before any is. [`None`] when it has said nothing.
    #[must_use]
    pub fn refresh_mhz(&self) -> Option<u32> {
        let inner = lock(&self.shared);
        let stated = if inner.refresh_mhz > 0 {
            inner.refresh_mhz
        } else {
            inner.fallback_mhz
        };
        (stated > 0).then_some(stated)
    }
}

/// The `wl_surface` of a window, as a proxy on this connection.
#[allow(unsafe_code)]
fn surface_of(connection: &Connection, window: &impl HasWindowHandle) -> Option<WlSurface> {
    let RawWindowHandle::Wayland(handle) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    // SAFETY: the handle's `surface` is the `wl_surface` winit made on the `wl_display` this connection adopted, and the
    // window it belongs to is alive: the caller holds it for the call. `from_ptr` checks the pointer is a proxy of the
    // interface named before it makes the id.
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), handle.surface.as_ptr().cast()) }.ok()?;
    WlSurface::from_id(connection, id).ok()
}

/// A refresh period in nanoseconds as a rate in millihertz, rounded.
fn period_mhz(refresh_ns: u32) -> u32 {
    if refresh_ns == 0 {
        return 0;
    }
    u32::try_from((1_000_000_000_000_u64 + u64::from(refresh_ns) / 2) / u64::from(refresh_ns)).unwrap_or(0)
}

/// The refresh rate of the current mode of `output` in millihertz, from the data winit keeps for the outputs it bound;
/// zero when it keeps none (an output of another owner, or one the desktop already removed).
fn output_refresh_mhz(output: &WlOutput) -> u32 {
    output
        .data::<OutputData>()
        .and_then(|data| {
            data.with_output_info(|info| {
                info.modes
                    .iter()
                    .find(|mode| mode.current)
                    .map(|mode| mode.refresh_rate)
            })
        })
        .and_then(|mhz| u32::try_from(mhz).ok())
        .unwrap_or(0)
}

/// The refresh rate in millihertz of the desktop's one output, or zero when it has none, several, or cannot be asked.
///
/// It is read on a connection of the devkit's own, which is closed on return: a client that binds a `wl_output` is told
/// when its surfaces enter it, and winit must not be told of an output it did not make (see the module documentation).
pub(crate) fn lone_output_refresh() -> u32 {
    #[derive(Default)]
    struct Outputs {
        refresh: Vec<(ObjectId, u32)>,
    }

    impl Dispatch<WlRegistry, ()> for Outputs {
        fn event(
            _: &mut Self,
            registry: &WlRegistry,
            event: wl_registry::Event,
            (): &(),
            _: &Connection,
            handle: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global {
                name,
                interface,
                version,
            } = event
                && interface == WlOutput::interface().name
            {
                registry.bind::<WlOutput, _, _>(name, version.min(OUTPUT_VERSION), handle, ());
            }
        }
    }

    impl Dispatch<WlOutput, ()> for Outputs {
        fn event(
            state: &mut Self,
            output: &WlOutput,
            event: wl_output::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wl_output::Event::Mode {
                flags: WEnum::Value(flags),
                refresh,
                ..
            } = event
                && flags.contains(wl_output::Mode::Current)
            {
                let refresh = u32::try_from(refresh).unwrap_or(0);
                match state.refresh.iter_mut().find(|(id, _)| *id == output.id()) {
                    Some(known) => known.1 = refresh,
                    None => state.refresh.push((output.id(), refresh)),
                }
            }
        }
    }

    let Ok(connection) = Connection::connect_to_env() else {
        return 0;
    };
    let mut queue = connection.new_event_queue::<Outputs>();
    connection.display().get_registry(&queue.handle(), ());
    let mut state = Outputs::default();
    // The registry names the outputs on the first round trip, and the outputs state their modes on the second.
    if queue.roundtrip(&mut state).is_err() || queue.roundtrip(&mut state).is_err() {
        return 0;
    }
    match state.refresh.as_slice() {
        [(_, refresh)] => *refresh,
        _ => 0,
    }
}

impl Dispatch<WpPresentation, ()> for HostState {
    fn event(
        state: &mut Self,
        _: &WpPresentation,
        event: wp_presentation::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_presentation::Event::ClockId { clk_id } = event {
            state.presentation.clock = Some(clk_id);
        }
    }
}

impl Dispatch<WpPresentationFeedback, u64> for HostState {
    fn event(
        state: &mut Self,
        _: &WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        tag: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let binding = &mut state.presentation;
        match event {
            wp_presentation_feedback::Event::SyncOutput { output } => {
                binding.synced.insert(*tag, output_refresh_mhz(&output));
            }
            wp_presentation_feedback::Event::Presented {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
                refresh,
                flags,
                ..
            } => {
                let flags = match flags {
                    WEnum::Value(flags) => flags,
                    WEnum::Unknown(bits) => wp_presentation_feedback::Kind::from_bits_truncate(bits),
                };
                let seconds = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
                let time_ns = if binding.clock == Some(CLOCK_MONOTONIC) {
                    seconds.saturating_mul(1_000_000_000).saturating_add(u64::from(tv_nsec))
                } else {
                    0
                };
                let synced = binding.synced.remove(tag).unwrap_or(0);
                let stated = period_mhz(refresh);
                let refresh_mhz = if stated > 0 { stated } else { synced };
                let shown = Shown {
                    time_ns,
                    refresh_ns: refresh,
                    vsync: flags.contains(wp_presentation_feedback::Kind::Vsync),
                    hardware: flags.contains(wp_presentation_feedback::Kind::HwClock),
                };
                answer(&binding.shared, *tag, Some(shown), refresh_mhz);
            }
            wp_presentation_feedback::Event::Discarded => {
                binding.synced.remove(tag);
                answer(&binding.shared, *tag, None, 0);
            }
            _ => {}
        }
    }
}

/// The desktop answered request `tag`.
fn answer(shared: &Shared, tag: u64, shown: Option<Shown>, refresh_mhz: u32) {
    let mut inner = lock(shared);
    inner.done.push((tag, shown));
    if refresh_mhz > 0 {
        inner.refresh_mhz = refresh_mhz;
    }
    drop(inner);
    shared.outstanding.fetch_sub(1, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_period_is_a_rate_in_millihertz() {
        assert_eq!(period_mhz(6_944_444), 144_000);
        assert_eq!(period_mhz(20_000_000), 50_000);
        assert_eq!(period_mhz(16_666_667), 60_000);
        assert_eq!(period_mhz(0), 0, "a desktop that states no period states no rate");
    }

    #[test]
    fn an_answer_is_kept_for_the_window_and_its_rate_is_the_latest_stated() {
        let shared = Shared::default();
        shared.outstanding.store(2, Ordering::Relaxed);
        answer(&shared, 1, Some(Shown::default()), 144_000);
        answer(&shared, 2, None, 0);
        let inner = lock(&shared);
        assert_eq!(inner.done.len(), 2);
        assert_eq!(
            inner.refresh_mhz, 144_000,
            "a discarded frame states no rate and keeps the last"
        );
        assert_eq!(shared.outstanding.load(Ordering::Relaxed), 0);
    }
}
