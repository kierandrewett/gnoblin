//! The nested backend: a session that is a Wayland client of the compositor hosting it.
//!
//! This is the production half of hosting sessions: the display manager is a Gnoblin host, and each signed-in user's
//! session is a Gnoblin whose
//! outputs are surfaces of the host. One nested output is one `xdg_toplevel` on the
//! parent, which is what makes a session a window of the login screen rather than a
//! second display server.
//!
//! # The four directions of the wire
//!
//! | Direction      | Mechanism                                                                   |
//! | -------------- | --------------------------------------------------------------------------- |
//! | size and scale | `xdg_toplevel.configure` and `wp_fractional_scale_v1.surface_preferred_scale` |
//! | pixels         | `wl_shm` buffers, damage stated with `damage_buffer`                         |
//! | pacing         | one `wl_surface.frame` callback per committed frame                         |
//! | input          | the parent's `wl_seat`: keyboard with its keymap, pointer and touch         |
//!
//! and four directions back: a configure becomes [`BackendEvent::OutputResized`], a
//! closed toplevel [`BackendEvent::OutputDisconnected`], a dead connection
//! [`BackendEvent::Disconnected`], and everything under the pointer an
//! [`InputEvent`](crate::InputEvent).
//!
//! # One renderer path with the other backends, presented through shared memory
//!
//! Each output is drawn offscreen by the renderer the session names ([`NestedConfig::renderer`]: software, GLES or
//! Vulkan, the same [`AnyRenderer`](crate::render::renderer::AnyRenderer) the headless backend draws with). The
//! frame is read back with the cursor composed in and written into a `wl_shm` slot, so the host receives the same
//! pixels whichever renderer drew them, and every GPU-facing question of the contract (dmabuf import, Views on the
//! GPU, effects, the memory footprint, the texture limit) is answered by the renderer through the code the headless
//! backend shares ([`crate::gpu`]), not by a nested variant of it.
//!
//! Where the host imports GPU buffers (`zwp_linux_dmabuf_v1`) and the session draws with GLES, the frame is instead drawn
//! into a buffer allocated on the host's device and handed over, which skips the readback ([`present_dmabuf`]). It is
//! the same `draw` then `present` to [`Backend`], and a buffer the host refuses, a device that cannot be allocated on or a
//! frame composed larger than the display goes through the readback path, so no frame is lost.
//!
//! # The window's frame
//!
//! Each toplevel asks the host to draw its frame (`xdg-decoration`, server-side) and has the host's frame when it is offered:
//!
//! | The host                                        | The window                                                  |
//! | ----------------------------------------------- | ----------------------------------------------------------- |
//! | answers server-side (Sway, KDE, a Gnoblin)      | has the host's frame, or the one the host's plugin draws    |
//! | answers client-side (GNOME), or has no protocol | has no frame: Gnoblin draws none                            |
//!
//! The session's output is the size of the whole window the host configured, and the session's pointer coordinates are
//! the surface's own. [`Nested::decoration_answer`] says what the host answered.
//!
//! //! # Failure modes first
//!
//! 1. **A frame is drawn into a buffer the parent is still reading.** `surface`'s slot
//!    ring is only released by the parent's `wl_buffer.release`, and a frame with no
//!    free slot presents nothing:
//!    `surface::ring_tests::a_slot_in_flight_is_not_taken_twice`.
//! 2. **A resize storm leaves the output on a size that is already gone.** The records
//!    keep one pending configure per output, so a hundred configures between two
//!    dispatches become one [`BackendEvent::OutputResized`] of the final size:
//!    `records::tests::a_resize_storm_reports_the_latest_size_once` and, from the host's
//!    side, `gnoblin-wayland`'s `tests/nested.rs::a_host_resize_reconfigures_the_nested_output`.
//! 3. **The parent disappears mid-frame.** Every read, dispatch and flush failure marks
//!    the backend disconnected, reports [`BackendEvent::Disconnected`] once and makes
//!    every later frame an unknown output instead of a panic:
//!    `gnoblin-wayland`'s `tests/nested.rs::killing_the_host_reports_a_disconnect_without_panicking`.
//! 4. **A scale of zero or a non-finite one makes an output nothing can be drawn on.** A
//!    scale that is not a positive finite number is the identity scale:
//!    `tests::a_scale_that_is_not_a_number_is_the_identity`.
//! 5. **Input arrives before there is an output to attribute it to.** The pointer only
//!    has an output once the parent has said it entered a configured surface, so a
//!    motion before the first configure is dropped and counted:
//!    `input::tests::a_motion_without_an_output_is_dropped` and
//!    `records::tests::a_surface_has_no_output_before_its_first_configure`.
//! 6. **The parent closes the toplevel and the session keeps drawing into it.** A close
//!    is one [`BackendEvent::OutputDisconnected`] and the output stops being driven:
//!    `records::tests::a_close_is_reported_once`.
//! 7. **A parent that never configures leaves a session with no size.** Connecting waits
//!    for the first configure and fails with [`NestedError::NotConfigured`] rather than
//!    reporting an output with no pixels: `tests::an_unconfigured_surface_is_not_an_output`.
//! 8. **A frame reaches the parent before it asked for one.** [`NestedTarget::present`]
//!    refuses while a frame callback is outstanding, and
//!    [`crate::Backend::render`] does not even describe a frame:
//!    `gnoblin-wayland`'s `tests/nested.rs::a_frame_waits_for_the_hosts_frame_callback`.
//!    The host keeps an output's damage until the output is asked about, so what changed
//!    meanwhile is drawn after the parent's answer, and a pointer that moved on the way
//!    leaves no old picture and does not freeze: `gnoblin-wayland`'s `tests/cursor_trail.rs`.
//! 9. **A supersample factor the parent's window cannot honour.** The renderer composes at the factor and the frame is
//!    averaged down into the `wl_shm` buffer, which stays the size of the parent's window; a parent that rounded a
//!    fractional scale (no viewport) has a buffer that is not the mode, and the factor is refused for it by name
//!    (`surface::NestedTarget::check_supersample`). A configure from the parent keeps the factor.
//!    From the host's side: `gnoblin-wayland`'s `tests/nested.rs::a_nested_output_can_be_supersampled`.
//! 10. **The parent's window overrides what the configuration set.** [`Backend::configure_output`] sets a mode (its
//!     size and its refresh rate) and a scale over what the parent gives the window, each one on its own, and a later
//!     configure, scale preference or move to another parent output changes only what the session did not set: the
//!     size is kept by asking the parent for a window of exactly those pixels, and a chosen refresh rate holds frames
//!     back to it. A value set back to the parent's own follows the parent again:
//!     `tests::a_chosen_value_wins_over_the_parent_and_the_parent_own_value_follows_it` and, from the host's side,
//!     `gnoblin-wayland`'s `tests/nested.rs::the_configuration_wins_over_the_hosts_mode_and_scale`.
//! 11. **A refresh rate the parent never stated.** The output reports the rate of the parent output its window is on,
//!     and follows the window to another one. Only a parent that states no rate at all gives
//!     [`DEFAULT_REFRESH_MHZ`], and that is logged: `gnoblin-wayland`'s
//!     `tests/nested.rs::a_nested_output_reports_the_rate_and_scale_of_the_host_output_it_is_on`.
//! 12. **A frame stamped with the time `render` returned, not the time the parent showed it.** A parent that offers
//!     `wp_presentation` is asked for the feedback of every frame the host queued, and the host is told what it
//!     answers (`Backend::reports_presentation`): the time of the parent's frame, on `CLOCK_MONOTONIC`, its sequence,
//!     its refresh period and whether it was a vertical blank. The parent usually answers a frame callback before
//!     it shows the frame, so up to [`feedback::PRESENTATION_DEPTH`] frames wait and are reported in order. A parent
//!     with no `wp_presentation`, or one on a clock this session cannot read, leaves the frame stamped when it is
//!     drawn, and a parent that states no output rate gives the output the refresh period its feedback states:
//!     `gnoblin-wayland`'s `tests/nested_presentation.rs`.

/// The parent's presentation feedback for the frames this session presents.
mod feedback;
/// The parent-facing protocol handler: state and event dispatch.
mod handler;
/// What the parent's dmabuf import accepts.
mod host_dmabuf;
/// Translation of the parent's pointer, keyboard and touch events.
mod input;
/// Presenting frames as GPU buffers the parent imports.
mod present_dmabuf;
/// Per-output records and the table the parent's events update.
mod records;
/// Each nested output's surface, pool and frame presentation.
mod surface;
/// The parent's tablets, tools and pads, converted into the contract's events.
mod tablet;

use std::io;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction};
use wayland_client::backend::WaylandError;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_compositor, wl_data_device_manager, wl_output, wl_seat, wl_shm};
use wayland_client::{Connection, EventQueue, Proxy};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1;
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibit_manager_v1;
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1;
use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_pointer_constraints_v1;
use wayland_protocols::wp::pointer_gestures::zv1::client::zwp_pointer_gestures_v1;
use wayland_protocols::wp::presentation_time::client::wp_presentation;
use wayland_protocols::wp::primary_selection::zv1::client::zwp_primary_selection_device_manager_v1;
use wayland_protocols::wp::relative_pointer::zv1::client::zwp_relative_pointer_manager_v1;
use wayland_protocols::wp::tablet::zv2::client::zwp_tablet_manager_v2;
use wayland_protocols::wp::viewporter::client::wp_viewporter;
use wayland_protocols::xdg::decoration::zv1::client::zxdg_decoration_manager_v1;
use wayland_protocols::xdg::shell::client::xdg_wm_base;
use wayland_protocols::xdg::toplevel_icon::v1::client::xdg_toplevel_icon_manager_v1;

use gnoblin_output::DisplayMode;
use gnoblin_types::{Orientation, OutputId, Scale, Size};

