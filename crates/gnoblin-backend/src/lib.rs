//! Backends (nested, headless) and the extension traits the engine crates share. The DRM/KMS
//! backend is `gnoblin-backend-drm`.
//!
//! This crate is the mechanism layer of the backends and outputs, and the one place the engine's crates are allowed
//! to meet. It owns two things:
//!
//! - **The backend contract.** [`Backend`] drives outputs, hands the compositor a
//!   [`Target`] to draw into, delivers [`InputEvent`]s from an [`InputSource`] and
//!   registers whatever event-loop sources it needs. The compositor implements
//!   [`Host`] and knows nothing else about where the pixels and the events come
//!   from.
//! - **The backends themselves.** [`headless`] is the first one: no DRM, no GPU, no
//!   session, a virtual output with a settable size. It is what CI and the
//!   integration tests run, and it is the contract's reference implementation.
//!   [`nested`] is the second: a Wayland *client* of a compositor that hosts the
//!   session, with one `xdg_toplevel` per output, sized and scaled by the parent's
//!   configure, drawn into shared memory and paced by the parent's frame
//!   callbacks. It is how a signed-in session runs under a display manager.
//! - **The render path they share.** [`render`] holds the frame description, the
//!   Pixman renderer, the RGBA8 readback and the session scene that produces a
//!   frame from the scene graph. It lives here for the same reason: this crate is
//!   the one place the engine's crates may meet, so `gnoblin-wayland` and
//!   `gnoblin-render` never name each other.
//! - **The Xwayland seam.** [`x11`] is the vocabulary `gnoblin-xwayland` (the start and
//!   restart policy, the X11 window table) and `gnoblin-wayland` (the process, the X11
//!   connection, the surfaces) share, for that same reason.
//!
//! # Why the traits look like this
//!
//! The nested and DRM (`gnoblin-backend-drm`) backends have to arrive without a trait change,
//! so the
//! contract is stated in the terms all three share rather than in the terms the
//! headless one happens to need:
//!
//! - a backend is one value that owns its device, its targets and its input;
//! - the compositor is a separate [`Host`] value, passed in per call, so neither
//!   side owns the other and a backend can be replaced without rebuilding the
//!   server;
//! - the event-loop hook is `register`, and the source it adds calls back into the
//!   backend's own methods, because a DRM backend's source is where libseat and
//!   udev events turn into [`BackendEvent`]s;
//! - drawing is `frame(host, output)`: the host *describes* what the output shows,
//!   the backend's target draws it and presents it. The description is a
//!   [`gnoblin_render_frame::frame::OutputFrame`], so the host never learns which renderer is installed and a
//!   GLES target can replace a Pixman one without touching the compositor.
//! - the host is told when an iteration starts (`begin_frame`) because damage is
//!   accumulated once and consumed per output: taking it per output would clear the
//!   other outputs' damage and leave them stale.
//!
//! # Where this crate uses unsafe
//!
//! It does not, and the workspace's `unsafe_code = "forbid"` applies to it unchanged. The
//! unsafe calls live in the crates that own them: the GLES renderer's EGL and GL calls in
//! `gnoblin-render-gles` and the Vulkan driver calls in `gnoblin-render-vulkan`, each
//! opening with `#[allow(unsafe_code)]` and a `SAFETY:` comment per block. The `wl_shm`
//! pool mapping the frame writes through lives in `gnoblin-render-frame` (`shm.rs`).
//! `gnoblin-backend-drm` has none, and a session that draws with the software path
//! reaches none of the others.
//!
//! # Lifecycle of a frame
//!
//! One iteration of the compositor's loop, as this contract sees it:
//!
//! 1. **Wake.** A source the backend registered with [`Backend::register`] fires: a
//!    libseat or udev event for DRM, the parent's events for nested. The backend turns
//!    the wake-up into queued [`InputEvent`]s and pending [`BackendEvent`]s. It does not
//!    draw.
//! 2. **Input and changes.** [`Backend::dispatch`] hands every queued event to
//!    [`Host::input`] before it returns the pending [`BackendEvent`]s. Input goes first
//!    so the host reacts to a mode change with the pointer where the user left it.
//! 3. **Begin.** The caller calls [`Host::begin_frame`] once, before any output is
//!    rendered. Damage is snapshotted here and not per output (see the trait docs).
//! 4. **Describe, per output.** [`Backend::render`] checks the output is known, then calls
//!    [`Host::frame`] with a cleared [`gnoblin_render_frame::frame::OutputFrame`]. A `false` answer ends the
//!    call with nothing drawn and nothing presented.
//! 5. **Draw and present.** Otherwise the output's [`Target`] draws the frame and presents
//!    the damage it reports, and [`Backend::render`] returns that as a [`Present`]. A
//!    backend may also hold a present and return [`Present::Nothing`] (the headless
//!    backend does while its presenting is paused), which leaves the output as it was.
//!
//!    The host keeps an output's damage until a frame is asked of that output
//!    ([`render::compose::Composer::frame_asked`]), so a backend that does not ask while its
//!    parent has not answered the last frame, or while a held present is on, loses nothing: what
//!    changed is drawn on the next iteration that does ask. A backend that asks and then cannot
//!    present must keep what it was told: the hardware backend keeps the frame and the damage of
//!    the ones it never drew, and the nested backend keeps a frame no buffer slot could take.
//! 6. **Capture, if asked.** [`Backend::capture`] reads back the last frame a target drew.
//!    It does not describe a new one.
//!
//! Who owns what:
//!
//! | Thing | Owned by | Lives until |
//! |---|---|---|
//! | Device (DRM fd, libinput context, parent connection) | the backend | the backend is dropped |
//! | Output table and [`OutputId`]s | the backend | the output is unplugged |
//! | [`Target`] and its renderer | the backend | the output is unplugged |
//! | Scene and damage accumulation | the host | the host is dropped |
//! | Input queue | the backend fills it, the host drains it | drained in `dispatch` |
//!
//! The host is passed as `&mut S` on every call, so the backend never stores a reference
//! to it and the two values stay separate owners.
//!
//! # Failure modes first
//!
//! Each entry names the test that covers it, in `src/headless.rs` unless it says
//! otherwise.
//!
//! 1. **A frame is rendered for an output that is gone.** An unplugged output is
//!    not in the backend's table, so [`Backend::render`] returns
//!    [`BackendError::UnknownOutput`] and the host is never called with a stale
//!    id: `rendering_an_unknown_output_is_refused`.
//! 2. **A resize storm leaves the compositor on an old size.** The backend keeps
//!    one pending [`BackendEvent::OutputResized`] per output, so a hundred resizes
//!    between two dispatches deliver the latest size once instead of a queue of
//!    stale ones: `a_resize_storm_delivers_one_event_with_the_latest_size`.
//! 3. **A degenerate mode makes an empty output.** A zero-width or zero-height mode
//!    is refused by [`BackendError::DegenerateMode`] instead of producing an output
//!    that can never show a window: `a_degenerate_mode_is_refused`.
//! 4. **Damage outside the target is drawn.** The headless target clips damage to
//!    its own extent, so a host that reports a window hanging off the output does
//!    not cause an out-of-bounds write in the software path:
//!    `damage_outside_the_target_is_clipped`.
//! 5. **Queued input is lost when every output goes away.** An input queue belongs
//!    to the backend, not to an output: with no output connected the queue still
//!    drains into the host and the frame path refuses the unknown id instead of
//!    panicking: `queued_input_reaches_the_host_with_no_output_connected`.
//! 6. **A backend without outputs holds a render target anyway.** With no outputs,
//!    [`Backend::outputs`] is empty, every id is unknown, and the host is never
//!    asked to draw: `a_backend_with_no_outputs_renders_nothing`.
//! 7. **A present is reported as rendered when nothing was drawn.** A headless
//!    target presents no pixels to a display, so it reports [`Present::Nothing`] and
//!    counts the frames it was asked to present; a host that presents the frame
//!    itself is not presented twice: `a_headless_present_reports_that_it_drew_nothing`
//!    and `a_host_that_presents_itself_is_not_presented_twice`.
//! 8. **A change is reported more than once.** A start-up output is announced on
//!    one dispatch and never again, because the pending list is drained:
//!    `a_started_backend_reports_its_output_once`.
//! 9. **A frame is drawn although the host reports no change.** An idle iteration
//!    draws nothing and presents nothing: `a_backend_that_changed_nothing_draws_nothing`.
//! 10. **A readback is taken from a target that has none.**
//!     [`Backend::screenshot`] answers [`None`] for an output this backend does not
//!     drive: `a_screenshot_of_an_unknown_output_is_none`.
//! 11. **A hotplug reuses the identity of an output that was unplugged.** Identities
//!     come from a counter that never repeats, so a lock's presentation barrier cannot
//!     mistake the new output for the old one:
//!     `a_hotplug_after_an_unplug_does_not_reuse_an_identity`. A caller behind the
//!     session reaches the backend through a [`headless::HeadlessHandle`], and the
//!     request is reported once, as its own dispatch:
//!     `a_hotplug_from_a_handle_is_reported_once`.
//! 12. **A frame is reported as presented when it was not.** A held present leaves the
//!     output as it was and never calls the host, so a lock waiting for a presented
//!     cover keeps waiting: `a_held_present_keeps_the_output_as_it_was`. A frame the
//!     host described but the target could not draw is not presented either, so a lock
//!     is not proven by it: `a_failed_cover_draw_does_not_prove_the_cover`.
//! 13. **A nested session keeps drawing into a parent that has gone.** Every failure
//!     of the parent connection, and every way a nested output can vanish, is in
//!     [`nested`]'s own list, because that backend's failure modes are about the wire
//!     rather than about the contract.