pub use handler::DecorationAnswer;
pub use input::AXIS_STEP;
pub use present_dmabuf::{DmabufPresenter, GbmPresenter, PresentRefusal};
pub use surface::NestedTarget;

use crate::gpu::DmabufHub;
use crate::loop_wake::{LoopWake, Queued};
use crate::render::renderer::{GpuShare, RendererKind};
use crate::{Backend, BackendError, BackendEvent, Host, InputSource, Output, Present, Target};
use gnoblin_config::RendererChoice;
use gnoblin_render_frame::error::RenderError;
use gnoblin_render_frame::frame::{OutputFrame, SecureTreatment};
use gnoblin_render_frame::image::Image;

use handler::{Bound, Handler, HostOutput};
use records::ParentGrant;
use surface::{BufferPlan, physical_extent};

use crate::log;

/// The size a nested output starts at when the parent leaves the size to the session.
///
/// xdg-shell states zero on both axes for "choose for yourself", and an output that
/// chooses has to choose something: it is the size the headless backend defaults to, so
/// a session's first window is placed the same way on either backend.
pub const UNCONSTRAINED_SIZE: Size = Size::new(1024, 768);

/// The connector name the first nested output gets.
pub const DEFAULT_CONNECTOR: &str = "NESTED-1";

/// The application id a nested session's toplevels carry.
pub const DEFAULT_APP_ID: &str = "org.gnoblin.Session";

/// The refresh rate a nested output reports when the parent's output states none.
///
/// A nested output is not scanned out, so its refresh rate is the rate of the parent output its window is on, and it
/// follows the window from one parent output to another. Only a parent that states no rate for any of its outputs
/// leaves the output at this one, and the session logs that it did.
pub const DEFAULT_REFRESH_MHZ: u32 = 60_000;

/// The denominator `wp_fractional_scale_v1` states its preferred scale over.
const SCALE_DENOMINATOR: u32 = 120;

/// How many round trips [`Nested::connect`] waits for the first configure.
///
/// One is enough for a parent that answers at once, and a parent that places the window
/// needs a frame or two of its own; this is a bound on a broken parent, not a schedule.
const CONFIGURE_ROUNDTRIPS: u32 = 32;

/// What the session set of one output over what the parent gives its window, through [`Backend::configure_output`].
///
/// The configuration wins where it says something, and the output follows the parent's window where it says nothing,
/// so each value is kept apart: a configure from the parent changes only the ones that are [`None`].
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Chosen {
    /// The mode's size in pixels, over the size of the parent's window at the parent's scale.
    size: Option<Size>,
    /// The refresh rate in millihertz, over the rate of the parent output the window is on.
    refresh_mhz: Option<u32>,
    /// The scale the output composes at, over the scale the parent prefers for the window.
    scale: Option<Scale>,
}

/// The mode and the scale the parent's window gives an output when the session sets neither.
fn natural(parent: ParentGrant) -> (DisplayMode, Scale) {
    let refresh = match parent.refresh_mhz {
        0 => DEFAULT_REFRESH_MHZ,
        refresh => refresh,
    };
    let mode = DisplayMode::new(
        physical_extent(parent.size.width, parent.scale),
        physical_extent(parent.size.height, parent.scale),
        refresh,
    );
    (mode, parent.scale)
}

/// What the session has chosen of an output once it is asked to drive it at `wanted`, from what it had `chosen`, what
/// the output is at `now` and what the parent's window gives it, `natural`.
///
/// Each of the size, the refresh rate and the scale is chosen when `wanted` moves it from `now`, and given back to the
/// parent when it moves to the parent's own; one that `wanted` leaves where it is keeps whatever was chosen, so a call
/// that changes only the supersample factor (and states the mode and scale the output has) changes no choice.
fn rechoose(
    mut chosen: Chosen,
    (now_mode, now_scale): (DisplayMode, Scale),
    (natural_mode, natural_scale): (DisplayMode, Scale),
    (mode, scale): (DisplayMode, Scale),
) -> Chosen {
    let size = Size::new(mode.width, mode.height);
    if size != Size::new(now_mode.width, now_mode.height) {
        chosen.size = (size != Size::new(natural_mode.width, natural_mode.height)).then_some(size);
    }
    if mode.refresh_mhz != now_mode.refresh_mhz {
        chosen.refresh_mhz = (mode.refresh_mhz != natural_mode.refresh_mhz).then_some(mode.refresh_mhz);
    }
    if scale != now_scale {
        chosen.scale = (scale != natural_scale).then_some(scale);
    }
    chosen
}

/// The shortest time between two frames at `refresh_mhz`.
fn frame_interval(refresh_mhz: u32) -> Duration {
    Duration::from_nanos(1_000_000_000_000 / u64::from(refresh_mhz.max(1)))
}

/// A scale as a person reads it, for the log: `1`, `1.5`, `1.25`.
fn scale_text(scale: Scale) -> String {
    scale.as_f64().to_string()
}

/// A mode as a person reads it, for the log: `1600x900@144.000`.
fn mode_text(mode: DisplayMode) -> String {
    format!(
        "{}x{}@{:.3}",
        mode.width,
        mode.height,
        f64::from(mode.refresh_mhz) / 1000.0
    )
}

/// Wakes the event loop when an output whose refresh rate the session chose may present its next frame. The loop
/// wakes for the parent's frame callbacks on its own; a frame held back for the chosen rate needs this to be sent.
struct Pacer {
    /// A monotonic `timerfd`, or [`None`] when the system gave none: the chosen rate is then not kept, and that is logged.
    timer: Option<OwnedFd>,
    /// When the timer is set to fire, so a later deadline does not push an earlier one back.
    armed: Option<Instant>,
}

impl Pacer {
    fn new() -> Self {
        use rustix::time::{TimerfdClockId, TimerfdFlags, timerfd_create};
        let timer = timerfd_create(
            TimerfdClockId::Monotonic,
            TimerfdFlags::CLOEXEC | TimerfdFlags::NONBLOCK,
        )
        .map_err(|error| {
            log::warn!(area = "nested", %error, "no timer for frame pacing; a refresh rate the configuration sets is not kept");
        })
        .ok();
        Self { timer, armed: None }
    }

    /// Whether a frame can be held back and sent later.
    fn available(&self) -> bool {
        self.timer.is_some()
    }

    /// Has the timer fire at `at`, unless it fires sooner already.
    fn arm(&mut self, at: Instant) {
        use rustix::time::{Itimerspec, TimerfdTimerFlags, Timespec, timerfd_settime};
        let Some(timer) = &self.timer else {
            return;
        };
        let now = Instant::now();
        if self.armed.is_some_and(|armed| armed > now && armed <= at) {
            return;
        }
        // A zero `it_value` disarms a timerfd, so a deadline that has passed fires after the smallest wait instead.
        let wait = at.saturating_duration_since(now).max(Duration::from_nanos(1));
        let value = Itimerspec {
            it_interval: Timespec { tv_sec: 0, tv_nsec: 0 },
            it_value: Timespec {
                tv_sec: i64::try_from(wait.as_secs()).unwrap_or(i64::MAX),
                tv_nsec: i64::from(wait.subsec_nanos()),
            },
        };
        match timerfd_settime(timer, TimerfdTimerFlags::empty(), &value) {
            Ok(_) => self.armed = Some(at),
            Err(error) => log::warn!(area = "nested", %error, "the frame pacing timer could not be set"),
        }
    }
}

/// One output the session asks the parent to host.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct OutputSpec {
    /// The connector name the session's configuration and its clients see.
    pub connector: String,
    /// Whether to ask the parent to show the surface full screen.
    ///
    /// A hosting compositor is a kiosk with one client, so a hosted session asks for this
    /// and the host's configuration decides what it means. It is off by default because
    /// the same backend also replaces the winit development window, and a development
    /// session is a window its host places. A parent that does not implement fullscreen
    /// answers with a configure of its own choosing, which the output follows all the
    /// same.
    pub fullscreen: bool,
}

impl Default for OutputSpec {
    fn default() -> Self {
        Self {
            connector: DEFAULT_CONNECTOR.to_owned(),
            fullscreen: false,
        }
    }
}

impl OutputSpec {
    /// An output with this connector name.
    #[must_use]
    pub fn new(connector: impl Into<String>) -> Self {
        Self {
            connector: connector.into(),
            ..Self::default()
        }
    }

    /// The same output, asking the parent to show it full screen.
    #[must_use]
    pub fn fullscreen(mut self) -> Self {
        self.fullscreen = true;
        self
    }
}

/// How a nested session connects to the compositor hosting it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NestedConfig {
    /// The parent compositor's Wayland socket.
    pub socket: PathBuf,
    /// The application id the session's toplevels carry.
    pub app_id: String,
    /// The icon name the session's toplevels carry (`xdg_toplevel_icon_v1`), looked up in the host's icon theme.
    /// A host that does not offer the protocol shows its own default icon.
    pub icon: Option<String>,
    /// The title the parent's window list shows, one per output with its connector
    /// name appended.
    pub title: String,
    /// The outputs to ask the parent for, in connection order.
    ///
    /// One per entry; a session with two monitors has two entries and the parent places
    /// two windows.
    pub outputs: Vec<OutputSpec>,
    /// What a capture draws in place of a secure layer.
    pub secure_treatment: SecureTreatment,
    /// The renderer every output draws with, as `compositor.renderer` names it. `auto` is a GPU renderer when the host
    /// names a render node and one starts on it, GLES first and then Vulkan ([`RendererKind::NESTED_AUTO`]), and
    /// software otherwise; each renderer that does not start is logged with why. [`NestedConfig::new`] starts with
    /// software, so a library caller draws on the CPU unless it asks; the compositor passes the setting, `auto` by default.
    pub renderer: RendererChoice,
    /// The size an output starts at when the parent leaves the size to the session (xdg-shell's zero by zero
    /// configure). A parent that states a size always wins.
    pub initial_size: Size,
    /// Whether frames are presented as GPU buffers through the parent's `zwp_linux_dmabuf_v1` where it offers one and the
    /// session draws with GLES. Off, or without both, every frame is read back into shared memory.
    pub dmabuf: bool,
}

impl NestedConfig {
    /// A session on `socket` with one full-screen output.
    #[must_use]
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
            app_id: DEFAULT_APP_ID.to_owned(),
            icon: Some(DEFAULT_APP_ID.to_owned()),
            title: "Gnoblin session".to_owned(),
            outputs: vec![OutputSpec::default()],
            secure_treatment: SecureTreatment::default(),
            renderer: RendererChoice::Software,
            initial_size: UNCONSTRAINED_SIZE,
            dmabuf: true,
        }
    }
}

/// Why a nested session could not start or stopped.
#[derive(Debug)]
pub enum NestedError {
    /// The parent's socket could not be reached.
    Connect(io::Error),
    /// The parent does not advertise a global a session cannot work without.
    MissingGlobal(&'static str),
    /// The parent never configured a surface, so there is no size to draw at.
    NotConfigured,
    /// The parent and this backend agree on no 32-bit `wl_shm` format, or the configure
    /// asked for a size this backend will not allocate.
    NoFormat,
    /// A buffer pool could not be created.
    Buffer(io::Error),
    /// A renderer could not be created.
    Render(RenderError),
    /// The output cannot be composed at that supersample factor, and the message says why.
    Supersample(String),
    /// The connection to the parent is gone.
    Disconnected,
}

impl std::fmt::Display for NestedError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connect(error) => write!(formatter, "the parent compositor could not be reached: {error}"),
            Self::MissingGlobal(name) => write!(formatter, "the parent does not offer {name}"),
            Self::NotConfigured => write!(formatter, "the parent never configured a nested surface"),
            Self::NoFormat => write!(
                formatter,
                "the parent offers no shared-memory format this session can draw"
            ),
            Self::Buffer(error) => write!(formatter, "a buffer pool could not be created: {error}"),
            Self::Render(error) => write!(formatter, "the renderer could not be created: {error}"),
            Self::Supersample(reason) => write!(formatter, "{reason}"),
            Self::Disconnected => write!(formatter, "the connection to the parent compositor ended"),
        }
    }
}

impl std::error::Error for NestedError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Connect(error) | Self::Buffer(error) => Some(error),
            Self::Render(error) => Some(error),
            _ => None,
        }
    }
}

/// A session hosted by another compositor: one toplevel per output.
pub struct Nested {
    /// The Wayland connection to the parent compositor.
    connection: Connection,
    /// The event queue the parent's events are read into before dispatch.
    queue: EventQueue<Handler>,
    /// The state that events from the parent are dispatched into.
    handler: Handler,
    /// The target for each output index, or [`None`] for an output the parent has not
    /// configured yet or has closed.
    targets: Vec<Option<NestedTarget>>,
    /// The live outputs, in connection order, for the contract's slice.
    outputs: Vec<Output>,
    /// State changes waiting for the next dispatch.
    pending: Vec<BackendEvent>,
    /// The frame description the host fills, kept here so a steady frame allocates
    /// nothing.
    frame: OutputFrame,
    /// Set by the event-loop source when the parent's socket is readable.
    readable: Arc<AtomicBool>,
    /// What a capture draws in place of a secure layer, from the session's configuration.
    secure_treatment: SecureTreatment,
    /// The renderer every output of this session draws with: the one `auto` picked once the first output was made.
    renderer: RendererKind,
    /// Whether `compositor.renderer` is `auto` and no output has been made yet, so the next output tries the renderers in
    /// [`RendererKind::NESTED_AUTO`]'s order.
    renderer_auto: bool,
    /// What clients were offered of a GPU buffer, kept so each import and copy is checked against it.
    dmabuf: DmabufHub,
    /// What the outputs share on the GPU: one Vulkan device, on the host's main device when the machine has it.
    share: GpuShare,
    /// Why the renderer could not be created for an output, until [`Nested::connect`] reports it: a session whose
    /// renderer is refused waits for no configure that will ever succeed.
    render_refused: Option<RenderError>,
    /// What a [`NestedHandle`] queued, applied by the next dispatch.
    requests: Arc<Mutex<HandleRequests>>,
    /// What wakes the session's loop for a request a [`NestedHandle`] queued, once the backend is registered in it.
    wake: Arc<LoopWake>,
    /// The identity the next output a handle connects gets. A counter, so an output that was closed is never named again.
    next_output: u64,
    /// The title every toplevel's connector is appended to.
    title: String,
    /// What allocates and fills the GPU buffers frames are presented in, when the session presents through the parent's
    /// dmabuf import.
    presenter: Option<surface::SharedPresenter>,
    /// What the parent's dmabuf import last said, which each target is given when it changes.
    dmabuf_offer: host_dmabuf::HostDmabuf,
    /// What the session set of each output over the parent's window, by output index.
    chosen: Vec<Chosen>,
    /// Whether the log has said, for each output index, that the parent states no refresh rate for it, so a parent
    /// that never states one is logged once and not on every resize.
    unrated: Vec<bool>,
    /// What wakes the loop for a frame a chosen refresh rate held back.
    pacer: Pacer,
}

impl std::fmt::Debug for Nested {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Nested")
            .field("outputs", &self.outputs)
            .field("targets", &self.targets.len())
            .field("pending", &self.pending)
            .field("connected", &self.handler.table().is_connected())
            .finish_non_exhaustive()
    }
}

impl Nested {
    /// Connects to the parent and creates one surface per configured output.
    ///
    /// The call waits for the parent's first configure, because
    /// [`Backend::outputs`] answers the composition root's question about where a
    /// session can place a window: a backend that returned before it had a size would
    /// answer "nowhere".
    ///
    /// # Errors
    ///
    /// [`NestedError::Connect`] when the socket cannot be reached,
    /// [`NestedError::MissingGlobal`] when the parent is not a compositor a session can
    /// run on, [`NestedError::NotConfigured`] when it never answers with a size,
    /// [`NestedError::NoFormat`] when it offers no shared-memory format, and
    /// [`NestedError::Buffer`] or [`NestedError::Render`] when the first output cannot
    /// be created.
    pub fn connect(config: &NestedConfig) -> Result<Self, NestedError> {
        let stream = std::os::unix::net::UnixStream::connect(&config.socket).map_err(NestedError::Connect)?;
        let connection =
            Connection::from_socket(stream).map_err(|error| NestedError::Connect(io::Error::other(error)))?;
        let (globals, queue) = registry_queue_init::<Handler>(&connection)
            .map_err(|error| NestedError::Connect(io::Error::other(error)))?;
        let qh = queue.handle();
        let compositor: wl_compositor::WlCompositor = globals
            .bind(&qh, 1..=4, ())
            .map_err(|_| NestedError::MissingGlobal("wl_compositor"))?;
        let shm: wl_shm::WlShm = globals
            .bind(&qh, 1..=1, ())
            .map_err(|_| NestedError::MissingGlobal("wl_shm"))?;
        let wm_base: xdg_wm_base::XdgWmBase = globals
            .bind(&qh, 1..=5, ())
            .map_err(|_| NestedError::MissingGlobal("xdg_wm_base"))?;
        let seat_global: wl_seat::WlSeat = globals
            .bind(&qh, 1..=8, ())
            .map_err(|_| NestedError::MissingGlobal("wl_seat"))?;
        // The scale protocols are optional: without them the integer scale of the parent outputs a surface is on is
        // the scale the session composes at.
        let fractional_manager = globals
            .bind::<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, Handler, ()>(&qh, 1..=1, ())
            .ok();
        let viewporter = globals
            .bind::<wp_viewporter::WpViewporter, Handler, ()>(&qh, 1..=1, ())
            .ok();
        // The shortcut inhibitor and the gestures are optional too: a parent without them keeps its shortcuts, and
        // delivers no swipe or pinch.
        let shortcuts_manager = globals
            .bind::<zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1, Handler, ()>(
                &qh,
                1..=1,
                (),
            )
            .ok();
        let gestures_manager = globals
            .bind::<zwp_pointer_gestures_v1::ZwpPointerGesturesV1, Handler, ()>(&qh, 1..=1, ())
            .ok();
        // Relative motion and pointer constraints are optional: without them a lock in the session holds the
        // session's pointer and not the host's.
        let relative_manager = globals
            .bind::<zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1, Handler, ()>(&qh, 1..=1, ())
            .ok();
        let constraints_manager = globals
            .bind::<zwp_pointer_constraints_v1::ZwpPointerConstraintsV1, Handler, ()>(&qh, 1..=1, ())
            .ok();
        // The clipboard, the primary selection and tablets are optional: a parent without one shares nothing of it.
        let data_manager = globals
            .bind::<wl_data_device_manager::WlDataDeviceManager, Handler, ()>(&qh, 1..=3, ())
            .ok();
        let primary_manager = globals
            .bind::<zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1, Handler, ()>(
                &qh,
                1..=1,
                (),
            )
            .ok();
        // Version 1 only: the dial a version 2 pad adds has no event in the contract.
        let tablet_manager = globals
            .bind::<zwp_tablet_manager_v2::ZwpTabletManagerV2, Handler, ()>(&qh, 1..=1, ())
            .ok();
        // The dmabuf import is optional and asked for only by a session that wants the GPU path.
        let dmabuf_global = if config.dmabuf {
            globals
                .bind::<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, Handler, ()>(&qh, 1..=4, ())
                .ok()
        } else {
            None
        };
        let icon_manager = globals
            .bind::<xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1, Handler, ()>(&qh, 1..=1, ())
            .ok();
        // The window frame is the host's when it offers `xdg-decoration` and answers server-side; Gnoblin draws none.
        let decoration_manager = globals
            .bind::<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1, Handler, ()>(&qh, 1..=1, ())
            .ok();
        // The parent's presentation feedback is optional: without it a frame is stamped when it is drawn.
        let presentation = globals
            .bind::<wp_presentation::WpPresentation, Handler, ()>(&qh, 1..=2, ())
            .ok();
        // Every output of the parent is bound, for the scale and the refresh rate of the one a surface is on.
        let parent_outputs: Vec<(u32, u32)> = globals.contents().with_list(|list| {
            list.iter()
                .filter(|global| global.interface == wl_output::WlOutput::interface().name)
                .map(|global| (global.name, global.version))
                .collect()
        });
        let outputs = parent_outputs
            .into_iter()
            .map(|(name, version)| {
                let proxy = globals
                    .registry()
                    .bind::<wl_output::WlOutput, _, _>(name, version.min(4), &qh, ());
                HostOutput::new(name, proxy)
            })
            .collect();
        let mut handler = Handler::new(
            Bound {
                compositor,
                shm,
                wm_base,
                seat: seat_global,
                fractional_manager,
                viewporter,
                shortcuts_manager,
                gestures_manager,
                icon_manager,
                relative_manager,
                constraints_manager,
                data_manager,
                primary_manager,
                tablet_manager,
                dmabuf: dmabuf_global,
                outputs,
                decoration_manager,
                presentation,
            },
            config.app_id.clone(),
            config.icon.clone(),
            config.initial_size,
        );
        handler.ask_dmabuf_feedback(&qh);
        let count = config.outputs.len().max(1);
        for index in 0..count {
            let spec = config.outputs.get(index).cloned().unwrap_or_default();
            let title = format!("{} ({})", config.title, spec.connector);
            handler.create_output(
                &qh,
                OutputId::new(index as u64),
                &spec.connector,
                &title,
                spec.fullscreen,
            );
        }
        connection
            .flush()
            .map_err(|error| NestedError::Connect(io::Error::other(error)))?;
        let mut backend = Self {
            connection,
            queue,
            handler,
            targets: (0..count).map(|_| None).collect(),
            outputs: Vec::new(),
            pending: Vec::new(),
            frame: OutputFrame::new(),
            readable: Arc::new(AtomicBool::new(false)),
            secure_treatment: config.secure_treatment,
            renderer: match config.renderer {
                RendererChoice::Auto => RendererKind::NESTED_AUTO[0],
                named => RendererKind::from_setting(named),
            },
            renderer_auto: config.renderer == RendererChoice::Auto,
            dmabuf: DmabufHub::default(),
            share: GpuShare::default(),
            render_refused: None,
            requests: Arc::new(Mutex::new(HandleRequests::default())),
            wake: Arc::new(LoopWake::default()),
            next_output: count as u64,
            title: config.title.clone(),
            presenter: config.dmabuf.then(|| {
                std::sync::Arc::new(Mutex::new(Box::new(GbmPresenter::default()) as Box<dyn DmabufPresenter>))
            }),
            dmabuf_offer: host_dmabuf::HostDmabuf::default(),
            chosen: vec![Chosen::default(); count],
            unrated: vec![false; count],
            pacer: Pacer::new(),
        };
        backend.await_first_configures()?;
        log::info!(area = "nested", socket = %config.socket.display(), outputs = backend.outputs.len(), "connected to the parent");
        Ok(backend)
    }