pub mod devkit_link;
pub mod dmabuf;
pub mod explicit_sync;
mod gpu;
pub mod headless;
pub mod input_settings;
mod loop_wake;
pub mod nested;
pub mod render;
pub mod selection;
pub mod tablet;
pub mod x11;

use std::fmt;
use std::io;

use gnoblin_types::{DeviceId, Orientation, OutputId, Point, Rect, Scale, Size};
use smithay::reexports::calloop::LoopHandle;

use gnoblin_output::{DisplayMode, OutputDescriptor};
use gnoblin_render_frame::capabilities::Draws;
use gnoblin_render_frame::colour::HdrLevels;

pub use input_settings::InputSettingsRefusal;
pub use selection::{SelectionRefusal, SelectionTarget};
pub use tablet::{PadLayout, Stylus, TabletAxes, TabletEvent, TabletTool, ToolAxes, ToolKind};

pub use dmabuf::{DmabufCopy, DmabufCopyError, DmabufImportError, DmabufProvider, DmabufSource, DmabufSupport};
pub use explicit_sync::{ExplicitSync, ExplicitSyncRefusal};
pub use gnoblin_render_frame::retire::Retirement;

gnoblin_log::logger!(log = "backend");

/// One output a backend drives.
///
/// A backend knows the connector it drives, the mode the display is in and the
/// scale the session composes at. It does not know where the output sits in the
/// desktop: position comes from the declarative layout in `gnoblin-output`, which
/// the composition root computes once and hands to both this crate's contract and
/// the window manager. That split is why a mode change is a backend event and a
/// move is not.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Output {
    /// The graph token the rest of the compositor keys its tables by.
    pub id: OutputId,
    /// The connector name a person and a saved configuration see, such as `"DP-1"`.
    pub connector: String,
    /// The mode being driven.
    pub mode: DisplayMode,
    /// The scale the output composes at.
    pub scale: Scale,
    /// The supersample factor: the output is composed on a virtual surface of `mode * supersample` pixels at the
    /// compositing scale `scale * supersample` and shown at `mode`. One is no supersampling. The logical size does
    /// not depend on it.
    pub supersample: Scale,
    /// How the monitor is turned: the frame is composed upright in the turned space ([`Output::virtual_size`] swaps
    /// the mode's axes for a quarter turn) and the backend turns it into the mode's buffer when it shows it.
    pub orientation: Orientation,
    /// The monitor's EDID identity (`MAN:product:serial`), or `None` for an output that reports none. A saved profile
    /// is keyed by the connector and this, so a different panel on the same port does not inherit it.
    pub identity: Option<String>,
    /// How the monitor is driven in HDR10, or `None` for SDR: the backend sets it when the output's configuration asks
    /// for HDR and the monitor and connector can show it. Clients are told the output expects HDR10 while it is set.
    pub hdr: Option<HdrLevels>,
}

impl Output {
    /// An output from its token, connector name, mode and scale.
    #[must_use]
    pub fn new(id: OutputId, connector: impl Into<String>, mode: DisplayMode, scale: Scale) -> Self {
        Self {
            id,
            connector: connector.into(),
            mode,
            scale,
            supersample: Scale::IDENTITY,
            orientation: Orientation::Normal,
            identity: None,
            hdr: None,
        }
    }

    /// The same output with the EDID identity its monitor reported.
    #[must_use]
    pub fn with_identity(mut self, identity: Option<String>) -> Self {
        self.identity = identity;
        self
    }

    /// The same output driven in HDR10 at `hdr`, or SDR with `None`.
    #[must_use]
    pub fn with_hdr(mut self, hdr: Option<HdrLevels>) -> Self {
        self.hdr = hdr;
        self
    }

    /// The same output composed at `supersample` times its mode.
    #[must_use]
    pub fn with_supersample(mut self, supersample: Scale) -> Self {
        self.supersample = supersample;
        self
    }

    /// The same output turned by `orientation`.
    #[must_use]
    pub fn with_orientation(mut self, orientation: Orientation) -> Self {
        self.orientation = orientation;
        self
    }

    /// The scale the output is composed at: the user's scale times the supersample factor. Clients are told this
    /// scale, and it is what maps a logical rectangle to a pixel of the virtual surface.
    #[must_use]
    pub fn effective_scale(&self) -> Scale {
        self.scale.product(self.supersample)
    }

    /// The size of the surface the output is composed on: the mode turned by the orientation (a quarter turn swaps
    /// its axes) times the supersample factor, which is the turned mode itself when there is no supersampling.
    #[must_use]
    pub fn virtual_size(&self) -> Size {
        Self::composed_extent(self.mode, self.orientation, self.supersample)
    }

    /// The surface an output in `mode`, turned by `orientation` and supersampled by `supersample`, is composed on.
    #[must_use]
    pub fn composed_extent(mode: DisplayMode, orientation: Orientation, supersample: Scale) -> Size {
        let turned = mode.presented_size(orientation);
        Self::virtual_extent(
            DisplayMode::new(turned.width, turned.height, mode.refresh_mhz),
            supersample,
        )
    }

    /// `mode` times `supersample`, in pixels. A factor that does not give a whole size is refused before an output
    /// is driven at it ([`gnoblin_output::supersample::virtual_size`]); rounding here only keeps a stale value from
    /// panicking.
    #[must_use]
    pub fn virtual_extent(mode: DisplayMode, supersample: Scale) -> Size {
        let denominator = u64::from(supersample.denominator());
        let axis = |extent: u32| {
            let scaled = u64::from(extent) * u64::from(supersample.numerator());
            u32::try_from((scaled + denominator / 2) / denominator)
                .unwrap_or(u32::MAX)
                .max(1)
        };
        Size::new(axis(mode.width), axis(mode.height))
    }

    /// The logical extent the mode, orientation and scale produce.
    #[must_use]
    pub fn logical_size(&self) -> Size {
        self.mode.logical_size(self.orientation, self.scale)
    }

    /// The output as the layout engine sees it.
    ///
    /// The descriptor carries the mode list this backend can drive, which for a
    /// virtual output is the single mode it is in. The layout engine owns the
    /// position, the scale validation and the mirroring rules.
    #[must_use]
    pub fn descriptor(&self) -> OutputDescriptor {
        let mut descriptor = OutputDescriptor::new(self.id, self.connector.clone(), vec![self.mode]);
        descriptor.scales = vec![self.scale];
        descriptor
    }
}