    /// Presents through `presenter` instead of GBM and the renderer's own copy.
    ///
    /// A machine with no GPU cannot allocate a buffer, so a test installs the stand-in that can; the protocol is the same.
    #[must_use]
    pub fn with_dmabuf_presenter(mut self, presenter: Box<dyn DmabufPresenter>) -> Self {
        let shared: surface::SharedPresenter = std::sync::Arc::new(Mutex::new(presenter));
        for target in self.targets.iter_mut().flatten() {
            target.set_presenter(std::sync::Arc::clone(&shared));
        }
        self.presenter = Some(shared);
        self
    }

    /// The renderer the outputs draw with: the one named, or the one `auto` picked.
    #[must_use]
    pub const fn renderer(&self) -> RendererKind {
        self.renderer
    }

    /// How many frames of `output` reached the parent as GPU buffers rather than shared memory.
    #[must_use]
    pub fn gpu_presents(&self, output: OutputId) -> u64 {
        self.target_of(output).map_or(0, NestedTarget::gpu_presents)
    }

    /// Whether `output` gave the GPU path up: the parent refused a buffer, or the device allocates none.
    #[must_use]
    pub fn gpu_retired(&self, output: OutputId) -> bool {
        self.target_of(output).is_none_or(NestedTarget::gpu_retired)
    }

    /// What a target is given of the GPU path when it is made: the parent's global, what it imports and the presenter.
    fn gpu_parts(
        &self,
    ) -> Option<(
        zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
        host_dmabuf::HostDmabuf,
        surface::SharedPresenter,
    )> {
        let global = self.handler.dmabuf_global()?.clone();
        let presenter = self.presenter.clone()?;
        Some((global, self.handler.host_dmabuf().clone(), presenter))
    }

    /// A handle that can open and close output windows after a session has taken this backend.
    #[must_use]
    pub fn handle(&self) -> NestedHandle {
        NestedHandle {
            requests: Arc::clone(&self.requests),
            wake: Arc::clone(&self.wake),
        }
    }

    /// The parent's keymap, as the `xkb_v1` text it sent.
    ///
    /// [`None`] for a parent with no keyboard. The backend's [`crate::InputEvent::Key`]
    /// states evdev codes, so the layout is applied by whoever owns the keymap; this is
    /// the text it needs.
    #[must_use]
    pub fn keymap(&self) -> Option<&str> {
        self.handler.keymap()
    }

    /// Whether the parent offers `wp_fractional_scale_v1`. Without it the session follows the integer scale of the
    /// parent's `wl_output`, and a fractional scale the parent holds reaches it rounded up.
    #[must_use]
    pub fn fractional_scale_offered(&self) -> bool {
        self.handler.fractional_scale_offered()
    }

    /// How many input events could not be attributed to an output.
    #[must_use]
    pub fn dropped_input(&self) -> u64 {
        self.handler
            .table()
            .dropped()
            .saturating_add(self.handler.tablets_ignored())
    }

    /// What the parent answered when `output`'s window asked it to draw the frame (`xdg-decoration`): [`None`] when it
    /// has not answered, and for a parent that does not offer the protocol.
    #[must_use]
    pub fn decoration_answer(&self, output: OutputId) -> Option<DecorationAnswer> {
        let index = self.index(output)?;
        self.handler.decoration_answer(index)
    }

    /// Whether the parent granted the request to keep its own shortcuts from `output`'s window, which it does while
    /// the window holds the keyboard: the session's `Super` bindings then reach the session. [`None`] when the parent
    /// does not offer the protocol, or does not know the output, and the parent's shortcuts then win whenever it
    /// wants them.
    #[must_use]
    pub fn shortcuts_inhibited(&self, output: OutputId) -> Option<bool> {
        let index = self.index(output)?;
        self.handler.shortcuts_inhibited(index)
    }

    /// Waits for the parent to answer everything this session has sent.
    ///
    /// It is the blocking path, for a caller with no event loop of its own: a test that
    /// wants to read what the parent said next, and a composition root that creates a
    /// session before it starts its loop. A running session uses [`Backend::register`]
    /// and never blocks in [`Backend::dispatch`].
    ///
    /// # Errors
    ///
    /// [`NestedError::Disconnected`] when the parent has gone.
    pub fn roundtrip(&mut self) -> Result<(), NestedError> {
        if !self.handler.table().is_connected() {
            return Err(NestedError::Disconnected);
        }
        let outcome = {
            let Self { queue, handler, .. } = self;
            queue.roundtrip(handler)
        };
        match outcome {
            Ok(_) => {
                self.settle();
                Ok(())
            }
            Err(error) => {
                self.fail(error);
                self.settle();
                Err(NestedError::Disconnected)
            }
        }
    }

    /// The target of an output, for a caller that wants its presents or its pixels.
    #[must_use]
    pub fn target_of(&self, output: OutputId) -> Option<&NestedTarget> {
        self.index(output)
            .and_then(|index| self.targets.get(index))
            .and_then(Option::as_ref)
    }

    /// Waits for the parent's first configure of every output.
    fn await_first_configures(&mut self) -> Result<(), NestedError> {
        for _ in 0..CONFIGURE_ROUNDTRIPS {
            if let Some(error) = self.render_refused.take() {
                return Err(NestedError::Render(error));
            }
            if self.targets.iter().all(Option::is_some) {
                return Ok(());
            }
            self.roundtrip()?;
        }
        if let Some(error) = self.render_refused.take() {
            return Err(NestedError::Render(error));
        }
        Err(NestedError::NotConfigured)
    }

    /// Reads what the parent sent, when the event loop says there is something to read.
    fn pump(&mut self) {
        if !self.handler.table().is_connected() || !self.readable.swap(false, Ordering::AcqRel) {
            return;
        }
        let read = match self.connection.prepare_read() {
            Some(guard) => guard.read(),
            None => Ok(0),
        };
        match read {
            Ok(_) => {}
            // The source fired for a partial message another read took; there is
            // nothing to do until the next wake.
            Err(WaylandError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => return,
            Err(error) => {
                self.fail(error);
                return;
            }
        }
        let dispatched = {
            let Self { queue, handler, .. } = self;
            queue.dispatch_pending(handler)
        };
        if let Err(error) = dispatched {
            self.fail(error);
            return;
        }
        self.flush();
    }

    /// Sends what this session has queued for the parent.
    fn flush(&mut self) {
        if let Err(error) = self.connection.flush() {
            self.fail(error);
        }
    }

    /// Records that the parent is gone.
    ///
    /// Both a socket error and a message the parent should never have sent are the same
    /// thing to a session: there is nothing left to draw on.
    fn fail(&mut self, error: impl std::fmt::Debug) {
        if self.handler.table().is_connected() {
            log::warn!(area = "nested", ?error, "the connection to the parent ended");
        }
        self.handler.table_mut().disconnected();
    }

    /// Applies everything the parent's events left behind.
    fn settle(&mut self) {
        let changes = self.handler.table_mut().take_changes();
        for (index, parent) in changes.configured {
            self.configure(index, parent);
        }
        for index in changes.frame_done {
            if let Some(Some(target)) = self.targets.get_mut(index) {
                target.frame_done();
            }
        }
        for (index, generation, slot) in changes.released {
            if let Some(Some(target)) = self.targets.get_mut(index) {
                target.release(generation, slot);
            }
        }
        self.settle_dmabuf();
        let mut closed = false;
        for index in changes.closed {
            closed |= self.close_output(index);
        }
        // The person closing the last window ends the session; a handle's disconnect and a dead connection do not.
        if closed && !changes.disconnected && !self.has_window() {
            self.pending.push(BackendEvent::SessionEnded);
        }
        if changes.disconnected {
            self.report_disconnect();
        }
        self.rebuild_outputs();
    }

    /// Gives each target what the parent said about its dmabuf import: the list when it changed, and the answers about
    /// the buffers it asked for.
    fn settle_dmabuf(&mut self) {
        use handler::dmabuf::DmabufNote;
        if *self.handler.host_dmabuf() != self.dmabuf_offer {
            self.dmabuf_offer.clone_from(self.handler.host_dmabuf());
            for target in self.targets.iter_mut().flatten() {
                target.set_host_dmabuf(self.dmabuf_offer.clone());
            }
        }
        for note in self.handler.take_dmabuf_notes() {
            match note {
                DmabufNote::Created {
                    index,
                    generation,
                    slot,
                    buffer,
                } => match self.targets.get_mut(index) {
                    Some(Some(target)) => target.gpu_buffer_created(generation, slot, buffer),
                    _ => buffer.destroy(),
                },
                DmabufNote::Failed { index, generation } => {
                    if let Some(Some(target)) = self.targets.get_mut(index) {
                        target.gpu_buffer_failed(generation);
                    }
                }
            }
        }
    }

    /// What the parent gives `index`'s window, with the size its configure asked for: a size the session chose is the
    /// window's while it is chosen, and is not the parent's.
    fn parent_of(&self, index: usize) -> Option<ParentGrant> {
        let parent = self.handler.table().applied(index)?;
        Some(ParentGrant {
            size: self.handler.asked_content(index).unwrap_or(parent.size),
            ..parent
        })
    }

    /// How `index`'s output is driven for a parent window of `parent` and what the session `chosen`: its mode, the scale
    /// it composes at, and how its buffers are shown on the parent's surface. [`None`] for an output with no surface, and
    /// for a size the parent cannot show one to one.
    fn drive(&self, index: usize, parent: ParentGrant, chosen: Chosen) -> Option<(DisplayMode, Scale, BufferPlan)> {
        let objects = self.handler.objects(index)?;
        let (viewport, buffer_scale) = (objects.viewport.is_some(), objects.surface.version() >= 3);
        let (natural_mode, natural_scale) = natural(parent);
        let plan = match chosen.size {
            Some(pixels) => surface::exact_plan(pixels, parent.scale, viewport, buffer_scale)?,
            None => surface::plan(parent.size, parent.scale, viewport, buffer_scale),
        };
        let size = chosen
            .size
            .unwrap_or(Size::new(natural_mode.width, natural_mode.height));
        let mode = DisplayMode::new(
            size.width,
            size.height,
            chosen.refresh_mhz.unwrap_or(natural_mode.refresh_mhz),
        );
        Some((mode, chosen.scale.unwrap_or(natural_scale), plan))
    }

    /// Applies what the parent gives one output's window: a new output, or a change of an existing one. What the
    /// session chose for the output stays as it is.
    fn configure(&mut self, index: usize, parent: ParentGrant) {
        let Some(id) = self.handler.table().output(index) else {
            return;
        };
        // The size the session follows is the one the parent asked for; the table holds the chosen one while there is.
        let parent = ParentGrant {
            size: self.handler.asked_content(index).unwrap_or(parent.size),
            ..parent
        };
        let connector = self.handler.table().connector(index).unwrap_or_default().to_owned();
        let chosen = self.chosen.get(index).copied().unwrap_or_default();
        let Some((mode, scale, plan)) = self.drive(index, parent, chosen) else {
            log::warn!(
                area = "nested",
                connector = %connector,
                host_scale = %scale_text(parent.scale),
                "the host cannot show the size the configuration chose at its scale; the output keeps what it has"
            );
            return;
        };
        if chosen.size.is_some() {
            // The window is the chosen pixels at the parent's scale, which moves with the parent's scale.
            self.handler.choose_content(index, Some(plan.logical()));
        }
        self.note_rate(index, &connector, parent, chosen);
        // The parent never says anything about supersampling or turning, so a configure keeps the factor and the turn
        // the output has.
        let (supersample, orientation) = match self.targets.get(index) {
            Some(Some(target)) => (target.output().supersample, target.output().orientation),
            _ => (Scale::IDENTITY, Orientation::Normal),
        };
        let output = Output::new(id, connector, mode, scale)
            .with_supersample(supersample)
            .with_orientation(orientation);
        let existing = match self.targets.get_mut(index) {
            Some(Some(target)) => Some(target.resize(output.clone(), plan)),
            _ => None,
        };
        match existing {
            Some(Ok(())) => {
                self.push_resize(output);
                return;
            }
            Some(Err(error)) => {
                log::warn!(area = "nested", ?error, "a configure was refused");
                return;
            }
            None => {}
        }
        let Some(format) = self.handler.format() else {
            log::warn!(
                area = "nested",
                "the parent and this session agree on no shared-memory format"
            );
            return;
        };
        let qh = self.queue.handle();
        // The first Vulkan device is made on the host's main device when the machine has it, so the buffers this session
        // presents are ones the host can import.
        if self.share.node.is_none() {
            self.share.node = self.handler.host_dmabuf().device();
        }
        // `auto` tries the GPU renderers on the host's render node, GLES first, and draws in software when the host names
        // none or none starts; a named renderer is the only one tried.
        let candidates: Vec<RendererKind> = if !self.renderer_auto {
            vec![self.renderer]
        } else if self.share.node.is_none() {
            log::info!(
                area = "nested",
                "compositor.renderer auto draws in software: the host names no render node to draw on"
            );
            vec![RendererKind::Software]
        } else {
            RendererKind::NESTED_AUTO.to_vec()
        };
        for kind in candidates {
            let Some((surface, viewport)) = self
                .handler
                .objects(index)
                .map(|objects| (objects.surface.clone(), objects.viewport.clone()))
            else {
                return;
            };
            let gpu = self.gpu_parts();
            match NestedTarget::new(
                &qh,
                &self.handler.shm,
                format,
                surface,
                viewport,
                index,
                output.clone(),
                plan,
                kind,
                &mut self.share,
                gpu,
            ) {
                Ok(mut target) => {
                    if self.renderer_auto {
                        log::info!(
                            area = "nested",
                            renderer = kind.name(),
                            "compositor.renderer auto picked this renderer"
                        );
                        self.renderer = kind;
                        self.renderer_auto = false;
                    }
                    target.set_interval(self.interval_of(chosen));
                    log::info!(
                        area = "nested",
                        connector = %output.connector,
                        mode = %mode_text(output.mode),
                        scale = %scale_text(output.scale),
                        host_scale = %scale_text(parent.scale),
                        "an output connected"
                    );
                    if let Some(slot) = self.targets.get_mut(index) {
                        *slot = Some(target);
                    }
                    self.pending.push(BackendEvent::OutputConnected(output));
                    return;
                }
                Err(NestedError::Render(error)) if self.renderer_auto && kind != RendererKind::Software => {
                    log::info!(
                        area = "nested",
                        renderer = kind.name(),
                        %error,
                        "compositor.renderer auto could not start this renderer; the next is tried"
                    );
                }
                Err(error) => {
                    log::warn!(area = "nested", ?error, "the output could not be created");
                    if let NestedError::Render(error) = error {
                        self.render_refused = Some(error);
                    }
                    return;
                }
            }
        }
    }

    /// Logs, once until it changes, that the parent states no refresh rate for the output `index`'s window is on, so
    /// the output reports [`DEFAULT_REFRESH_MHZ`]. A rate the session chose is not the parent's to state.
    fn note_rate(&mut self, index: usize, connector: &str, parent: ParentGrant, chosen: Chosen) {
        let unrated = parent.refresh_mhz == 0 && chosen.refresh_mhz.is_none();
        let Some(logged) = self.unrated.get_mut(index) else {
            return;
        };
        if unrated && !*logged {
            log::info!(
                area = "nested",
                connector = %connector,
                refresh_hz = DEFAULT_REFRESH_MHZ / 1000,
                "the host states no refresh rate for the output this window is on; the output reports the default"
            );
        }
        *logged = unrated;
    }

    /// The shortest time between two presents for what the session `chosen`: [`None`] when it chose no refresh rate,
    /// and when no timer can wake the loop for a frame held back.
    fn interval_of(&self, chosen: Chosen) -> Option<Duration> {
        chosen
            .refresh_mhz
            .filter(|_| self.pacer.available())
            .map(frame_interval)
    }

    /// Reports a resize, replacing an older one for the same output.
    fn push_resize(&mut self, output: Output) {
        let id = output.id;
        self.pending.retain(|event| {
            !matches!(
                event,
                BackendEvent::OutputResized { output: changed, .. } if *changed == id
            )
        });
        self.pending.push(BackendEvent::OutputResized {
            output: id,
            mode: output.mode,
            scale: output.scale,
            supersample: output.supersample,
        });
    }

    /// Stops driving an output, whether the parent closed it or a handle disconnected it. Whether a live output was
    /// dropped.
    fn close_output(&mut self, index: usize) -> bool {
        let Some(id) = self.handler.table().output(index) else {
            return false;
        };
        self.handler.destroy_output(index);
        if let Some(slot) = self.targets.get_mut(index)
            && slot.take().is_some()
        {
            self.pending.push(BackendEvent::OutputDisconnected(id));
            return true;
        }
        false
    }

    /// Whether any output still has a window on the parent, configured or waiting for its first configure.
    fn has_window(&self) -> bool {
        (0..self.targets.len()).any(|index| self.handler.objects(index).is_some())
    }

    /// Applies what a [`NestedHandle`] queued: windows to close and windows to open. A window that opens is an output
    /// once the parent has configured it, as the first ones are.
    fn apply_requests(&mut self) {
        let requests = std::mem::take(&mut *self.requests.lock().unwrap_or_else(PoisonError::into_inner));
        if !self.handler.table().is_connected() {
            return;
        }
        for output in requests.disconnect {
            // Closing an output twice, or one that is gone, names nothing and reports nothing.
            if let Some(index) = self.index(output) {
                self.close_output(index);
            }
        }
        let qh = self.queue.handle();
        for spec in requests.connect {
            let id = OutputId::new(self.next_output);
            self.next_output = self.next_output.saturating_add(1);
            let title = format!("{} ({})", self.title, spec.connector);
            self.handler
                .create_output(&qh, id, &spec.connector, &title, spec.fullscreen);
            self.targets.push(None);
            self.chosen.push(Chosen::default());
            self.unrated.push(false);
        }
        self.flush();
    }

    /// Reports a dead connection: every output is gone and none can come back.
    fn report_disconnect(&mut self) {
        for target in self.targets.iter_mut() {
            let _ = target.take();
        }
        self.pending.retain(|event| {
            !matches!(
                event,
                BackendEvent::Disconnected
                    | BackendEvent::OutputConnected(_)
                    | BackendEvent::OutputResized { .. }
                    | BackendEvent::OutputDisconnected(_)
            )
        });
        self.pending.push(BackendEvent::Disconnected);
    }

    /// Rebuilds the outputs the contract hands out as a slice.
    fn rebuild_outputs(&mut self) {
        self.outputs = self
            .targets
            .iter()
            .flatten()
            .map(|target| target.output().clone())
            .collect();
    }

    /// What the session would have chosen of `output` to drive it at `mode`, `scale` and `orientation`, and how it would
    /// then be driven, changing nothing.
    ///
    /// Each of the size, the refresh rate and the scale is chosen when it differs from what the output has, and given
    /// back to the parent when it is the parent's own; one that the call leaves as it is keeps whatever was chosen. A
    /// turn is the parent's to draw (the frame is attached with a buffer transform), which a parent surface of version 1
    /// cannot be told.
    fn choose(
        &self,
        output: OutputId,
        mode: DisplayMode,
        scale: Scale,
        supersample: Scale,
        orientation: Orientation,
    ) -> Result<(usize, Chosen, Output, BufferPlan), BackendError> {
        let index = self.index(output).ok_or(BackendError::UnknownOutput(output))?;
        let target = self
            .targets
            .get(index)
            .and_then(Option::as_ref)
            .ok_or(BackendError::UnknownOutput(output))?;
        let parent = self.parent_of(index).ok_or(BackendError::UnknownOutput(output))?;
        if mode.width == 0 || mode.height == 0 || mode.refresh_mhz == 0 || !target.can_turn(orientation) {
            return Err(BackendError::Unsupported(output));
        }
        let now = target.output();
        let chosen = rechoose(
            self.chosen.get(index).copied().unwrap_or_default(),
            (now.mode, now.scale),
            natural(parent),
            (mode, scale),
        );
        let Some((driven, composed, plan)) = self.drive(index, parent, chosen) else {
            log::warn!(
                area = "nested",
                connector = %now.connector,
                mode = %mode_text(mode),
                host_scale = %scale_text(parent.scale),
                "the host has no viewport and cannot show this size one to one at its scale"
            );
            return Err(BackendError::Unsupported(output));
        };
        let changed = Output::new(output, now.connector.clone(), driven, composed)
            .with_supersample(supersample)
            .with_orientation(orientation);
        NestedTarget::check_composition(&changed, plan.physical, supersample).map_err(|error| {
            log::warn!(area = "nested", %error, "a supersample factor cannot be used");
            BackendError::Supersample(output)
        })?;
        let largest = surface::MAX_EXTENT;
        if plan.physical.width > largest || plan.physical.height > largest {
            return Err(BackendError::Unsupported(output));
        }
        Ok((index, chosen, changed, plan))
    }

    /// Tells the host when the parent showed the frames this session presented, in the order they were presented.
    ///
    /// What the parent's presentation feedback answered is kept against the frame it is about ([`feedback::Flights`]),
    /// and a frame is reported once it and every frame before it is answered: the time the parent's frame reached its
    /// screen on `CLOCK_MONOTONIC`, its sequence and its refresh period.
    fn report_presentations<S: Host + 'static>(&mut self, host: &mut S) {
        for (index, serial, answer) in self.handler.take_feedback_answers() {
            if let Some(target) = self.targets.get_mut(index).and_then(Option::as_mut) {
                target.feedback_answered(serial, answer);
            }
        }
        for target in self.targets.iter_mut().flatten() {
            let output = target.output().id;
            while let Some(shown) = target.next_presentation() {
                host.presented(output, shown);
            }
        }
    }