/// What a target did with the frame it was given.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Present {
    /// The target presented the pixels the host drew.
    Rendered,
    /// The target has no pixels to present, so the frame is complete without a
    /// swap.
    ///
    /// The headless backend reports this: it exists so protocol behaviour can be
    /// tested without a GPU, and pretending a swap happened would make a test
    /// believe a software renderer is installed.
    Nothing,
}

/// When a frame reached the screen, as the display reported it: what a backend whose [`Backend::reports_presentation`]
/// is true tells the host through [`Host::presented`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Presentation {
    /// The time the frame was shown, on `CLOCK_MONOTONIC`, the clock `wp_presentation` names.
    pub time: std::time::Duration,
    /// The display's refresh counter for that frame (the kernel's vblank sequence of the CRTC).
    pub sequence: u64,
    /// Whether `time` is the display's own (the kernel's page-flip timestamp) rather than a reading the compositor
    /// took when it heard of the flip.
    pub hardware_clock: bool,
    /// The refresh period of the display that showed the frame, when the backend knows it of that frame itself (the
    /// parent compositor's presentation feedback). [`None`] is the period of the output's mode.
    pub refresh: Option<std::time::Duration>,
    /// Whether the frame was shown at a vertical blank, so `time` is one a client may pace against.
    pub vsync: bool,
}

/// A surface a backend can present to, and the renderer that draws into it.
///
/// The trait is about presenting and drawing, not about *what* is drawn: the host
/// describes a [`gnoblin_render_frame::frame::OutputFrame`] and the target draws it with whatever renderer the
/// backend installed. That is what lets one compositor serve a GLES surface, a
/// Pixman buffer and the headless target that presents nothing.
pub trait Target {
    /// The target's size in logical pixels.
    fn size(&self) -> Size;

    /// The scale the target composes at.
    fn scale(&self) -> Scale;

    /// Draw the described frame, repainting only what it damaged.
    ///
    /// # Errors
    ///
    /// [`gnoblin_render_frame::error::RenderError`] when the renderer refuses an operation. A layer whose
    /// client buffer cannot be read is not an error: a client may destroy its buffer
    /// at any time, and the rest of the frame still has to appear.
    fn draw(
        &mut self,
        frame: &gnoblin_render_frame::frame::OutputFrame,
    ) -> Result<(), gnoblin_render_frame::error::RenderError>;

    /// Present the frame the host drew, with the damage that changed.
    ///
    /// Damage rectangles are in the target's own logical space and may lie partly
    /// or wholly outside it; clipping is the target's job.
    fn present(&mut self, damage: &[Rect]) -> Present;

    /// Whether the renderer asked for another frame since the last call (a shader pipeline finished building on its
    /// worker thread), which clears the request. The compositor then damages the output so the next frame draws it
    /// again. The default is that no renderer ever asks.
    fn take_redraw(&mut self) -> bool {
        false
    }

    /// Installs what the renderer calls from its worker thread when it asks for another frame, so the event loop wakes
    /// and draws it instead of showing it at the next turn that happens for another reason. The host installs one
    /// waker on every target every turn; a target whose renderer never asks ignores it. The default ignores it.
    fn set_redraw_waker(&mut self, _waker: gnoblin_render_frame::redraw::Waker) {}
}

/// One input event a backend delivered.
///
/// The set is the smallest one a seat can act on: where the pointer is, whether a
/// button, a key or a scroll axis changed, whether a touch point did, and what a drawing tablet's tool and pad did.
/// Gestures are part of it as raw samples. A new kind of input extends this enum rather than the trait.
///
/// Every event a device produced names that device in `device`: the number its
/// [`InputEvent::DeviceAdded`] announced, so a binding can name one keyboard and the router can keep
/// two keyboards' held keys apart. Input that no announced device produced (a virtual
/// keyboard, a remote-input client, a nested session) carries [`DeviceId::VIRTUAL`].
#[derive(Clone, PartialEq, Debug)]
pub enum InputEvent {
    /// The pointer moved to a position in the output's logical space.
    PointerMotion {
        /// The device that moved.
        device: DeviceId,
        /// The output the position is relative to.
        output: OutputId,
        /// The position within that output.
        position: Point,
    },
    /// The pointer moved relative to where it is, in logical pixels.
    ///
    /// A mouse is a relative device: the hardware reports a delta rather than a
    /// position, so the seat applies the delta to the position it already holds and
    /// keeps the result inside the layout. The unit is whole logical pixels; a backend
    /// reading a finer device accumulates the fraction and reports the whole part,
    /// which is the same rounding the compositor's integer layout does anyway.
    PointerMotionRelative {
        /// The device that moved.
        device: DeviceId,
        /// Horizontal movement.
        dx: i32,
        /// Vertical movement.
        dy: i32,
    },
    /// The pointer left every output.
    PointerLeave,
    /// A pointer button changed state; `button` is the Linux input event code.
    PointerButton {
        /// The device whose button changed.
        device: DeviceId,
        /// The button code.
        button: u32,
        /// Whether the button is now held.
        pressed: bool,
    },
    /// A key changed state; `keycode` is the evdev scan code the seat translates.
    Key {
        /// The keyboard whose key changed.
        device: DeviceId,
        /// The evdev key code.
        keycode: u32,
        /// Whether the key is now held.
        pressed: bool,
    },
    /// The layout a keyboard's key codes mean, as an `xkb_v1` keymap, from a backend whose keyboard has one of its own: a
    /// nested session's host keyboard, whose keys the host reads against its own layout. It arrives before the device's
    /// first key and again whenever the layout changes, and the seat reads the device's keys against it from then on.
    Keymap {
        /// The keyboard whose layout it is.
        device: DeviceId,
        /// The keymap, in the `xkb_v1` text format.
        keymap: String,
    },
    /// A keyboard's modifier and layout state, in the masks of its [`InputEvent::Keymap`], from a backend that reports
    /// it: a nested session's host, whose own layout switch (another group) or lock is told this way and not by a key.
    Modifiers {
        /// The keyboard whose state it is.
        device: DeviceId,
        /// The modifiers held down.
        depressed: u32,
        /// The modifiers latched for the next key.
        latched: u32,
        /// The modifiers locked on.
        locked: u32,
        /// The layout group in effect.
        group: u32,
    },
    /// A scroll axis moved.
    ///
    /// The value is in 1/120 of a step, the unit `REL_WHEEL_HI_RES` uses, so a
    /// wheel notch is [`AXIS_STEP`](crate::nested::AXIS_STEP) and a touchpad's
    /// fractional scroll is the same unit at a smaller value. Horizontal is
    /// positive to the right, vertical positive downwards: the direction a
    /// document moves, which is what `wl_pointer.axis` already states.
    PointerAxis {
        /// The device that scrolled.
        device: DeviceId,
        /// Horizontal movement in 1/120 of a step.
        horizontal: i32,
        /// Vertical movement in 1/120 of a step.
        vertical: i32,
    },
    /// A touch point changed state.
    ///
    /// `slot` is the device's touch identity and stays the same for the whole
    /// gesture, so a seat tracks one point per slot. `position` is the output-local
    /// position of the point; a cancelled or lifted point reports the position it
    /// was last at.
    Touch {
        /// The touch device.
        device: DeviceId,
        /// The output the touch is on.
        output: OutputId,
        /// The device's touch identity.
        slot: u32,
        /// The position within that output.
        position: Point,
        /// What happened to the point.
        phase: TouchPhase,
    },
    /// A device joined the seat.
    ///
    /// `device.id` is the backend's own number for the device; every later event the device
    /// produces, and the [`InputEvent::DeviceRemoved`] that ends it, name the same number.
    DeviceAdded {
        /// What the backend knows about the device.
        device: DeviceInfo,
    },
    /// A device left the seat.
    ///
    /// Any button or touch point it held was released by events sent before this one, so the
    /// seat holds nothing for it once this arrives.
    DeviceRemoved {
        /// The backend's number for the device, as the matching [`InputEvent::DeviceAdded`] stated.
        id: DeviceId,
    },
    /// A touchpad gesture sample.
    ///
    /// The seat never applies these; the policy layer routes them to gesture bindings.
    Touchpad(RawTouchpadSample),
    /// A drawing tablet's tool or pad: proximity, motion with its axes, the tip and buttons, and a pad's buttons,
    /// rings and strips. See [`tablet`].
    Tablet(TabletEvent),
}