    /// Tells the host what the parent's selections did since the last dispatch.
    ///
    /// A selection the parent offers is narrowed to the types that cross before the host hears of it; a paste the
    /// parent asks for is a pipe the host's client writes into and [`crate::selection::transfer`] empties into the
    /// parent's descriptor, within the limits of that module.
    fn deliver_selections<S: Host + 'static>(&mut self, host: &mut S) {
        use handler::host_selection::SelectionNote as Note;
        for note in self.handler.take_selection_notes() {
            match note {
                Note::HostChanged { target, mime_types } => host.host_selection(target, mime_types),
                Note::HostWants { target, mime_type, fd } => {
                    // A type that does not cross is refused here too: the host is another program, and what it asks for
                    // is its word and not the session's.
                    if !crate::selection::is_bridged(&mime_type) {
                        continue;
                    }
                    let Ok((read, write)) = rustix::pipe::pipe() else {
                        continue;
                    };
                    host.session_selection_wanted(target, mime_type, write);
                    drop(crate::selection::transfer(read, fd));
                }
            }
        }
    }

    /// The index of an output in the target table.
    fn index(&self, output: OutputId) -> Option<usize> {
        self.targets
            .iter()
            .position(|target| target.as_ref().is_some_and(|target| target.output().id == output))
    }
}

/// What a [`NestedHandle`] queued.
#[derive(Debug, Default)]
struct HandleRequests {
    /// Windows to open, one output each.
    connect: Vec<OutputSpec>,
    /// Outputs whose windows to close.
    disconnect: Vec<OutputId>,
}

/// A caller's control over a nested backend a session already owns.
///
/// It is the nested twin of [`HeadlessHandle`](crate::headless::HeadlessHandle): hotplugging an output is a request
/// the next dispatch applies, so the compositor learns of it as a [`BackendEvent`] and never as a call into the
/// backend. A nested output is a window of the parent, so connecting one opens a toplevel and disconnecting one
/// closes it; neither changes a mode, because the parent's window is the mode.
#[derive(Clone, Debug)]
pub struct NestedHandle {
    requests: Arc<Mutex<HandleRequests>>,
    /// What wakes the loop the backend is registered in, once it is.
    wake: Arc<LoopWake>,
}

impl NestedHandle {
    /// Opens a window for a new output on the next dispatch. The output appears when the parent configures it.
    pub fn connect_output(&self, spec: OutputSpec) {
        self.requests().connect.push(spec);
    }

    /// Closes the window of `output` on the next dispatch. The session goes on, even when it was the last one: only
    /// the person closing the last window ends it ([`BackendEvent::SessionEnded`]).
    pub fn disconnect_output(&self, output: OutputId) {
        self.requests().disconnect.push(output);
    }

    /// The request queue, locked for writing; the loop is woken when the guard is dropped.
    fn requests(&self) -> Queued<'_, HandleRequests> {
        Queued::new(self.requests.lock().unwrap_or_else(PoisonError::into_inner), &self.wake)
    }
}

impl<S: Host + 'static> Backend<S> for Nested {
    fn name(&self) -> &'static str {
        "nested"
    }

    fn secure_treatment(&self) -> SecureTreatment {
        self.secure_treatment
    }

    fn capabilities(&mut self) -> crate::Capabilities {
        // The device the first output draws on answers; before an output exists, what the renderer's kind draws does.
        let Self {
            dmabuf,
            targets,
            renderer,
            ..
        } = self;
        dmabuf.capabilities(renderer.draws(), targets.iter_mut().flatten().next())
    }

    fn footprint(&self, output: OutputId) -> gnoblin_render_frame::footprint::Footprint {
        self.target_of(output).map(NestedTarget::footprint).unwrap_or_default()
    }

    fn renderer_identity(&self, output: OutputId) -> Option<&gnoblin_render_frame::identity::RendererIdentity> {
        self.target_of(output).map(NestedTarget::identity)
    }

    fn import_dmabuf(
        &mut self,
        buffer: &smithay::backend::allocator::dmabuf::Dmabuf,
    ) -> Result<(), crate::DmabufImportError> {
        let Self { dmabuf, targets, .. } = self;
        dmabuf.import(targets.iter_mut().flatten().next(), buffer)
    }

    fn buffers_retired(&mut self) -> crate::Retirement {
        let Self { dmabuf, targets, .. } = self;
        dmabuf.buffers_retired(targets.iter_mut().flatten().next())
    }

    fn copy_to_dmabuf(
        &mut self,
        source: crate::DmabufSource<'_>,
        buffer: &smithay::backend::allocator::dmabuf::Dmabuf,
        copy: crate::DmabufCopy,
    ) -> Result<(), crate::DmabufCopyError> {
        let index = match &source {
            crate::DmabufSource::Frame { output, .. } => self.index(*output),
            crate::DmabufSource::Picture(_) => None,
        };
        let Self {
            dmabuf,
            targets,
            secure_treatment,
            ..
        } = self;
        let target = match index {
            Some(index) => targets.get_mut(index).and_then(Option::as_mut),
            None if matches!(source, crate::DmabufSource::Picture(_)) => targets.iter_mut().flatten().next(),
            None => None,
        };
        dmabuf.copy(*secure_treatment, target, source, buffer, copy)
    }

    fn read_dmabuf(
        &mut self,
        buffer: &smithay::backend::allocator::dmabuf::Dmabuf,
    ) -> Result<Image, crate::DmabufCopyError> {
        let Self { dmabuf, targets, .. } = self;
        dmabuf.read(targets.iter_mut().flatten().next(), buffer)
    }

    fn read_view(
        &mut self,
        scene: &gnoblin_render_frame::view_scene::ViewScene,
        capture: bool,
        live: &[u64],
    ) -> Result<Image, RenderError> {
        crate::gpu::GpuTarget::read_view(
            self.targets
                .iter_mut()
                .flatten()
                .next()
                .ok_or(RenderError::Unsupported)?,
            scene,
            capture,
            live,
        )
    }

    fn release_views(&mut self) {
        for target in self.targets.iter_mut().flatten() {
            crate::gpu::GpuTarget::release_views(target);
        }
    }

    fn outputs(&self) -> &[Output] {
        &self.outputs
    }

    fn output(&self, id: OutputId) -> Option<&Output> {
        self.outputs.iter().find(|output| output.id == id)
    }

    fn target(&mut self, id: OutputId) -> Option<&mut dyn Target> {
        let index = self.index(id)?;
        self.targets
            .get_mut(index)?
            .as_mut()
            .map(|target| target as &mut dyn Target)
    }

    fn input(&mut self) -> &mut dyn InputSource {
        self.handler.table_mut().seat()
    }

    fn register(&mut self, loop_handle: &LoopHandle<'static, S>) -> io::Result<()> {
        // A handle's request wakes the loop through a ping of its own; the parent's connection and the pacing timer
        // have descriptors.
        self.wake.attach(loop_handle)?;
        // The source owns a duplicate of the socket's descriptor and nothing else: the
        // connection stays in the backend, so the loop only says "something arrived" and
        // the next dispatch reads it. That is what keeps this backend free of interior
        // mutability and of an `unsafe` `get_mut` into the loop's data.
        let fd = self.connection.backend().poll_fd().try_clone_to_owned()?;
        let readable = Arc::clone(&self.readable);
        loop_handle
            .insert_source(Generic::new(fd, Interest::READ, Mode::Level), move |_, _, _| {
                readable.store(true, Ordering::Release);
                Ok(PostAction::Continue)
            })
            .map_err(io::Error::other)?;
        // The pacing timer wakes the loop for a frame a chosen refresh rate held back; reading it re-arms nothing.
        if let Some(timer) = &self.pacer.timer {
            let timer = timer.try_clone()?;
            loop_handle
                .insert_source(Generic::new(timer, Interest::READ, Mode::Level), |_, timer, _| {
                    let mut expirations = [0_u8; 8];
                    match rustix::io::read(&**timer, &mut expirations) {
                        Ok(_) | Err(rustix::io::Errno::AGAIN) => Ok(PostAction::Continue),
                        // A timer that cannot be read would wake the loop for ever; without it a held-back frame waits
                        // for the loop's next wake instead.
                        Err(error) => {
                            log::warn!(area = "nested", %error, "the frame pacing timer failed and is no longer watched");
                            Ok(PostAction::Remove)
                        }
                    }
                })
                .map_err(io::Error::other)?;
        }
        Ok(())
    }

    fn render(&mut self, host: &mut S, output: OutputId) -> Result<Present, BackendError> {
        self.pump();
        self.settle();
        let index = self.index(output).ok_or(BackendError::UnknownOutput(output))?;
        let Self {
            targets,
            frame,
            share,
            pacer,
            handler,
            ..
        } = self;
        let Some(target) = targets.get_mut(index).and_then(Option::as_mut) else {
            return Err(BackendError::UnknownOutput(output));
        };
        if target.recovery.is_lost() {
            // The device went away under this output: the parent keeps the last frame it was sent until a renderer
            // is made on a device again. The turn of the rebuild draws nothing, since the new target holds no
            // pixels: the target asks the host for the whole output (`take_redraw`) and the next turn draws it.
            let now = std::time::Instant::now();
            if target.recovery.due(now) {
                match target.rebuild(share) {
                    Ok(()) => {
                        log::info!(area = "render", output = %output, "the renderer was rebuilt after its device was lost");
                        target.recovery.rebuilt();
                    }
                    Err(error) => {
                        let wait = target.recovery.rebuild_failed(now);
                        log::warn!(area = "render", output = %output, %error, retry_ms = wait.as_millis(), "the renderer could not be rebuilt after its device was lost; the output keeps its last frame");
                    }
                }
            }
            return Ok(Present::Nothing);
        }
        if target.awaiting_frame() {
            // The parent has not finished the last frame, so it has not asked for this one: nothing is described and
            // nothing is presented, and the host keeps this output's damage until it is asked about it. Describing
            // the frame now would also answer the session's own clients' frame callbacks at the session's pace and
            // not the parent's.
            return Ok(Present::Nothing);
        }
        if let Some(due) = target.due(Instant::now()) {
            // The configuration chose a refresh rate below the parent's, and the last frame went out less than one
            // period ago: the host keeps the damage, and the timer wakes the loop when the frame may go.
            pacer.arm(due);
            return Ok(Present::Nothing);
        }
        let described = host.frame(output, frame);
        // A frame drawn earlier that no slot could take is sent now, with the damage the target kept for it.
        if !described && !target.unpresented() {
            return Ok(Present::Nothing);
        }
        if described {
            let drawn = target.draw(frame);
            // Whatever the draw did, the host reads what the renderer recorded about the frame's shader passes.
            host.drawn(output, frame);
            drawn.map_err(BackendError::Render)?;
        }
        let damage = if described { frame.damage() } else { &[] };
        // A frame the host queued is shown by the parent, and the host is told when and how it says so.
        let feedback = if described { handler.presentation() } else { None };
        let present = target.present_frame(damage, feedback);
        self.flush();
        Ok(present)
    }

    fn frame_due(&mut self, output: OutputId) -> bool {
        // The parent's frame-done may be waiting on the socket: it is read first, as `render` reads it.
        self.pump();
        self.settle();
        self.index(output)
            .and_then(|index| self.targets.get(index))
            .and_then(Option::as_ref)
            .is_some_and(|target| !target.awaiting_frame())
    }

    fn reports_presentation(&self) -> bool {
        self.handler.presentation_offered()
    }

    fn presentation_depth(&self) -> usize {
        feedback::PRESENTATION_DEPTH
    }

    fn capture(&mut self, output: OutputId, with_cursor: bool) -> Option<Image> {
        let index = self.index(output)?;
        let treatment = self.secure_treatment;
        self.targets
            .get_mut(index)?
            .as_mut()?
            .capture(with_cursor, treatment)
            .ok()
    }

    fn pointer_constraint(&mut self, constraint: crate::PointerConstraint) {
        let qh = self.queue.handle();
        self.handler.pointer_constraint(&qh, constraint);
        self.flush();
    }

    fn session_selection(&mut self, target: crate::SelectionTarget, mime_types: Option<Vec<String>>) {
        let qh = self.queue.handle();
        self.handler.offer_selection(&qh, target, mime_types);
        self.flush();
    }

    fn read_host_selection(
        &mut self,
        target: crate::SelectionTarget,
        mime_type: &str,
        fd: std::os::fd::OwnedFd,
    ) -> Result<(), crate::SelectionRefusal> {
        let outcome = self.handler.read_selection(target, mime_type, fd);
        self.flush();
        outcome
    }

    fn set_input_settings(&mut self, _input: &gnoblin_config::Input) -> Result<(), crate::InputSettingsRefusal> {
        // The devices of a nested session are the host's seat, which the host configures: a touchpad's tap and
        // speed are set by the compositor this window runs in, and a second set of values here would act on
        // nothing. The refusal is typed so the host session can say so.
        Err(crate::InputSettingsRefusal::HostOwnsDevices)
    }

    fn set_device_overrides(
        &mut self,
        _overrides: &[crate::input_settings::DeviceOverride],
    ) -> Result<(), crate::InputSettingsRefusal> {
        // The host's seat, as for the `input` section.
        Err(crate::InputSettingsRefusal::HostOwnsDevices)
    }

    fn output_controls(&self) -> crate::OutputControls {
        // The configuration's mode and scale win over what the parent gives the window, and the supersample factor and
        // the turn are the session's alone, so all four are configured here.
        crate::OutputControls {
            configure: true,
            ..crate::OutputControls::default()
        }
    }

    fn configure_output(
        &mut self,
        output: OutputId,
        mode: DisplayMode,
        scale: Scale,
        supersample: Scale,
        orientation: Orientation,
    ) -> Result<(), BackendError> {
        let (index, chosen, changed, plan) = self.choose(output, mode, scale, supersample, orientation)?;
        let interval = self.interval_of(chosen);
        let target = self
            .targets
            .get_mut(index)
            .and_then(Option::as_mut)
            .ok_or(BackendError::UnknownOutput(output))?;
        let now = target.output();
        let applied =
            if changed.mode == now.mode && changed.scale == now.scale && changed.orientation == now.orientation {
                // Only the factor changes: the buffers stay, and the renderer composes at the new factor.
                target.set_supersample(supersample)
            } else {
                // A new size, scale or turn: new buffers (a quarter turn exchanges their axes), composed at the factor.
                target.resize(changed, plan)
            };
        if let Err(error) = applied {
            log::warn!(area = "nested", %error, "an output change was refused");
            return Err(match error {
                NestedError::Render(error) => BackendError::Render(error),
                NestedError::Supersample(_) => BackendError::Supersample(output),
                _ => BackendError::Unsupported(output),
            });
        }
        target.set_interval(interval);
        let now = target.output().clone();
        let was = self.chosen.get(index).copied().unwrap_or_default();
        if let Some(slot) = self.chosen.get_mut(index) {
            *slot = chosen;
        }
        // The window takes the chosen pixels at the parent's scale, or the parent's own size again.
        if chosen.size != was.size {
            let content = chosen.size.map(|_| plan.logical());
            self.handler.choose_content(index, content);
            self.flush();
        }
        log::info!(
            area = "nested",
            connector = %now.connector,
            mode = %mode_text(now.mode),
            scale = %scale_text(now.scale),
            chosen_size = chosen.size.is_some(),
            chosen_refresh = chosen.refresh_mhz.is_some(),
            chosen_scale = chosen.scale.is_some(),
            "an output was configured over its host window"
        );
        self.push_resize(now);
        self.rebuild_outputs();
        Ok(())
    }

    fn test_output(
        &mut self,
        output: OutputId,
        mode: DisplayMode,
        scale: Scale,
        supersample: Scale,
        orientation: Orientation,
    ) -> Result<(), BackendError> {
        self.choose(output, mode, scale, supersample, orientation).map(|_| ())
    }

    fn output_modes(&self, output: OutputId) -> Vec<DisplayMode> {
        // The parent's window first, as a monitor lists its preferred mode first, so `preferred` gives the output back
        // to its host; then the mode the configuration chose, when it is another.
        let Some(now) = self.outputs.iter().find(|known| known.id == output) else {
            return Vec::new();
        };
        let mut modes: Vec<DisplayMode> = self
            .index(output)
            .and_then(|index| self.parent_of(index))
            .map(|parent| natural(parent).0)
            .into_iter()
            .collect();
        if !modes.contains(&now.mode) {
            modes.push(now.mode);
        }
        modes
    }

    fn natural_scale(&self, output: OutputId) -> Option<Scale> {
        let parent = self.index(output).and_then(|index| self.parent_of(index))?;
        Some(parent.scale)
    }

    fn max_virtual_edge(&mut self, output: OutputId) -> u32 {
        // The texture limit of the renderer that composes the output, within what this backend allocates.
        let limit = self
            .index(output)
            .and_then(|index| self.targets.get_mut(index))
            .and_then(Option::as_mut)
            .map_or(gnoblin_output::supersample::MAX_VIRTUAL_EDGE, |target| {
                crate::gpu::GpuTarget::max_virtual_edge(target)
            });
        surface::MAX_EXTENT.min(limit)
    }

    fn dispatch(&mut self, host: &mut S) -> Vec<BackendEvent> {
        self.apply_requests();
        self.pump();
        self.settle();
        self.report_presentations(host);
        let pointer = self.handler.table_mut().seat().pointer_output();
        while let Some(event) = self.handler.table_mut().seat().next_event() {
            // The parent states positions on the window, which shows a turned output's frame turned and a scaled
            // output's frame at another logical size: they are carried into the frame the session composes.
            let targets = &self.targets;
            let window = |id: OutputId| {
                targets
                    .iter()
                    .flatten()
                    .find(|target| target.output().id == id)
                    .map(NestedTarget::window)
            };
            host.input(input::window_to_frame(event, &self.outputs, window, pointer));
        }
        self.deliver_selections(host);
        std::mem::take(&mut self.pending)
    }

    fn next_wake(&self) -> Option<std::time::Duration> {
        // A lost renderer is rebuilt when its paced wait is over, and nothing else wakes the loop for that.
        let now = Instant::now();
        self.targets
            .iter()
            .flatten()
            .filter_map(|target| target.recovery.retry_in(now))
            .min()
    }
}