/// One touchpad gesture sample, as the device's recogniser reported it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct RawTouchpadSample {
    /// The backend's number for the device that produced it.
    pub device: DeviceId,
    /// Where the sample sits in its gesture.
    pub phase: RawTouchpadPhase,
    /// The gesture's kind. A hold has no binding kind and is routed as nothing.
    pub kind: RawTouchpadKind,
    /// The finger count, as stated by the gesture's begin.
    pub fingers: u8,
    /// Horizontal movement since the previous sample, in device units.
    pub dx: f64,
    /// Vertical movement since the previous sample, in device units.
    pub dy: f64,
    /// Cumulative scale since the begin; one for a swipe.
    pub scale: f64,
    /// Rotation since the previous sample in radians, clockwise positive; zero for a swipe.
    pub angle: f64,
}

/// Where a [`RawTouchpadSample`] sits in its gesture.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RawTouchpadPhase {
    /// The gesture was recognised.
    Begin,
    /// Movement since the previous sample.
    Update,
    /// The gesture ended normally.
    End,
    /// The gesture ended as cancelled.
    Cancel,
}

/// Which gesture a [`RawTouchpadSample`] belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RawTouchpadKind {
    /// Fingers moving together.
    Swipe,
    /// Fingers spreading or gathering.
    Pinch,
    /// Fingers held still.
    Hold,
}

/// What kind of device a setting applies to.
///
/// It is libinput's capability set collapsed to the kinds the configuration has a section for,
/// so one rule decides which section a device reads.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeviceKind {
    /// A touchpad, which has every setting the configuration offers.
    Touchpad,
    /// A mouse: acceleration, handedness, scroll direction.
    Mouse,
    /// A trackball: acceleration, middle-click emulation, scroll emulation.
    Trackball,
    /// A pointing stick: acceleration, scroll method.
    PointingStick,
    /// A touch screen: no settings, because its calibration belongs to the seat.
    Touch,
    /// A keyboard: repeat and delay are the keymap's, not libinput's.
    Keyboard,
}

impl DeviceKind {
    /// What a device of this kind can do, when the backend states nothing finer.
    #[must_use]
    pub const fn default_caps(self) -> DeviceCaps {
        match self {
            Self::Touchpad => DeviceCaps::POINTER.union(DeviceCaps::GESTURE),
            Self::Mouse | Self::Trackball | Self::PointingStick => DeviceCaps::POINTER,
            Self::Touch => DeviceCaps::TOUCH,
            Self::Keyboard => DeviceCaps::KEYBOARD,
        }
    }
}

/// What an input device can do, as libinput's capability set states it.
///
/// A device may have several: a keyboard with a built-in trackpoint is a keyboard and a pointer.
/// The set is what `Seat.device` publishes, so a plugin can tell a macro pad from a mouse before
/// it names one in a binding.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug)]
pub struct DeviceCaps(u8);

impl DeviceCaps {
    /// No capability.
    pub const NONE: Self = Self(0);
    /// Keys.
    pub const KEYBOARD: Self = Self(1);
    /// A pointer: buttons, motion, scroll.
    pub const POINTER: Self = Self(1 << 1);
    /// Touch points.
    pub const TOUCH: Self = Self(1 << 2);
    /// Touchpad gestures.
    pub const GESTURE: Self = Self(1 << 3);
    /// A drawing tablet's tool.
    pub const TABLET_TOOL: Self = Self(1 << 4);
    /// A drawing tablet's pad.
    pub const TABLET_PAD: Self = Self(1 << 5);
    /// A switch, such as a laptop lid.
    pub const SWITCH: Self = Self(1 << 6);

    /// The names of every capability, in bit order. They are the words `Seat.device` lists.
    const NAMED: [(Self, &str); 7] = [
        (Self::KEYBOARD, "keyboard"),
        (Self::POINTER, "pointer"),
        (Self::TOUCH, "touch"),
        (Self::GESTURE, "gesture"),
        (Self::TABLET_TOOL, "tablet-tool"),
        (Self::TABLET_PAD, "tablet-pad"),
        (Self::SWITCH, "switch"),
    ];

    /// Both sets together.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Whether every capability in `other` is in this set.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether the set is empty.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The capabilities' names, in a fixed order.
    pub fn names(self) -> impl Iterator<Item = &'static str> {
        Self::NAMED
            .into_iter()
            .filter(move |(cap, _)| self.contains(*cap))
            .map(|(_, name)| name)
    }
}

impl fmt::Display for DeviceCaps {
    /// The names joined by commas, with nothing for an empty set.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, name) in self.names().enumerate() {
            if index > 0 {
                formatter.write_str(",")?;
            }
            formatter.write_str(name)?;
        }
        Ok(())
    }
}

/// What a backend knows about one input device, announced by [`InputEvent::DeviceAdded`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DeviceInfo {
    /// The backend's number for the device, which every event it produces names.
    pub id: DeviceId,
    /// The name the device reports, such as `"Logitech K400"`, with control characters replaced
    /// by spaces so it is one line.
    pub name: String,
    /// The USB or Bluetooth vendor number; zero when the device states none.
    pub vendor: u32,
    /// The product number; zero when the device states none.
    pub product: u32,
    /// The collapsed kind the configuration reads.
    pub kind: DeviceKind,
    /// What the device can do.
    pub caps: DeviceCaps,
    /// The logical seat the system tagged the device with: libinput's name for it, `default` unless udev says otherwise.
    /// The compositor has one input seat and attaches every device to it, whatever this says (`State::device_added`).
    pub seat: String,
    /// The buttons, rings and strips of a tablet pad, for a device whose capabilities include
    /// [`DeviceCaps::TABLET_PAD`]; all zero for any other device.
    pub pad: PadLayout,
}

impl DeviceInfo {
    /// A device on `seat0` with the capabilities its kind implies and no vendor or product.
    #[must_use]
    pub fn new(id: DeviceId, name: &str, kind: DeviceKind) -> Self {
        Self {
            id,
            name: single_line(name),
            vendor: 0,
            product: 0,
            kind,
            caps: kind.default_caps(),
            seat: "seat0".to_owned(),
            pad: PadLayout::default(),
        }
    }

    /// The same device with a capability set the backend read instead of the kind's.
    #[must_use]
    pub const fn with_caps(mut self, caps: DeviceCaps) -> Self {
        self.caps = caps;
        self
    }

    /// The same device as a tablet pad with this layout: it has the pad capability and the buttons, rings and strips
    /// the layout counts.
    #[must_use]
    pub const fn with_pad(mut self, pad: PadLayout) -> Self {
        self.caps = self.caps.union(DeviceCaps::TABLET_PAD);
        self.pad = pad;
        self
    }
}

/// A device name as one line: every control character becomes a space.
///
/// The name is shown in `Seat.device` and named in a claim's device selector, and both put it on
/// one line of text.
#[must_use]
pub fn single_line(name: &str) -> String {
    name.chars()
        .map(|character| if character.is_control() { ' ' } else { character })
        .collect()
}

/// What happened to a touch point.
///
/// It is a separate enum rather than four [`InputEvent`] variants because a seat
/// handles every phase the same way: it looks the slot up and applies the point.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TouchPhase {
    /// The point went down.
    Down,
    /// The point moved while held.
    Motion,
    /// The point lifted.
    Up,
    /// The device or the compositor cancelled the gesture, so the point is gone
    /// without an `Up`.
    Cancel,
}

/// Where a backend's input comes from.
///
/// A backend pushes what its device produced into this queue and the compositor
/// drains it in [`Backend::dispatch`], so the same code path serves a libinput
/// device and a test that injects a synthetic click.
pub trait InputSource {
    /// The next queued event, or [`None`] when the queue is empty.
    fn next_event(&mut self) -> Option<InputEvent>;
}

/// A change in the backend the compositor has to react to.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum BackendEvent {
    /// An output appeared.
    OutputConnected(Output),
    /// An output went away.
    OutputDisconnected(OutputId),
    /// An output's mode, scale or supersample factor changed.
    OutputResized {
        /// The output that changed.
        output: OutputId,
        /// The mode it is in now.
        mode: DisplayMode,
        /// The scale it composes at now, before supersampling.
        scale: Scale,
        /// The supersample factor it composes at now.
        supersample: Scale,
    },
    /// The backend lost the connection to whatever drives it, so every output it
    /// reported is gone and none can come back.
    ///
    /// It is a separate event from [`BackendEvent::OutputDisconnected`] because the
    /// two mean different things to the session: an output can be unplugged and
    /// replugged, while a nested session whose parent compositor died has nothing
    /// left to draw on and must end. It is reported once, on the first dispatch
    /// after the failure.
    Disconnected,
    /// The person ended the session through the backend's own surface: the last window of a nested session was
    /// closed. It is a logout and not a failure, so the host ends the session the way a logout does, and a
    /// supervisor does not restart it. Closing one of several windows is only [`BackendEvent::OutputDisconnected`].
    SessionEnded,
}

/// What a backend needs from the compositor it drives.
///
/// The compositor implements this; the backend calls it. Keeping the two apart is
/// what lets `gnoblin-wayland` and the backends meet without either naming the
/// other's types, and it is why the host describes a frame rather than drawing one:
/// the backend owns the renderer, the host owns the scene.
pub trait Host {
    /// Start an iteration, before any output is rendered.
    ///
    /// A host that accumulates damage snapshots it here, because the backend then
    /// asks for one output at a time and a per-output snapshot would clear the other
    /// outputs' damage and leave them stale.
    fn begin_frame(&mut self);

    /// [`Host::begin_frame`] for a backend that can read a client's GPU buffer: a View of a window that shows one
    /// draws the pixels `reader` returns for it. The default ignores `reader`, so a host that draws no View, or a
    /// backend that cannot read a buffer, behaves as it did.
    fn begin_frame_reading(&mut self, _reader: &mut render::compose::ReadDmabuf<'_>) {
        self.begin_frame();
    }

    /// Describe what `output` shows now, and answer whether anything changed.
    ///
    /// The frame is cleared by [`gnoblin_render_frame::frame::OutputFrame::clear`] at the start of every call, so
    /// a host fills it from scratch. A `false` answer means the backend draws nothing
    /// for this output: an idle iteration must not repaint the screen.
    fn frame(&mut self, output: OutputId, frame: &mut gnoblin_render_frame::frame::OutputFrame) -> bool;

    /// The backend has drawn `frame` for `output`, whether the draw succeeded or failed. What the renderer recorded on the frame about its
    /// user shader passes (`OutputFrame::shader_timings`) is the host's to read now: the frame-cost watchdog counts the frames a shader
    /// ran over budget and the draws a device was lost in. A source it switches off is left out of `frame` itself, which a backend that
    /// keeps a frame it could not present draws again without it, and out of every frame [`Host::frame`] describes after. The default
    /// ignores it, so a host with no shader pass behaves as it did.
    fn drawn(&mut self, _output: OutputId, _frame: &mut gnoblin_render_frame::frame::OutputFrame) {}

    /// Handle one input event the backend delivered.
    fn input(&mut self, event: InputEvent);

    /// The host compositor's selection changed while this session's window has its keyboard: `mime_types` is what
    /// the host now offers (already narrowed to the types that cross, see [`selection`]), or `None` when it holds
    /// none or the window lost the keyboard. The default ignores it, so a host with no clipboard of its own, and a
    /// backend with no host to send one, are unchanged.
    fn host_selection(&mut self, _target: SelectionTarget, _mime_types: Option<Vec<String>>) {}

    /// The host wants the session's selection as `mime_type`: a client of the session pastes into the host. The host
    /// writes to `fd` what the client that owns the selection sends, and drops it when there is nothing to send. The
    /// default drops `fd`, which is an empty paste.
    fn session_selection_wanted(&mut self, _target: SelectionTarget, _mime_type: String, _fd: std::os::fd::OwnedFd) {}

    /// A frame [`Backend::render`] answered [`Present::Rendered`] for reached the screen of `output` at
    /// `presentation`, or never will (`None`: the flip was dropped, or the output went away). Only a backend whose
    /// [`Backend::reports_presentation`] is true calls it, from [`Backend::dispatch`], once for each such frame and in
    /// the order they were rendered. The default ignores it.
    fn presented(&mut self, _output: OutputId, _presentation: Option<Presentation>) {}
}

/// What a backend's renderer does on the device it is on, in one value: everything the host asks of the renderer
/// before it serves a client, instead of one trait method per question.
///
/// What a renderer draws is stated by the renderer crate itself ([`Draws`]); the backend adds what its renderer
/// imports, writes into and syncs on. A backend answers from the renderer of its first output, which is on the device
/// its outputs share, and before it has one from what the renderer's kind draws
/// ([`render::renderer::RendererKind::draws`]).
#[derive(Clone, Debug, Default)]
pub struct Capabilities {
    /// The effect kinds the renderer draws, and whether it draws a View's source subtree into a texture on the GPU. The
    /// host names each effect a node asks for and the renderer cannot draw in the node's `skipped` list, and describes
    /// a View as a [`gnoblin_render_frame::view_scene::ViewScene`] instead of drawing its picture on the CPU when the
    /// renderer draws Views.
    pub draws: Draws,
    /// What clients may import of their GPU buffers, or `None`: the host then never serves `zwp_linux_dmabuf_v1`,
    /// and a client shares memory instead. See [`crate::dmabuf`].
    pub dmabuf: Option<DmabufSupport>,
    /// The DRM device `wp_linux_drm_syncobj_manager_v1` imports a client's timelines on, or `None` when this backend
    /// cannot keep the protocol's promise: the host then never serves it, and a client keeps implicit sync.
    ///
    /// It is `Some` only when the renderer reports when the GPU has finished reading a client's buffer
    /// ([`Backend::buffers_retired`]) and its device can wait on a timeline point through an eventfd, which
    /// [`ExplicitSync::on_node`] checks. See [`crate::explicit_sync`].
    pub explicit_sync: Option<ExplicitSync>,
    /// What a capture of an output's frame may be written into on the GPU, for every output this backend drives, or
    /// `None` when it cannot render a frame into a client's buffer: the capture protocols then offer shared memory
    /// only. The formats are the ones the renderer can render into, and the device is the render node a client
    /// allocates on.
    pub capture: Option<DmabufSupport>,
    /// What a capture of a picture the compositor holds on the CPU (a View's) may be written into, or `None` when this
    /// backend cannot upload one into a client's buffer.
    pub pictures: Option<DmabufSupport>,
}