/// A parent's preferred scale as the exact fraction the compositor composes at.
///
/// `wp_fractional_scale_v1` states the scale as the numerator of a fraction with a
/// denominator of 120, so 180 is 1.5. A scale of zero is not a scale — it would put no
/// pixels on a logical pixel — so it is the identity scale rather than a division by
/// zero later.
pub(crate) fn scale_from_parent(scale: u32) -> Scale {
    if scale == 0 {
        Scale::IDENTITY
    } else {
        Scale::new(scale, SCALE_DENOMINATOR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scale_of_no_pixels_per_pixel_is_the_identity() {
        assert_eq!(scale_from_parent(0), Scale::IDENTITY);
    }

    #[test]
    fn a_fractional_scale_is_kept_as_its_fraction() {
        assert_eq!(scale_from_parent(180), Scale::new(3, 2));
        assert_eq!(scale_from_parent(120), Scale::IDENTITY);
        assert_eq!(scale_from_parent(240), Scale::integral(2));
        assert_eq!(scale_from_parent(150), Scale::new(5, 4));
    }

    #[test]
    fn an_unconfigured_surface_is_not_an_output() {
        // The contract's answer for "the parent has not configured me" is no outputs at
        // all, never an output of no pixels: a session with no output refuses to place
        // a window rather than placing one on a monitor that is not there.
        let table = records::Table::new();
        assert_eq!(table.applied(0), None);
        assert_eq!(table.output(0), None);
    }

    /// A parent window of 1600x900 logical pixels.
    fn window(scale: Scale, refresh_mhz: u32) -> ParentGrant {
        ParentGrant {
            size: Size::new(1600, 900),
            scale,
            refresh_mhz,
        }
    }

    #[test]
    fn a_window_follows_the_rate_and_scale_of_its_parent_output() {
        assert_eq!(
            natural(window(Scale::IDENTITY, 144_000)),
            (DisplayMode::new(1600, 900, 144_000), Scale::IDENTITY),
            "a parent output at 144 Hz and scale one"
        );
        assert_eq!(
            natural(window(Scale::new(3, 2), 143_856)),
            (DisplayMode::new(2400, 1350, 143_856), Scale::new(3, 2)),
            "at scale 1.5 the mode is the window's pixels, and an odd rate is kept to the millihertz"
        );
        assert_eq!(
            natural(window(Scale::IDENTITY, 0)).0.refresh_mhz,
            DEFAULT_REFRESH_MHZ,
            "only a parent that states no rate gives the default"
        );
    }

    #[test]
    fn a_chosen_value_wins_over_the_parent_and_the_parent_own_value_follows_it() {
        let parent = natural(window(Scale::IDENTITY, 144_000));
        let none = Chosen::default();
        let scale_two = rechoose(none, parent, parent, (parent.0, Scale::integral(2)));
        assert_eq!(
            scale_two,
            Chosen {
                scale: Some(Scale::integral(2)),
                ..none
            },
            "a scale the parent does not have is the session's"
        );
        let sixty = DisplayMode::new(1920, 1080, 60_000);
        let all = rechoose(
            scale_two,
            (parent.0, Scale::integral(2)),
            parent,
            (sixty, Scale::integral(2)),
        );
        assert_eq!(
            all,
            Chosen {
                size: Some(Size::new(1920, 1080)),
                refresh_mhz: Some(60_000),
                scale: Some(Scale::integral(2)),
            },
            "a mode sets its size and its rate, and the scale left as it is stays chosen"
        );
        // The parent moves the window to a 1.5 output at 165 Hz: what the session chose is not the parent's to change,
        // and a call that only asks for a supersample factor states the output as it is and changes no choice.
        let moved = natural(window(Scale::new(3, 2), 165_000));
        assert_eq!(
            rechoose(all, (sixty, Scale::integral(2)), moved, (sixty, Scale::integral(2))),
            all
        );
        // Back to the parent's own rate and scale: the output follows the parent again for those, and keeps its size.
        let back = rechoose(
            all,
            (sixty, Scale::integral(2)),
            moved,
            (DisplayMode::new(1920, 1080, 165_000), Scale::new(3, 2)),
        );
        assert_eq!(
            back,
            Chosen {
                size: Some(Size::new(1920, 1080)),
                ..none
            }
        );
        let followed = rechoose(
            back,
            (DisplayMode::new(1920, 1080, 165_000), Scale::new(3, 2)),
            moved,
            moved,
        );
        assert_eq!(
            followed, none,
            "the parent's own size gives the size back to the parent too"
        );
    }

    #[test]
    fn a_scale_reads_as_a_decimal_in_the_log() {
        assert_eq!(scale_text(scale_from_parent(120)), "1");
        assert_eq!(scale_text(scale_from_parent(180)), "1.5");
        assert_eq!(scale_text(scale_from_parent(150)), "1.25");
        assert_eq!(mode_text(DisplayMode::new(1600, 900, 143_856)), "1600x900@143.856");
    }

    #[test]
    fn a_chosen_rate_is_one_frame_period_apart() {
        assert_eq!(frame_interval(60_000), Duration::from_nanos(16_666_666));
        assert_eq!(frame_interval(144_000), Duration::from_nanos(6_944_444));
    }
}