/// A backend: outputs, a target per output, an input source and the event-loop hook.
///
/// `S` is the compositor state, so a backend never owns the compositor and the
/// compositor never owns the backend: the composition root holds both and passes
/// one to the other. The trait is object-safe, so a session can swap a headless
/// backend for a nested one without changing its own type.
pub trait Backend<S: Host + 'static> {
    /// The backend's name, for logs and the startup report.
    fn name(&self) -> &'static str;

    /// Every output this backend drives, in connection order.
    fn outputs(&self) -> &[Output];

    /// One output, if this backend drives it.
    fn output(&self, id: OutputId) -> Option<&Output>;

    /// The target for an output, if this backend drives it.
    fn target(&mut self, id: OutputId) -> Option<&mut dyn Target>;

    /// The input queue this backend fills.
    fn input(&mut self) -> &mut dyn InputSource;

    /// Register the event-loop sources this backend owns.
    ///
    /// The headless backend has no file descriptor and no device, so it registers
    /// nothing. A DRM backend registers its libseat and udev sources here, and the
    /// sources call back into the backend's own methods; the compositor's loop is
    /// the only thing that has to know, so nothing about a device reaches a
    /// protocol handler.
    fn register(&mut self, loop_handle: &LoopHandle<'static, S>) -> io::Result<()>;

    /// Draw and present one frame on `output`.
    ///
    /// Nothing is drawn when the host reports no change. Errors only when the output
    /// is unknown or the renderer refuses an operation: a frame that cannot be
    /// presented because the monitor went away is reported as a [`BackendEvent`] on
    /// the next dispatch, not as a failure of the frame.
    fn render(&mut self, host: &mut S, output: OutputId) -> Result<Present, BackendError>;

    /// Whether [`Backend::render`] would draw `output` now if the host's frame changed: `false` while the output's
    /// last frame is still on its way to the screen (a nested parent that has not finished it, a page flip in flight),
    /// when what the host describes waits for a later turn.
    ///
    /// The host reads it before the frame begins, to spend time on that frame (waiting for a plugin's answer to a drag)
    /// only when the frame reaches the screen now. A backend that draws every turn keeps the default.
    fn frame_due(&mut self, _output: OutputId) -> bool {
        true
    }

    /// Read the last frame drawn on `output` back as pixels, with the cursor composed in
    /// when `with_cursor` is set.
    ///
    /// [`None`] when this backend does not drive the output or has no renderer for
    /// it. The image is in physical pixels, top-left first, RGBA8: see
    /// [`gnoblin_render_frame::image::Image`]. Capture and the tests read through this, which is why it is
    /// on the contract and not on one backend.
    fn capture(&mut self, output: OutputId, with_cursor: bool) -> Option<gnoblin_render_frame::image::Image>;

    /// The last frame drawn on `output` without the cursor: [`Backend::capture`] with
    /// `with_cursor` off.
    fn screenshot(&mut self, output: OutputId) -> Option<gnoblin_render_frame::image::Image> {
        self.capture(output, false)
    }

    /// The bytes this backend's renderer holds for `output`, by what holds them.
    ///
    /// It is what attributes a growing process: a number that rises with the session names the allocator. A backend
    /// with no renderer of its own to count (a recorder, a test double) answers all zeros, which is also what it
    /// answers for an output it does not drive.
    fn footprint(&self, _output: OutputId) -> gnoblin_render_frame::footprint::Footprint {
        gnoblin_render_frame::footprint::Footprint::default()
    }

    /// What draws `output`, as its driver names it: the renderer kind, the API version, the device and the driver.
    ///
    /// The host publishes it to the output's screen node. `None` for an output this backend does not drive, or whose
    /// renderer is not made yet; a backend with no renderer of its own (a recorder, a test double) answers `None`
    /// throughout.
    fn renderer_identity(&self, _output: OutputId) -> Option<&gnoblin_render_frame::identity::RendererIdentity> {
        None
    }

    /// Deliver queued input to the host and report state changes.
    ///
    /// Input is delivered first so a host that reacts to a mode change sees the
    /// pointer where the user left it.
    fn dispatch(&mut self, host: &mut S) -> Vec<BackendEvent>;

    /// How long until this backend needs a turn though nothing it watches fires, or [`None`] when it needs none.
    ///
    /// The host's loop sleeps until a source it watches fires (a descriptor, a timer, a ping). Work of a backend that waits
    /// for time alone has no source of its own: a lost renderer that is rebuilt when its paced wait is over, a frame
    /// the kernel refused and tries again. The host asks after every turn and sleeps no longer than the soonest answer;
    /// [`std::time::Duration::ZERO`] is a turn at once. A backend whose work always arrives on a source keeps the default.
    fn next_wake(&self) -> Option<std::time::Duration> {
        None
    }

    /// The time between two frames of `output` when the backend has no display to clock them, or [`None`] when something
    /// does.
    ///
    /// The page flips of DRM, a nested parent's frame callbacks and a devkit viewer's answers each clock their frames, and
    /// the host answers a client's frame callback when its frame is drawn. Headless with no viewer has no clock, so a
    /// client that draws on its frame callback would draw as fast as the loop turns, hundreds of times a second, on an
    /// output whose mode says 60 Hz. That backend answers the period of the mode it advertises, and the host answers each
    /// client's frame callbacks no more often than that. [`Host::frame`] still describes and draws every change at once,
    /// so a capture reads the latest commit. The default is a backend whose frames have a clock.
    fn frame_period(&self, _output: OutputId) -> Option<std::time::Duration> {
        None
    }

    /// What a capture draws in place of a secure layer, from the `capture.secure-treatment` setting this backend was
    /// built with. The host reads it to treat a View's capture the way the backend treats an output's.
    fn secure_treatment(&self) -> gnoblin_render_frame::frame::SecureTreatment {
        gnoblin_render_frame::frame::SecureTreatment::default()
    }

    /// What this backend's renderer does on the device it is on: the effect kinds it draws, whether it draws Views on
    /// the GPU, and which of the GPU protocols it can keep ([`Capabilities`]).
    ///
    /// The default is a backend with no renderer, so a backend that does not say is honest about it: it draws no
    /// effect, draws a View on the CPU, and serves no dmabuf, explicit sync or GPU capture.
    ///
    /// Asked before any client connects, and again when an output appears, because a backend has no renderer to ask
    /// before its first output.
    fn capabilities(&mut self) -> Capabilities {
        Capabilities::default()
    }

    /// Reads a View's picture back to the CPU: the scene's capture variant when `capture` is set and the scene has
    /// one, the display's otherwise. The scene is drawn first when the renderer holds no texture of its current
    /// revision. `live` names every View alive on the GPU path, and the renderer drops the textures of the others,
    /// so a View that is destroyed gives its texture back even when no output frame is drawn.
    ///
    /// This is the only place a GPU View's pixels reach the CPU. The host asks for it only for a View a consumer is
    /// reading (a capture session, a PipeWire stream, a still), and once per revision.
    ///
    /// # Errors
    ///
    /// [`gnoblin_render_frame::error::RenderError::Unsupported`] by default, matching the default of
    /// [`Backend::capabilities`], and the renderer's own error when the driver refuses the texture or the read.
    fn read_view(
        &mut self,
        _scene: &gnoblin_render_frame::view_scene::ViewScene,
        _capture: bool,
        _live: &[u64],
    ) -> Result<gnoblin_render_frame::image::Image, gnoblin_render_frame::error::RenderError> {
        Err(gnoblin_render_frame::error::RenderError::Unsupported)
    }

    /// Gives back every View texture this backend's renderers hold, so a picture of the desktop does not stay in GPU
    /// memory while nothing may read it. The host calls it while the session is locked. A View that is read or drawn
    /// afterwards is drawn again from the scene it has then. The default holds none.
    fn release_views(&mut self) {}

    /// Gives back what this backend's renderers hold only between frames, which their footprints report as
    /// `releasable`: blur scratch targets, per-frame snapshots of client buffers. The next frame that needs them
    /// makes them again, so no picture is lost. The host calls it when the memory budget needs room. The default
    /// holds none.
    fn release_scratch(&mut self) {}

    /// Imports a client's GPU buffer into the renderer that will draw it, so a buffer the GPU
    /// cannot read is refused before the client uses it.
    ///
    /// # Errors
    ///
    /// [`DmabufImportError`] naming why the buffer was refused. The default refuses everything, matching the default
    /// of [`Backend::capabilities`].
    fn import_dmabuf(
        &mut self,
        _dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf,
    ) -> Result<(), DmabufImportError> {
        Err(DmabufImportError::Unsupported)
    }

    /// Whether a frame [`Backend::render`] answers [`Present::Rendered`] for is shown only later, and this backend then
    /// says when through [`Host::presented`]: a display that flips on its own vblank (the DRM backend). The default,
    /// `false`, is a backend whose frame is as presented as it will be when `render` returns, which the host stamps
    /// with its own clock then.
    fn reports_presentation(&self) -> bool {
        false
    }

    /// How many frames of one output [`Backend::render`] may have answered [`Present::Rendered`] for that are not yet
    /// reported through [`Host::presented`], when [`Backend::reports_presentation`] is true. A display that flips one
    /// frame at a time has one in flight; a nested session has several when its parent answers a frame callback before
    /// it has shown the frame. When this many wait and another is rendered, the host tells the oldest one's requests
    /// `discarded` and the backend stops reporting it. The default is one.
    fn presentation_depth(&self) -> usize {
        1
    }

    /// How many frames this backend's renderer has submitted and how many the GPU has finished, which is what the host
    /// holds a client's release point against: a buffer that frames up to `submitted` may have read is given back once
    /// `retired` reaches that count. Asked after every turn that drew, and only while [`Capabilities::explicit_sync`]
    /// is served.
    ///
    /// A count that goes backwards is a device that was made anew, and the host reads it as every earlier frame being
    /// over. The default, all zero, is nothing outstanding.
    fn buffers_retired(&mut self) -> Retirement {
        Retirement::default()
    }

    /// Copies `source` into a client's GPU buffer as `copy` says, and returns once the buffer holds the pixels.
    ///
    /// A [`DmabufSource::Frame`] is the frame the output last drew, read where it is (on the GPU) with every secure
    /// layer drawn as [`Backend::secure_treatment`] says, exactly as [`Backend::capture`] does. The buffer must be
    /// one [`Capabilities::capture`] or [`Capabilities::pictures`] offered.
    ///
    /// # Errors
    ///
    /// [`DmabufCopyError`] naming why nothing was written. The default cannot copy into any buffer, matching the
    /// default of [`Backend::capabilities`].
    fn copy_to_dmabuf(
        &mut self,
        _source: DmabufSource<'_>,
        _dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf,
        _copy: DmabufCopy,
    ) -> Result<(), DmabufCopyError> {
        Err(DmabufCopyError::Unsupported)
    }

    /// Reads a client's GPU buffer back as a picture, top row first, so a View of a window that shows one has real
    /// pixels to draw.
    ///
    /// # Errors
    ///
    /// [`DmabufCopyError`] naming why nothing was read. The default reads none: the View then masks the window.
    fn read_dmabuf(
        &mut self,
        _dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf,
    ) -> Result<gnoblin_render_frame::image::Image, DmabufCopyError> {
        Err(DmabufCopyError::Unsupported)
    }

    /// A client of the session locked or confined the pointer, or let it go ([`PointerConstraint`]). The host calls
    /// this when the constraint that holds the pointer changes, once per change.
    ///
    /// The default does nothing, because a backend that owns the pointer needs no leave to hold it. A backend whose
    /// pointer is another compositor's asks that compositor to hold it too, and reports the relative motion it then
    /// receives as [`InputEvent::PointerMotionRelative`].
    fn pointer_constraint(&mut self, _constraint: PointerConstraint) {}

    /// A client of the session set (`Some`, with the types it offers) or cleared (`None`) a selection. The backend
    /// offers it to the host where it has one and the window has the host's keyboard; the types are narrowed to those
    /// that cross ([`selection::bridged_mimes`]) by the caller. The default does nothing: a backend with no host
    /// has nobody to offer it to.
    fn session_selection(&mut self, _target: SelectionTarget, _mime_types: Option<Vec<String>>) {}

    /// A client of the session pastes what the host holds: the host's selection of `target` is written as `mime_type`
    /// into `fd`, at most [`selection::MAX_TRANSFER_BYTES`] of it.
    ///
    /// # Errors
    ///
    /// [`SelectionRefusal`] when there is nothing to read: no host, no offer, or a type that does not cross. The
    /// default is [`SelectionRefusal::Unsupported`], and `fd` is dropped, which is an empty paste.
    fn read_host_selection(
        &mut self,
        _target: SelectionTarget,
        _mime_type: &str,
        _fd: std::os::fd::OwnedFd,
    ) -> Result<(), SelectionRefusal> {
        Err(SelectionRefusal::Unsupported)
    }

    /// The document's `input` section, applied to the devices this backend has and to every device that arrives
    /// later. The host calls it once at start with the section the last accepted document holds, and again each
    /// time a committed document changes it. A document with no `input` section is an empty one, which puts
    /// back whatever an earlier one set.
    ///
    /// A device that refuses a setting does not fail the call: the backend says so in its log, once per device
    /// and setting, and goes on with the rest ([`input_settings::DeviceSettings::apply`]).
    ///
    /// # Errors
    ///
    /// [`InputSettingsRefusal`] when this backend has no devices of its own to configure, which is the default.
    /// A refusal is typed and not ignored, so the host can say that a document's `input.touchpad` has no effect
    /// on this session.
    fn set_input_settings(&mut self, _input: &gnoblin_config::Input) -> Result<(), InputSettingsRefusal> {
        Err(InputSettingsRefusal::NoDevices)
    }

    /// The per-device entries plugins set, laid over the `input` section for the devices each one names, and applied to the
    /// devices this backend has and to every device that arrives later. `overrides` is the whole list in the order it is laid:
    /// a device no entry names any more goes back to the settings of its kind.
    ///
    /// A device that refuses a setting does not fail the call, as for [`Backend::set_input_settings`].
    ///
    /// # Errors
    ///
    /// [`InputSettingsRefusal`] when this backend has no devices of its own to configure, which is the default.
    fn set_device_overrides(
        &mut self,
        _overrides: &[input_settings::DeviceOverride],
    ) -> Result<(), InputSettingsRefusal> {
        Err(InputSettingsRefusal::NoDevices)
    }

    /// What this backend can control on its outputs: gamma tables and power state.
    ///
    /// The default is nothing, so a backend that does not implement the controls is
    /// honest about it and the protocols that need them are not advertised.
    fn output_controls(&self) -> OutputControls {
        OutputControls::default()
    }

    /// The number of entries in each gamma table on `output`, if it has one.
    fn gamma_size(&self, _output: OutputId) -> Option<u32> {
        None
    }

    /// Load a gamma ramp onto `output`. Each channel has [`Backend::gamma_size`] entries.
    fn set_gamma(&mut self, output: OutputId, _ramp: GammaRamp<'_>) -> Result<(), BackendError> {
        Err(BackendError::Unsupported(output))
    }

    /// Put `output`'s gamma back to the identity ramp.
    fn restore_gamma(&mut self, output: OutputId) -> Result<(), BackendError> {
        Err(BackendError::Unsupported(output))
    }

    /// Switch `output` on or off. Off is a power state, not a disconnection.
    fn set_power(&mut self, output: OutputId, _on: bool) -> Result<(), BackendError> {
        Err(BackendError::Unsupported(output))
    }

    /// Drive `output` at `mode`, `scale` and `supersample`, turned by `orientation`. Backends that cannot re-mode a
    /// live output refuse, which is the default. A backend that can reports [`OutputControls::configure`]. A backend
    /// that cannot compose larger than the display refuses any factor but one, and one that cannot show a turned frame
    /// refuses any orientation but [`Orientation::Normal`].
    ///
    /// The change is all or nothing: on `Err` the output keeps the mode, scale, supersample factor, orientation and
    /// buffers it had, and its controls (gamma, power), so the caller can roll a multi-output configuration back by
    /// configuring the outputs it already changed to what they were.
    fn configure_output(
        &mut self,
        output: OutputId,
        _mode: DisplayMode,
        _scale: Scale,
        _supersample: Scale,
        _orientation: Orientation,
    ) -> Result<(), BackendError> {
        Err(BackendError::Unsupported(output))
    }

    /// Checks that [`Backend::configure_output`] would accept `mode`, `scale`, `supersample` and `orientation` on
    /// `output`, without changing it. The default refuses, like `configure_output`: a backend that cannot re-mode
    /// cannot test a re-mode.
    fn test_output(
        &mut self,
        output: OutputId,
        _mode: DisplayMode,
        _scale: Scale,
        _supersample: Scale,
        _orientation: Orientation,
    ) -> Result<(), BackendError> {
        Err(BackendError::Unsupported(output))
    }

    /// Drives `output` in HDR10 with SDR white (every undescribed surface's white) shown at `sdr_white` cd/m², or back
    /// in SDR with `None`. On `Ok` the output's [`Output::hdr`] says how it is driven, and the backend reports it with
    /// [`BackendEvent::OutputResized`], so clients hear the new description. A change of `sdr_white` alone changes the
    /// frames only.
    ///
    /// The default drives every output in SDR: `None` is accepted, and HDR10 refused with [`BackendError::Hdr`].
    ///
    /// # Errors
    ///
    /// [`BackendError::Hdr`] naming why the output cannot be driven in HDR10 (its monitor, connector, plane or
    /// renderer), [`BackendError::ModesetDisabled`] when the backend has mode changes turned off (a new signal is a
    /// modeset of the connector), and [`BackendError::ModesetRefused`] when the kernel refused it. The output is then
    /// driven as it was.
    fn set_hdr(&mut self, output: OutputId, sdr_white: Option<u32>) -> Result<(), BackendError> {
        match sdr_white {
            None => Ok(()),
            Some(_) => Err(BackendError::Hdr(output, "this backend draws every output in SDR")),
        }
    }

    /// The largest virtual surface edge, in pixels, `output` can be composed at: what a supersample factor may make
    /// of its mode. The default is the compositor's own limit ([`gnoblin_output::supersample::MAX_VIRTUAL_EDGE`]); a
    /// renderer with a smaller texture limit answers that.
    fn max_virtual_edge(&mut self, _output: OutputId) -> u32 {
        gnoblin_output::supersample::MAX_VIRTUAL_EDGE
    }

    /// Connects a new virtual output at `mode` and `scale`, and answers its identity and connector name. The output is
    /// reported as [`BackendEvent::OutputConnected`] on the next dispatch, like a hotplug. A backend whose outputs are
    /// displays or host windows has none to make, which is the default: [`BackendError::NoVirtualOutputs`].
    fn add_virtual_output(&mut self, _mode: DisplayMode, _scale: Scale) -> Result<(OutputId, String), BackendError> {
        Err(BackendError::NoVirtualOutputs)
    }

    /// Disconnects the virtual output `output`, reported as [`BackendEvent::OutputDisconnected`] on the next dispatch.
    /// The default, a backend with no virtual outputs, refuses with [`BackendError::NoVirtualOutputs`].
    fn remove_virtual_output(&mut self, _output: OutputId) -> Result<(), BackendError> {
        Err(BackendError::NoVirtualOutputs)
    }

    /// The last frame drawn on `output` as the display shows it: [`Backend::capture`] shown at the output's mode.
    ///
    /// An output with no supersampling shows the frame it composed, so this is the same image. A supersampled output
    /// composed more pixels than its mode has, and the frame it presents is those pixels averaged down
    /// ([`gnoblin_render_frame::image::Image::downsample`]).
    fn capture_display(&mut self, output: OutputId, with_cursor: bool) -> Option<gnoblin_render_frame::image::Image> {
        let mode = self.output(output)?.mode;
        let shown = Size::new(mode.width, mode.height);
        let picture = self.capture(output, with_cursor)?;
        Some(if picture.size() == shown {
            picture
        } else {
            picture.downsample(shown)
        })
    }

    /// Every mode `output` can be driven in, the one it is driven in now included, or an empty list for an unknown
    /// output. The default is the one mode the output is in, which is every mode a virtual output has.
    fn output_modes(&self, output: OutputId) -> Vec<DisplayMode> {
        self.output(output).map(|known| vec![known.mode]).unwrap_or_default()
    }

    /// The scale `output` takes when nothing in the session sets one, or [`None`] when that is the identity scale. A
    /// nested output's window has the scale its host prefers for it, so `monitors.global-scale` left unset, or an
    /// `output` section's scale removed, gives the output back to its host's scale and not to one.
    fn natural_scale(&self, _output: OutputId) -> Option<Scale> {
        None
    }
}

/// What the session's clients ask of the pointer, as a backend whose pointer belongs to another compositor has to
/// pass on.
///
/// A client that locks the pointer (a game, a remote desktop, a 3D editor) wants the person's pointer held in place
/// while its relative motion keeps arriving; one that confines it wants it kept inside a surface. Headless and the
/// hardware backend own the pointer, so the compositor holds it itself and needs nobody's leave. A nested session's
/// pointer is the host's, so the host has to be asked, or the lock would hold nothing and the pointer would run out
/// of the window.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum PointerConstraint {
    /// No client holds the pointer.
    #[default]
    Free,
    /// A client holds the pointer in place and reads its relative motion.
    Locked,
    /// A client keeps the pointer inside its surface.
    Confined,
}

/// Which per-output controls a backend can honour.
///
/// A host advertises a protocol only when the backend reports the matching control, so a
/// client never binds a global whose requests cannot be honoured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutputControls {
    /// Gamma tables can be loaded and restored.
    pub gamma: bool,
    /// Output power can be switched on and off.
    pub power: bool,
    /// A live output can be given another mode or scale ([`Backend::configure_output`]).
    pub configure: bool,
}

/// One gamma ramp: a table per colour channel, each as long as [`Backend::gamma_size`].
#[derive(Clone, Copy, Debug)]
pub struct GammaRamp<'a> {
    /// Red output values, one per input step.
    pub red: &'a [u16],
    /// Green output values, one per input step.
    pub green: &'a [u16],
    /// Blue output values, one per input step.
    pub blue: &'a [u16],
}

/// Why a backend refused an operation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BackendError {
    /// The backend does not drive that output.
    UnknownOutput(OutputId),
    /// The mode has no pixels on one axis, so the output could never show a
    /// window.
    DegenerateMode {
        /// The requested width.
        width: u32,
        /// The requested height.
        height: u32,
    },
    /// The output's renderer refused to draw.
    Render(gnoblin_render_frame::error::RenderError),
    /// The output exists but this backend has no scan-out path for it yet, so no frame can be
    /// presented to it. Distinct from [`BackendError::UnknownOutput`]: the output is real.
    Unpresentable(OutputId),
    /// The backend cannot make this change to this output: a gamma or power control it lacks, or a mode it does not
    /// list or cannot re-mode to.
    Unsupported(OutputId),
    /// The gamma ramp's length does not match the output's table size.
    InvalidGamma(OutputId),
    /// The kernel refused to drive the output at the mode it was asked for, in its test or in the commit. The output
    /// keeps the mode, scale and buffers it had.
    ModesetRefused(OutputId),
    /// The backend can change the mode of a live output but has that turned off, because a mode change blanks a real
    /// display and has not been proven on one. The output keeps its mode. The text says how to turn it on.
    ModesetDisabled(OutputId, &'static str),
    /// The output cannot be composed at that supersample factor: the backend renders no larger than its display, or
    /// the virtual surface it needs is above what its renderer can hold. The output keeps what it had.
    Supersample(OutputId),
    /// The backend has no virtual outputs to add or remove: its outputs are displays or host windows.
    NoVirtualOutputs,
    /// The output cannot be driven in HDR10; the text says why (its monitor, its connector, its plane or its renderer).
    /// The output stays in SDR.
    Hdr(OutputId, &'static str),
}

impl fmt::Display for BackendError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownOutput(output) => write!(formatter, "the backend does not drive output {output}"),
            Self::DegenerateMode { width, height } => {
                write!(formatter, "a {width}x{height} mode covers no pixels")
            }
            Self::Render(error) => write!(formatter, "the output's renderer refused a frame: {error}"),
            Self::Unpresentable(output) => {
                write!(
                    formatter,
                    "the backend cannot present output {output}: its scan-out path is not built"
                )
            }
            Self::Unsupported(output) => {
                write!(
                    formatter,
                    "the backend cannot make that change to output {output}: no such control, or no such mode"
                )
            }
            Self::ModesetRefused(output) => {
                write!(
                    formatter,
                    "the kernel refused to drive output {output} at that mode; it keeps its previous mode"
                )
            }
            Self::ModesetDisabled(output, how_to_enable) => {
                write!(
                    formatter,
                    "changing the mode of output {output} is turned off on this backend ({how_to_enable}); it keeps its mode"
                )
            }
            Self::Supersample(output) => {
                write!(
                    formatter,
                    "the backend cannot compose output {output} at that supersample factor"
                )
            }
            Self::InvalidGamma(output) => {
                write!(
                    formatter,
                    "the gamma ramp for output {output} does not match its table size"
                )
            }
            Self::NoVirtualOutputs => {
                write!(
                    formatter,
                    "this backend drives displays or host windows, not virtual outputs, so it cannot add or remove one"
                )
            }
            Self::Hdr(output, reason) => {
                write!(
                    formatter,
                    "output {output} cannot be driven in HDR10: {reason}; it stays in SDR"
                )
            }
        }
    }
}

impl std::error::Error for BackendError {}
