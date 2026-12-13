//! Hooks that run on the compositor thread: input filters, hit tests, frame hooks and protocols a plugin serves.
//!
//! Every other callback of a plugin runs on the plugin host thread, one turn later than the compositor decided. A hook runs inside
//! the compositor's own path, synchronously, as a Wayfire plugin's signal handler does:
//!
//! - [`Host::input_filter`] sees each keyboard, pointer, touch, touchpad gesture and tablet event, each scroll frame of a virtual
//!   pointer and each device that joins or leaves the seat before it is routed, and may rewrite it, drop it or inject others: a key
//!   remapper, a debounce, a precision mode for the pointer, a gesture recogniser.
//! - [`Host::hit_test`] answers what takes the pointer at a point: a window, a node of the plugin's tree, or nothing.
//! - [`Host::frame_hook`] runs before each frame of an output is composed and after it is presented, with the frame's timing; before
//!   a compose its [`FrameWriter`] reads where nodes are and sets their `mesh` for that frame.
//! - [`Host::serve_protocol`] serves a Wayland protocol from its XML; [`ProtocolSender`] answers its clients from any thread, makes
//!   the objects its events create ([`ProtocolSender::create`]) and names the compositor's own surfaces, toplevels, outputs and seats
//!   by their tree nodes ([`Arg::Node`], [`EventArg::Node`]).
//!
//! A hook blocks the compositor while it runs: a slow one delays every frame and every key, a hung one hangs the session and a crash
//! in one crashes it. Each call is timed, and one longer than its budget (1 ms for input and hit tests, 2 ms for frames and
//! protocols) is logged with the plugin's name. Keep a hook to arithmetic and table lookups; send anything longer to the plugin
//! thread with a [`Poster`](crate::host::Poster). A hook closure is `Send + Sync` because the compositor thread calls it, and it
//! ends with the generation: after a reload the next generation registers its own.

#![allow(unsafe_code)]

use core::ffi::c_void;
use std::os::fd::{AsRawFd, BorrowedFd, RawFd};
use std::panic::{AssertUnwindSafe, catch_unwind};

use gnoblin_core_abi::{
    self as abi, GnoblinApi, GnoblinCtx, GnoblinFrameInfo, GnoblinFrameRect, GnoblinFrameWriter, GnoblinHitQuery,
    GnoblinInputEvent, GnoblinInputSink, GnoblinNode, GnoblinProtocolArg, GnoblinProtocolMessage, GnoblinStr,
};

use crate::error::{CoreError, ErrorKind, Result};
use crate::gnoblin::{Host, Subscription, copy_str, drop_slot, last_text_or};
use crate::tree::Rect;
use crate::value::NodeId;

/// What an [`InputEvent`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputKind {
    /// A key: `code` is the evdev key code, `state` 1 pressed and 0 released, `flags` the [`key_flags`] bits.
    Key,
    /// The pointer moved to `x`, `y` on the output `output`.
    PointerMotion,
    /// The pointer moved by `x`, `y` logical pixels.
    PointerMotionRelative,
    /// A pointer button: `code` is the evdev button code, `state` 1 pressed and 0 released.
    PointerButton,
    /// A scroll: `x` horizontal and `y` vertical, in 1/120 of a wheel step.
    PointerAxis,
    /// A touch point: `code` is the slot, `state` a [`TouchState`] as a number, `x`, `y` its position on `output`.
    Touch,
    /// A tablet tool came into range at `x`, `y` on `output`.
    TabletToolIn,
    /// A tablet tool left range.
    TabletToolOut,
    /// A tablet tool moved to `x`, `y` on `output`, with `pressure`.
    TabletToolMotion,
    /// A tablet tool's tip touched (`state` 1) or left (`state` 0).
    TabletToolTip,
    /// A tablet tool's button.
    TabletToolButton,
    /// A tablet pad's button, ring or strip: a filter may drop it, and a change to it is ignored.
    TabletPad,
    /// A scroll frame of a virtual pointer: `x` horizontal and `y` vertical in logical pixels, `source` a [`ScrollSource`] as a
    /// number, `flags` the [`scroll_flags`] bits, `steps_x` and `steps_y` the wheel steps in 1/120 of a step.
    PointerScroll,
    /// A touchpad swipe: `code` the finger count, `state` a [`GestureState`] as a number, `x`, `y` the movement since the last
    /// sample.
    GestureSwipe,
    /// A touchpad pinch: as [`GestureSwipe`](Self::GestureSwipe), and `scale` since the begin, `angle` since the last sample.
    GesturePinch,
    /// A touchpad hold: `code` the finger count, `state` a [`GestureState`] as a number.
    GestureHold,
    /// A device joined the seat: `device` its number, `name` its name, `code` its [`device_caps`] bits. A filter sees it and cannot
    /// drop or change it, nor inject one.
    DeviceAdded,
    /// The device `device` left the seat. As [`DeviceAdded`](Self::DeviceAdded), a filter cannot drop, change or inject it.
    DeviceRemoved,
}

impl InputKind {
    fn raw(self) -> u32 {
        match self {
            Self::Key => abi::INPUT_KEY,
            Self::PointerMotion => abi::INPUT_POINTER_MOTION,
            Self::PointerMotionRelative => abi::INPUT_POINTER_MOTION_RELATIVE,
            Self::PointerButton => abi::INPUT_POINTER_BUTTON,
            Self::PointerAxis => abi::INPUT_POINTER_AXIS,
            Self::Touch => abi::INPUT_TOUCH,
            Self::TabletToolIn => abi::INPUT_TABLET_TOOL_IN,
            Self::TabletToolOut => abi::INPUT_TABLET_TOOL_OUT,
            Self::TabletToolMotion => abi::INPUT_TABLET_TOOL_MOTION,
            Self::TabletToolTip => abi::INPUT_TABLET_TOOL_TIP,
            Self::TabletToolButton => abi::INPUT_TABLET_TOOL_BUTTON,
            Self::TabletPad => abi::INPUT_TABLET_PAD,
            Self::PointerScroll => abi::INPUT_POINTER_SCROLL,
            Self::GestureSwipe => abi::INPUT_GESTURE_SWIPE,
            Self::GesturePinch => abi::INPUT_GESTURE_PINCH,
            Self::GestureHold => abi::INPUT_GESTURE_HOLD,
            Self::DeviceAdded => abi::INPUT_DEVICE_ADDED,
            Self::DeviceRemoved => abi::INPUT_DEVICE_REMOVED,
        }
    }

    fn from_raw(raw: u32) -> Option<Self> {
        Some(match raw {
            abi::INPUT_KEY => Self::Key,
            abi::INPUT_POINTER_MOTION => Self::PointerMotion,
            abi::INPUT_POINTER_MOTION_RELATIVE => Self::PointerMotionRelative,
            abi::INPUT_POINTER_BUTTON => Self::PointerButton,
            abi::INPUT_POINTER_AXIS => Self::PointerAxis,
            abi::INPUT_TOUCH => Self::Touch,
            abi::INPUT_TABLET_TOOL_IN => Self::TabletToolIn,
            abi::INPUT_TABLET_TOOL_OUT => Self::TabletToolOut,
            abi::INPUT_TABLET_TOOL_MOTION => Self::TabletToolMotion,
            abi::INPUT_TABLET_TOOL_TIP => Self::TabletToolTip,
            abi::INPUT_TABLET_TOOL_BUTTON => Self::TabletToolButton,
            abi::INPUT_TABLET_PAD => Self::TabletPad,
            abi::INPUT_POINTER_SCROLL => Self::PointerScroll,
            abi::INPUT_GESTURE_SWIPE => Self::GestureSwipe,
            abi::INPUT_GESTURE_PINCH => Self::GesturePinch,
            abi::INPUT_GESTURE_HOLD => Self::GestureHold,
            abi::INPUT_DEVICE_ADDED => Self::DeviceAdded,
            abi::INPUT_DEVICE_REMOVED => Self::DeviceRemoved,
            _ => return None,
        })
    }
}

/// A touch point's phase, as [`InputEvent::state`] of an [`InputKind::Touch`] numbers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchState {
    /// The point went down.
    Down = abi::TOUCH_DOWN as isize,
    /// The point moved.
    Motion = abi::TOUCH_MOTION as isize,
    /// The point lifted.
    Up = abi::TOUCH_UP as isize,
    /// The gesture was cancelled.
    Cancel = abi::TOUCH_CANCEL as isize,
}

/// A touchpad gesture's phase, as [`InputEvent::state`] of a gesture numbers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GestureState {
    /// The gesture was recognised.
    Begin = abi::GESTURE_BEGIN as isize,
    /// The fingers moved.
    Update = abi::GESTURE_UPDATE as isize,
    /// The gesture ended.
    End = abi::GESTURE_END as isize,
    /// The gesture was cancelled.
    Cancel = abi::GESTURE_CANCEL as isize,
}

/// What produced a scroll frame, as [`InputEvent::source`] numbers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollSource {
    /// A wheel.
    Wheel = abi::SCROLL_SOURCE_WHEEL as isize,
    /// Fingers on a touchpad.
    Finger = abi::SCROLL_SOURCE_FINGER as isize,
    /// A continuous device, such as a trackpoint.
    Continuous = abi::SCROLL_SOURCE_CONTINUOUS as isize,
    /// A wheel tilted sideways.
    WheelTilt = abi::SCROLL_SOURCE_WHEEL_TILT as isize,
}

/// The bits of [`InputEvent::flags`] of a scroll frame.
pub mod scroll_flags {
    use gnoblin_core_abi as abi;

    /// The frame has a horizontal axis (`x`).
    pub const HORIZONTAL: u32 = abi::SCROLL_HORIZONTAL;
    /// The frame has a vertical axis (`y`).
    pub const VERTICAL: u32 = abi::SCROLL_VERTICAL;
    /// The horizontal axis stopped: a finger lifted, and a client ends its kinetic scroll.
    pub const STOP_HORIZONTAL: u32 = abi::SCROLL_STOP_HORIZONTAL;
    /// The vertical axis stopped.
    pub const STOP_VERTICAL: u32 = abi::SCROLL_STOP_VERTICAL;
    /// `steps_x` counts the horizontal wheel steps.
    pub const STEPS_HORIZONTAL: u32 = abi::SCROLL_STEPS_HORIZONTAL;
    /// `steps_y` counts the vertical wheel steps.
    pub const STEPS_VERTICAL: u32 = abi::SCROLL_STEPS_VERTICAL;
}

/// The bits of [`InputEvent::flags`] of a key, which the compositor sets. A change is ignored.
pub mod key_flags {
    use gnoblin_core_abi as abi;

    /// The window with the keyboard holds an active shortcuts inhibitor (`zwp_keyboard_shortcuts_inhibitor_v1`), as a remote
    /// desktop or a virtual machine's viewer does while it grabs the keyboard: the session's shortcuts are off and the key goes to
    /// that window. A filter that reads keys as a shortcut of its own (a tap of Super) leaves such a key alone; a filter that remaps
    /// keys (Caps Lock to Escape) goes on as before. Never set on a core too old to tell it.
    pub const SHORTCUTS_INHIBITED: u32 = abi::KEY_SHORTCUTS_INHIBITED;
}

/// The bits of [`InputEvent::code`] of a device joining the seat: what it can do.
pub mod device_caps {
    use gnoblin_core_abi as abi;

    /// Keys.
    pub const KEYBOARD: u32 = abi::DEVICE_CAP_KEYBOARD;
    /// A pointer.
    pub const POINTER: u32 = abi::DEVICE_CAP_POINTER;
    /// Touch points.
    pub const TOUCH: u32 = abi::DEVICE_CAP_TOUCH;
    /// Touchpad gestures.
    pub const GESTURE: u32 = abi::DEVICE_CAP_GESTURE;
    /// A drawing tablet's tool.
    pub const TABLET_TOOL: u32 = abi::DEVICE_CAP_TABLET_TOOL;
    /// A drawing tablet's pad.
    pub const TABLET_PAD: u32 = abi::DEVICE_CAP_TABLET_PAD;
    /// A switch, such as a laptop lid.
    pub const SWITCH: u32 = abi::DEVICE_CAP_SWITCH;
}

/// One input event, as a filter sees it and may change it. Which fields mean something depends on [`kind`](Self::kind). `'a` is the
/// filter's call: a device's name is lent for it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InputEvent<'a> {
    /// What the event is. A filter that changes it turns the event into another (a key into a button, say).
    pub kind: InputKind,
    /// The device's number; zero for virtual input.
    pub device: u64,
    /// The output a position is on, by the backend's number.
    pub output: u64,
    /// When the compositor took the event, in microseconds of `CLOCK_MONOTONIC`. A change is ignored.
    pub time_us: u64,
    /// The key or button code, the touch slot, the tablet's button, ring or strip, a gesture's finger count, or a joining device's
    /// [`device_caps`].
    pub code: u32,
    /// 1 pressed and 0 released, a tip's 1 down and 0 up, a [`TouchState`] or a [`GestureState`].
    pub state: u32,
    /// The position, the motion, the horizontal scroll or a gesture's horizontal movement.
    pub x: f64,
    /// The position, the motion, the vertical scroll or a gesture's vertical movement.
    pub y: f64,
    /// A tablet tool's pressure, 0 to 1; NaN when it reports none.
    pub pressure: f64,
    /// A tablet tool's serial. A change is ignored.
    pub tool: u64,
    /// A scroll frame's [`ScrollSource`].
    pub source: u32,
    /// A scroll frame's [`scroll_flags`], or a key's [`key_flags`].
    pub flags: u32,
    /// A scroll frame's horizontal wheel steps, in 1/120 of a step.
    pub steps_x: i32,
    /// A scroll frame's vertical wheel steps, in 1/120 of a step.
    pub steps_y: i32,
    /// A pinch's scale since the gesture began; 1 otherwise.
    pub scale: f64,
    /// A pinch's rotation since the last sample, in radians, clockwise positive.
    pub angle: f64,
    /// A joining device's name; empty otherwise. A change is ignored.
    pub name: &'a str,
    /// A key's symbol (an XKB keysym) on the first level of the seat's active layout: what the keymap makes the key with no
    /// modifier held (`0xffeb` `Super_L`, `0xffe9` `Alt_L`, `0x61` `a`). It follows the keymap, so an XKB option that moves a
    /// modifier (`caps:super`, `altwin:swap_alt_win`) or a virtual keyboard's own keymap changes the symbol of a [`code`](Self::code):
    /// know a key by this, not by its code. Zero for a code the keymap has no symbol for, for every other kind, and on a core too
    /// old to tell it. A change is ignored.
    pub keysym: u32,
}

impl InputEvent<'static> {
    /// A key `code` (evdev) pressed or released on the virtual device: what a filter injects.
    #[must_use]
    pub fn key(code: u32, pressed: bool) -> Self {
        Self {
            code,
            state: u32::from(pressed),
            ..Self::blank(InputKind::Key)
        }
    }

    /// A pointer button `code` (evdev) pressed or released on the virtual device.
    #[must_use]
    pub fn button(code: u32, pressed: bool) -> Self {
        Self {
            code,
            state: u32::from(pressed),
            ..Self::blank(InputKind::PointerButton)
        }
    }

    /// A relative pointer motion by `dx`, `dy` logical pixels on the virtual device.
    #[must_use]
    pub fn motion_relative(dx: f64, dy: f64) -> Self {
        Self {
            x: dx,
            y: dy,
            ..Self::blank(InputKind::PointerMotionRelative)
        }
    }

    /// A scroll by `horizontal`, `vertical` in 1/120 of a wheel step on the virtual device.
    #[must_use]
    pub fn axis(horizontal: f64, vertical: f64) -> Self {
        Self {
            x: horizontal,
            y: vertical,
            ..Self::blank(InputKind::PointerAxis)
        }
    }

    /// A scroll frame of `source` by `dx`, `dy` logical pixels: an axis with a distance of zero is left out, and `stop` stops both
    /// axes (a finger lifted).
    #[must_use]
    pub fn scroll(source: ScrollSource, dx: f64, dy: f64, stop: bool) -> Self {
        let mut flags = 0;
        if dx != 0.0 || stop {
            flags |= scroll_flags::HORIZONTAL;
        }
        if dy != 0.0 || stop {
            flags |= scroll_flags::VERTICAL;
        }
        if stop {
            flags |= scroll_flags::STOP_HORIZONTAL | scroll_flags::STOP_VERTICAL;
        }
        Self {
            x: dx,
            y: dy,
            source: source as u32,
            flags,
            ..Self::blank(InputKind::PointerScroll)
        }
    }

    /// A touchpad gesture sample of `kind` ([`InputKind::GestureSwipe`], [`InputKind::GesturePinch`] or
    /// [`InputKind::GestureHold`]) with `fingers` fingers, in the phase `state`, moved by `dx`, `dy`.
    #[must_use]
    pub fn gesture(kind: InputKind, state: GestureState, fingers: u32, dx: f64, dy: f64) -> Self {
        Self {
            code: fingers,
            state: state as u32,
            x: dx,
            y: dy,
            ..Self::blank(kind)
        }
    }

    fn blank(kind: InputKind) -> Self {
        Self {
            kind,
            device: 0,
            output: 0,
            time_us: 0,
            code: 0,
            state: 0,
            x: 0.0,
            y: 0.0,
            pressure: f64::NAN,
            tool: 0,
            source: 0,
            flags: 0,
            steps_x: 0,
            steps_y: 0,
            scale: 1.0,
            angle: 0.0,
            name: "",
            keysym: 0,
        }
    }
}

impl<'a> InputEvent<'a> {
    /// Whether a key or button is pressed, or a tablet tip down.
    #[must_use]
    pub fn pressed(&self) -> bool {
        self.state == 1
    }

    /// The event the core lent, with the device's name it lends for the call.
    ///
    /// # Safety
    ///
    /// A non-null `raw.name.ptr` points at `raw.name.len` bytes readable for `'a`.
    unsafe fn from_raw(raw: &GnoblinInputEvent) -> Option<Self> {
        let name = if raw.name.ptr.is_null() || raw.name.len == 0 {
            ""
        } else {
            // SAFETY: the caller's contract.
            std::str::from_utf8(unsafe { std::slice::from_raw_parts(raw.name.ptr, raw.name.len) }).unwrap_or("")
        };
        Some(Self {
            kind: InputKind::from_raw(raw.kind)?,
            device: raw.device,
            output: raw.output,
            time_us: raw.time_us,
            code: raw.code,
            state: raw.state,
            x: raw.x,
            y: raw.y,
            pressure: raw.pressure,
            tool: raw.tool,
            source: raw.source,
            flags: raw.flags,
            steps_x: raw.steps_x,
            steps_y: raw.steps_y,
            scale: raw.scale,
            angle: raw.angle,
            name,
            keysym: raw.keysym,
        })
    }

    fn raw(&self) -> GnoblinInputEvent {
        GnoblinInputEvent {
            size: size_of::<GnoblinInputEvent>() as u32,
            kind: self.kind.raw(),
            device: self.device,
            output: self.output,
            time_us: self.time_us,
            code: self.code,
            state: self.state,
            x: self.x,
            y: self.y,
            pressure: self.pressure,
            tool: self.tool,
            source: self.source,
            flags: self.flags,
            steps_x: self.steps_x,
            steps_y: self.steps_y,
            scale: self.scale,
            angle: self.angle,
            name: GnoblinStr::borrowed(self.name),
            keysym: self.keysym,
        }
    }
}

/// What a filter does with the event it was given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The event, as the filter left it, goes on to the next filter and then to the compositor.
    Pass,
    /// The event is dropped: no later filter sees it and nothing receives it.
    Drop,
}

/// Where a filter injects events: each is routed right after the event being filtered, whatever the verdict, and meets no filter.
pub struct Injector<'a> {
    sink: &'a GnoblinInputSink,
}

impl Injector<'_> {
    /// Injects `event`: a key, a pointer event, a scroll frame, a touch point or a touchpad gesture sample (a tablet event or a device
    /// joining or leaving cannot be made up).
    ///
    /// # Errors
    ///
    /// The compositor cannot route `event`: a tablet or device kind, a key or button `state` that is not 0 or 1, or a gesture or touch
    /// `state`, scroll source or finger count out of range.
    pub fn inject(&mut self, event: InputEvent<'_>) -> Result<()> {
        let raw = event.raw();
        // SAFETY: the sink is the core's, valid for the hook's call, which this borrow cannot outlive; `raw` is a live local.
        let rc = unsafe { (self.sink.push)(self.sink.sink, &raw const raw) };
        if rc == abi::E_OK {
            Ok(())
        } else {
            Err(CoreError::new(
                ErrorKind::Failed,
                last_text_or("the event cannot be injected"),
            ))
        }
    }
}

/// A hit test's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    /// No answer: the next hit test, then the compositor's own pick, decides.
    Default,
    /// This node takes the pointer: a window node, or a node of the plugin's tree.
    Node(NodeId),
    /// Nothing takes the pointer at the point.
    Nothing,
}

/// When a frame hook runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FramePhase {
    /// Before the compositor composes a frame of the output.
    BeforeCompose,
    /// After a frame of the output was presented.
    Presented,
}

/// One frame of one output. With [`FramePhase::Presented`] the timing is this frame's; with [`FramePhase::BeforeCompose`] it is the
/// last presented frame's (zero before the first), `time_ns` is now and `writer` sets node values for the frame.
#[derive(Clone, Copy, Debug)]
pub struct FrameInfo<'a> {
    /// When the hook runs.
    pub phase: FramePhase,
    /// The output, by the backend's number.
    pub output: u64,
    /// The output's connector name (`DP-2`).
    pub name: &'a str,
    /// Frames presented on the output since it appeared, from 1.
    pub sequence: u64,
    /// `CLOCK_MONOTONIC` nanoseconds: now, or when the frame reached the screen.
    pub time_ns: u64,
    /// The refresh period in nanoseconds, zero when the mode does not say.
    pub refresh_ns: u64,
    /// Nanoseconds since the presentation before, zero for the first.
    pub interval_ns: u64,
    /// Nanoseconds the backend took to render the frame (the compositor's own work and the renderer's submission),
    /// the draw time the screen node's `frame_*` figures count.
    pub draw_ns: u64,
    /// Whether the frame missed a refresh: it reached the screen more than one and a half refresh periods after the
    /// frame before although its draw began within one refresh period of that frame's presentation, so the output was
    /// drawing all along and the display showed the frame before twice. Never for an output's first frame or while
    /// `refresh_ns` is zero.
    pub missed: bool,
    /// With [`FramePhase::BeforeCompose`]: where the hook reads nodes and sets their values for the frame about to be composed.
    /// `None` with [`FramePhase::Presented`], and on a core built before frame hooks could write.
    pub writer: Option<FrameWriter<'a>>,
}

/// Where a frame hook reads where nodes are and sets their `mesh` for the frame about to be composed, as a compositor's own
/// effect does: no transaction, no reply, no turn of the plugin thread, and no frame of lag.
///
/// A value set here is the compositor's, not the tree's. The frame composed next draws it, and so does each later frame of
/// the output whose hooks set it again; the first frame whose hooks do not set it draws the tree's value again. Your tree
/// keeps the value a transaction last set, as it keeps the target of an animated write. So to animate a node, set its value
/// in every frame until the animation ends, then stop: nothing is left to clean up, and a hook that stops with its plugin
/// leaves the node as the tree has it.
///
/// A write is checked as a transaction's `set` of the same value is and fails at once with the reason; the hook's writes are
/// applied when it returns, and those of a hook that panicked are dropped.
#[derive(Clone, Copy)]
pub struct FrameWriter<'a> {
    raw: &'a GnoblinFrameWriter,
}

impl core::fmt::Debug for FrameWriter<'_> {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.debug_struct("FrameWriter").finish_non_exhaustive()
    }
}

impl FrameWriter<'_> {
    /// Sets `node`'s `mesh` for this frame: the property's list, `[columns, rows, dx, dy, ...]`, or an empty list to draw the node
    /// flat. A later write to the same node in the frame wins.
    ///
    /// # Errors
    ///
    /// The compositor does not hold `node` (`NoSuchNode`), its class has no `mesh` or a read-only one, the frame already took
    /// 4096 writes, or `mesh` is not a mesh (the error says why). The write changed nothing.
    pub fn set_mesh(&self, node: NodeId, mesh: &[f64]) -> Result<()> {
        // SAFETY: the writer is the core's, valid for the hook's call, which this borrow cannot outlive; `mesh` is borrowed for it.
        let rc = unsafe { (self.raw.set_mesh)(self.raw.writer, node.0, mesh.as_ptr(), mesh.len()) };
        if rc == abi::E_OK {
            return Ok(());
        }
        Err(CoreError::new(
            ErrorKind::from_code(rc),
            last_text_or("the mesh cannot be set"),
        ))
    }

    /// `node`'s `x`, `y`, `width` and `height` as the frame about to be composed draws them: after this frame's transactions, part
    /// way through an animated move or resize. Your tree has them a frame later, after the frame is published.
    ///
    /// # Errors
    ///
    /// The compositor does not hold `node` (`NoSuchNode`).
    pub fn rect(&self, node: NodeId) -> Result<Rect> {
        let mut out = GnoblinFrameRect {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        };
        // SAFETY: as `set_mesh`; `out` is a live local.
        let rc = unsafe { (self.raw.rect)(self.raw.writer, node.0, &raw mut out) };
        if rc != abi::E_OK {
            return Err(CoreError::new(
                ErrorKind::NoSuchNode,
                last_text_or("the node is not in the tree"),
            ));
        }
        Ok(Rect {
            x: out.x,
            y: out.y,
            width: out.width,
            height: out.height,
        })
    }
}

/// What a protocol message is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtocolEvent {
    /// A client bound the global; the message's object is the new one.
    Bind,
    /// A client sent a request.
    Request,
    /// The object was destroyed; its handle is stale from now on.
    Destroyed,
}

/// One argument of a request.
#[derive(Clone, Copy, Debug)]
pub enum Arg<'a> {
    /// `int`.
    Int(i32),
    /// `uint`.
    Uint(u32),
    /// `fixed`.
    Fixed(f64),
    /// `string`, or `None` for a null one. The client's bytes.
    Str(Option<&'a [u8]>),
    /// `object`: its handle (zero for null, or for an object of no protocol of the plugin's), protocol id and interface.
    Object {
        /// The handle [`ProtocolSender::send`] takes.
        handle: u64,
        /// The protocol id.
        id: u32,
        /// The interface.
        interface: &'a str,
    },
    /// `new_id`: the object the request made, as [`Arg::Object`].
    NewId {
        /// The handle [`ProtocolSender::send`] takes.
        handle: u64,
        /// The protocol id.
        id: u32,
        /// The interface.
        interface: &'a str,
    },
    /// `object` of the compositor's own `wl_surface`, `xdg_toplevel`, `wl_output` or `wl_seat`: the tree node it is (the window's
    /// node for its surface or toplevel, the screen node of an output, the seat node), [`NodeId::NIL`] for null or an object that is
    /// no node, and its protocol id and interface.
    Node {
        /// The node.
        node: NodeId,
        /// The protocol id.
        id: u32,
        /// The interface.
        interface: &'a str,
    },
    /// `array`.
    Array(&'a [u8]),
    /// `fd`, lent for the call: duplicate it to keep it.
    Fd(RawFd),
}

/// One message of a protocol the plugin serves.
#[derive(Clone, Debug)]
pub struct ProtocolMessage<'a> {
    /// What happened.
    pub kind: ProtocolEvent,
    /// The client, by a number the compositor gives it while it holds objects of the plugin's protocols.
    pub client: u64,
    /// The object's handle.
    pub object: u64,
    /// The object's interface.
    pub interface: &'a str,
    /// The object's protocol id.
    pub protocol_id: u32,
    /// The version the client bound.
    pub version: u32,
    /// The request's opcode.
    pub opcode: u32,
    /// The request's name, as the XML names it.
    pub request: &'a str,
    /// The request's arguments.
    pub args: Vec<Arg<'a>>,
}

/// One argument of an event the plugin sends.
#[derive(Clone, Copy, Debug)]
pub enum EventArg<'a> {
    /// `int`.
    Int(i32),
    /// `uint`.
    Uint(u32),
    /// `fixed`.
    Fixed(f64),
    /// `string`, or `None` for a null one.
    Str(Option<&'a str>),
    /// `object`: a handle of the same client's object of one of the plugin's protocols, or zero for null.
    Object(u64),
    /// `object` of the compositor's own `wl_surface`, `xdg_toplevel`, `wl_output` or `wl_seat`, as the XML types the argument: the
    /// tree node whose object the receiving client holds is sent ([`NodeId::NIL`] for null). An event naming a node the client
    /// has no such object of is not sent, and the compositor's log says why.
    Node(NodeId),
    /// `new_id`: an object [`ProtocolSender::create`] made for this event.
    NewId(u64),
    /// `array`.
    Array(&'a [u8]),
    /// `fd`: the compositor sends a duplicate.
    Fd(BorrowedFd<'a>),
}

/// Sends events and protocol errors on objects of the protocols the plugin serves. `Send`, `Sync` and `Copy`: call it from the
/// protocol's handler (the event goes out when the handler returns) or from any other thread (it goes out on the compositor's
/// next turn).
#[derive(Clone, Copy)]
pub struct ProtocolSender {
    api: &'static GnoblinApi,
    ctx: GnoblinCtx,
}

impl std::fmt::Debug for ProtocolSender {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProtocolSender")
            .field("ctx", &self.ctx)
            .finish()
    }
}

/// The bytes of `bytes` as the ABI's string.
fn borrowed(bytes: &[u8]) -> GnoblinStr {
    GnoblinStr {
        ptr: bytes.as_ptr(),
        len: bytes.len(),
    }
}

impl ProtocolSender {
    /// Sends the event `opcode` (its position among the interface's events in the XML) on `object` with `args`.
    ///
    /// # Errors
    ///
    /// The object is gone, belongs to another plugin, or the event or its arguments do not fit the interface; the error says which.
    pub fn send(&self, object: u64, opcode: u32, args: &[EventArg<'_>]) -> Result<()> {
        let raw: Vec<GnoblinProtocolArg> = args
            .iter()
            .map(|arg| {
                let mut out = GnoblinProtocolArg {
                    kind: 0,
                    fd: -1,
                    integer: 0,
                    object: 0,
                    number: 0.0,
                    bytes: GnoblinStr::EMPTY,
                };
                match *arg {
                    EventArg::Int(value) => (out.kind, out.integer) = (abi::ARG_INT, i64::from(value)),
                    EventArg::Uint(value) => (out.kind, out.integer) = (abi::ARG_UINT, i64::from(value)),
                    EventArg::Fixed(value) => (out.kind, out.number) = (abi::ARG_FIXED, value),
                    EventArg::Str(text) => {
                        out.kind = abi::ARG_STRING;
                        out.bytes = text.map_or(GnoblinStr::EMPTY, |text| borrowed(text.as_bytes()));
                    }
                    EventArg::Object(handle) => (out.kind, out.object) = (abi::ARG_OBJECT, handle),
                    EventArg::Node(node) => (out.kind, out.object) = (abi::ARG_NODE, node.0),
                    EventArg::NewId(handle) => (out.kind, out.object) = (abi::ARG_NEW_ID, handle),
                    EventArg::Array(bytes) => (out.kind, out.bytes) = (abi::ARG_ARRAY, borrowed(bytes)),
                    EventArg::Fd(fd) => (out.kind, out.fd) = (abi::ARG_FD, fd.as_raw_fd()),
                }
                out
            })
            .collect();
        // SAFETY: `raw` and what it borrows from `args` live for the call; `protocol_send` copies what it keeps.
        let rc = unsafe { (self.api.protocol_send)(self.ctx, object, opcode, raw.as_ptr(), raw.len()) };
        checked(rc, "the event was not sent")
    }

    /// Makes an object of the interface `interface` of the protocol `parent` belongs to, for `parent`'s client, to be sent as the
    /// [`EventArg::NewId`] of an event, and returns its handle. The object exists for the client once that event is sent; until then
    /// no event may be sent on it or name it.
    ///
    /// # Errors
    ///
    /// The installed core predates it (`Unsupported`), `parent` is gone or belongs to another plugin, or the protocol has no such
    /// interface; the error says which.
    pub fn create(&self, parent: u64, interface: &str) -> Result<u64> {
        if !abi::table_has(
            self.api.size,
            core::mem::offset_of!(GnoblinApi, protocol_create) + size_of::<usize>(),
        ) {
            return Err(CoreError::new(
                ErrorKind::Unsupported,
                "cannot make an object for an event: the installed core was built before protocol_create",
            ));
        }
        let mut handle = 0;
        // SAFETY: `interface` is borrowed for the call and `handle` is a live local.
        let rc =
            unsafe { (self.api.protocol_create)(self.ctx, parent, GnoblinStr::borrowed(interface), &raw mut handle) };
        checked(rc, "the object was not made")?;
        Ok(handle)
    }

    /// Posts the protocol error `code` with `message` on `object`, which disconnects its client.
    ///
    /// # Errors
    ///
    /// As [`send`](Self::send).
    pub fn post_error(&self, object: u64, code: u32, message: &str) -> Result<()> {
        // SAFETY: `message` is borrowed for the call.
        let rc = unsafe { (self.api.protocol_post_error)(self.ctx, object, code, GnoblinStr::borrowed(message)) };
        checked(rc, "the error was not posted")
    }
}

fn checked(rc: i32, fallback: &str) -> Result<()> {
    if rc == abi::E_OK {
        Ok(())
    } else {
        let kind = CoreError::from_code(rc).kind();
        Err(CoreError::new(kind, last_text_or(fallback)))
    }
}

// ---- trampolines --------------------------------------------------------------------------------------------------------------

unsafe extern "C" fn input_tramp<F>(
    user: *mut c_void,
    event: *mut GnoblinInputEvent,
    inject: *const GnoblinInputSink,
) -> i32
where
    F: Fn(&mut InputEvent<'_>, &mut Injector<'_>) -> Verdict + Send + Sync + 'static,
{
    // SAFETY: `user` is the `Box<F>` leaked by `input_filter`; the core keeps it alive until `drop_slot` and calls this on the
    // compositor thread only, never twice at once.
    let f = unsafe { &*user.cast::<F>() };
    // SAFETY: the core passes pointers valid until this returns.
    let (false, Some(sink)) = (event.is_null(), unsafe { inject.as_ref() }) else {
        return abi::HOOK_PASS;
    };
    // A core older than this SDK hands a shorter event: only the bytes its `size` covers are read and written back, and the fields
    // past them read as a blank event's (a keysym of zero).
    // SAFETY: `event` starts with its `size` and is readable for that many bytes.
    let given = (unsafe { event.cast::<u32>().read() } as usize).min(size_of::<GnoblinInputEvent>());
    let mut raw = InputEvent::blank(InputKind::Key).raw();
    // SAFETY: `given` bytes are readable at `event` and fit in `raw`, whose layout is the current one.
    unsafe { core::ptr::copy_nonoverlapping(event.cast::<u8>(), (&raw mut raw).cast::<u8>(), given) };
    // SAFETY: the core lends the device's name for the call, which `view` does not outlive.
    let Some(mut view) = (unsafe { InputEvent::from_raw(&raw) }) else {
        return abi::HOOK_PASS;
    };
    let mut injector = Injector { sink };
    match catch_unwind(AssertUnwindSafe(|| f(&mut view, &mut injector))) {
        Ok(Verdict::Pass) => {
            let mut out = view.raw();
            (out.size, out.name) = (raw.size, raw.name);
            // SAFETY: `event` is the core's, writable for the `given` bytes its `size` covers, for the call.
            unsafe { core::ptr::copy_nonoverlapping((&raw const out).cast::<u8>(), event.cast::<u8>(), given) };
            abi::HOOK_PASS
        }
        Ok(Verdict::Drop) => abi::HOOK_DROP,
        Err(_) => abi::E_PANIC,
    }
}

unsafe extern "C" fn hit_tramp<F>(user: *mut c_void, query: *const GnoblinHitQuery, out: *mut GnoblinNode) -> i32
where
    F: Fn(f64, f64) -> Hit + Send + Sync + 'static,
{
    // SAFETY: as `input_tramp`, for `hit_test`'s box.
    let f = unsafe { &*user.cast::<F>() };
    // SAFETY: the core passes pointers valid until this returns.
    let (Some(query), false) = (unsafe { query.as_ref() }, out.is_null()) else {
        return abi::HIT_DEFAULT;
    };
    match catch_unwind(AssertUnwindSafe(|| f(query.x, query.y))) {
        Ok(Hit::Node(node)) => {
            // SAFETY: `out` is the core's, writable for the call.
            unsafe { *out = node.0 };
            abi::HIT_NODE
        }
        Ok(Hit::Nothing) => abi::HIT_NOTHING,
        Ok(Hit::Default) => abi::HIT_DEFAULT,
        Err(_) => abi::E_PANIC,
    }
}

unsafe extern "C" fn frame_tramp<F>(user: *mut c_void, frame: *const GnoblinFrameInfo) -> i32
where
    F: Fn(&FrameInfo<'_>) -> bool + Send + Sync + 'static,
{
    // SAFETY: as `input_tramp`, for `frame_hook`'s box.
    let f = unsafe { &*user.cast::<F>() };
    if frame.is_null() {
        return 0;
    }
    // A core older than this SDK hands a shorter struct: only the bytes its `size` covers are read, and the fields past them read
    // as zero (no writer).
    // SAFETY: `frame` starts with its `size` and is readable for that many bytes, until this returns.
    let given = (unsafe { frame.cast::<u32>().read() } as usize).min(size_of::<GnoblinFrameInfo>());
    // SAFETY: every field of `GnoblinFrameInfo` is an integer, a borrowed string or a pointer, for which zero bytes are valid.
    let mut copy: GnoblinFrameInfo = unsafe { core::mem::zeroed() };
    // SAFETY: `given` bytes are readable at `frame` and fit in `copy`, whose layout is the current one.
    unsafe { core::ptr::copy_nonoverlapping(frame.cast::<u8>(), (&raw mut copy).cast::<u8>(), given) };
    let frame = &copy;
    let name = copy_str(&frame.name);
    // SAFETY: the core's writer is valid until the hook returns, which `info` does not outlive.
    let writer = unsafe { frame.writer.as_ref() }.map(|raw| FrameWriter { raw });
    let info = FrameInfo {
        phase: if frame.phase == abi::FRAME_PRESENTED {
            FramePhase::Presented
        } else {
            FramePhase::BeforeCompose
        },
        output: frame.output,
        name: &name,
        sequence: frame.sequence,
        time_ns: frame.time_ns,
        refresh_ns: frame.refresh_ns,
        interval_ns: frame.interval_ns,
        draw_ns: frame.draw_ns,
        missed: frame.missed != 0,
        writer,
    };
    match catch_unwind(AssertUnwindSafe(|| f(&info))) {
        Ok(true) => abi::FRAME_REDRAW,
        Ok(false) => 0,
        Err(_) => abi::E_PANIC,
    }
}

/// A borrowed string of the core as text; invalid UTF-8 (which the core never sends for names) reads as empty.
fn text_of(raw: &GnoblinStr) -> &str {
    if raw.ptr.is_null() || raw.len == 0 {
        return "";
    }
    // SAFETY: the core lends `len` bytes at `ptr` for the call.
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(raw.ptr, raw.len) }).unwrap_or("")
}

/// Bytes the core lent for the call.
fn bytes_of(raw: &GnoblinStr) -> &[u8] {
    if raw.ptr.is_null() || raw.len == 0 {
        return &[];
    }
    // SAFETY: the core lends `len` bytes at `ptr` for the call.
    unsafe { std::slice::from_raw_parts(raw.ptr, raw.len) }
}

/// A protocol handler and the sender it is given.
struct ProtocolSlot<F> {
    f: F,
    sender: ProtocolSender,
}

unsafe extern "C" fn protocol_tramp<F>(user: *mut c_void, message: *const GnoblinProtocolMessage) -> i32
where
    F: Fn(&ProtocolSender, &ProtocolMessage<'_>) + Send + Sync + 'static,
{
    // SAFETY: as `input_tramp`, for `serve_protocol`'s box.
    let slot = unsafe { &*user.cast::<ProtocolSlot<F>>() };
    // SAFETY: the core passes a pointer valid until this returns.
    let Some(raw) = (unsafe { message.as_ref() }) else {
        return abi::E_ERR;
    };
    let given: &[GnoblinProtocolArg] = if raw.n_args == 0 || raw.args.is_null() {
        &[]
    } else {
        // SAFETY: the core lends `n_args` arguments at `args` for the call.
        unsafe { std::slice::from_raw_parts(raw.args, raw.n_args) }
    };
    let args = given
        .iter()
        .map(|arg| match arg.kind {
            abi::ARG_INT => Arg::Int(i32::try_from(arg.integer).unwrap_or_default()),
            abi::ARG_UINT => Arg::Uint(u32::try_from(arg.integer).unwrap_or_default()),
            abi::ARG_FIXED => Arg::Fixed(arg.number),
            abi::ARG_STRING => Arg::Str((!arg.bytes.ptr.is_null()).then(|| bytes_of(&arg.bytes))),
            abi::ARG_NEW_ID => Arg::NewId {
                handle: arg.object,
                id: u32::try_from(arg.integer).unwrap_or_default(),
                interface: text_of(&arg.bytes),
            },
            abi::ARG_NODE => Arg::Node {
                node: NodeId(arg.object),
                id: u32::try_from(arg.integer).unwrap_or_default(),
                interface: text_of(&arg.bytes),
            },
            abi::ARG_ARRAY => Arg::Array(bytes_of(&arg.bytes)),
            abi::ARG_FD => Arg::Fd(arg.fd),
            _ => Arg::Object {
                handle: arg.object,
                id: u32::try_from(arg.integer).unwrap_or_default(),
                interface: text_of(&arg.bytes),
            },
        })
        .collect();
    let view = ProtocolMessage {
        kind: match raw.kind {
            abi::PROTOCOL_BIND => ProtocolEvent::Bind,
            abi::PROTOCOL_DESTROYED => ProtocolEvent::Destroyed,
            _ => ProtocolEvent::Request,
        },
        client: raw.client,
        object: raw.object,
        interface: text_of(&raw.interface),
        protocol_id: raw.protocol_id,
        version: raw.version,
        opcode: raw.opcode,
        request: text_of(&raw.request),
        args,
    };
    match catch_unwind(AssertUnwindSafe(|| (slot.f)(&slot.sender, &view))) {
        Ok(()) => abi::E_OK,
        Err(_) => abi::E_PANIC,
    }
}

impl Host {
    /// Whether the installed core has the table function whose field ends at `end`, or the `Unsupported` error naming `what`.
    fn has_hooks(&self, end: usize, what: &str) -> Result<()> {
        if abi::table_has(self.api().size, end) {
            Ok(())
        } else {
            Err(CoreError::new(
                ErrorKind::Unsupported,
                format!("cannot {what}: the installed core was built before plugin hooks"),
            ))
        }
    }

    /// Registers an input filter: `f` runs on the compositor thread for every keyboard, pointer, touch, touchpad gesture and tablet
    /// event, every scroll frame of a virtual pointer and every device joining or leaving the seat, before the compositor routes it
    /// (before the lock screen, grabs, shortcuts and clients, so it sees a password's keys too). It may change the event, drop it
    /// ([`Verdict::Drop`]) or inject others; a device joining or leaving is routed as it came whatever the filter does. Filters run
    /// in ascending `priority`, then in the plugins' load order.
    ///
    /// # Errors
    ///
    /// The installed core predates hooks (`Unsupported`), or the generation has retired.
    pub fn input_filter<F>(&self, priority: i32, f: F) -> Result<Subscription>
    where
        F: Fn(&mut InputEvent<'_>, &mut Injector<'_>) -> Verdict + Send + Sync + 'static,
    {
        self.has_hooks(
            core::mem::offset_of!(GnoblinApi, hook_input) + size_of::<usize>(),
            "filter input",
        )?;
        let slot = Box::into_raw(Box::new(f));
        // SAFETY: `slot` is a leaked `Box<F>`: the core hands it to `input_tramp::<F>` on the compositor thread and to `drop_slot`
        // once; when it refuses, `adopt` reclaims it.
        let reg = unsafe {
            (self.api().hook_input)(
                self.ctx(),
                priority,
                input_tramp::<F>,
                slot.cast(),
                Some(drop_slot::<F>),
            )
        };
        self.adopt(reg, slot)
    }

    /// Registers a hit test: `f(x, y)` runs on the compositor thread whenever the compositor asks what takes the pointer at a point
    /// of the layout (in logical pixels), while the session is unlocked. The first test that answers other than [`Hit::Default`]
    /// decides, in ascending `priority`, then load order. Panels and other layer surfaces above the windows are picked first.
    ///
    /// # Errors
    ///
    /// As [`input_filter`](Self::input_filter).
    pub fn hit_test<F>(&self, priority: i32, f: F) -> Result<Subscription>
    where
        F: Fn(f64, f64) -> Hit + Send + Sync + 'static,
    {
        self.has_hooks(
            core::mem::offset_of!(GnoblinApi, hook_hit_test) + size_of::<usize>(),
            "hit-test",
        )?;
        let slot = Box::into_raw(Box::new(f));
        // SAFETY: as `input_filter`.
        let reg = unsafe {
            (self.api().hook_hit_test)(self.ctx(), priority, hit_tramp::<F>, slot.cast(), Some(drop_slot::<F>))
        };
        self.adopt(reg, slot)
    }

    /// Registers a frame hook for the output named `output` (its connector name), or for every output: `f` runs on the compositor
    /// thread before each frame is composed and after each is presented. Returning `true` before a compose draws the output's next
    /// frame even when nothing on it changed, which keeps a per-frame animation running.
    ///
    /// # Errors
    ///
    /// As [`input_filter`](Self::input_filter).
    pub fn frame_hook<F>(&self, output: Option<&str>, f: F) -> Result<Subscription>
    where
        F: Fn(&FrameInfo<'_>) -> bool + Send + Sync + 'static,
    {
        self.has_hooks(
            core::mem::offset_of!(GnoblinApi, hook_frame) + size_of::<usize>(),
            "hook frames",
        )?;
        let slot = Box::into_raw(Box::new(f));
        let output = GnoblinStr::borrowed(output.unwrap_or(""));
        // SAFETY: as `input_filter`; `output` is borrowed for the call.
        let reg =
            unsafe { (self.api().hook_frame)(self.ctx(), output, frame_tramp::<F>, slot.cast(), Some(drop_slot::<F>)) };
        self.adopt(reg, slot)
    }

    /// Serves the Wayland protocol `xml` (as `wayland-scanner` reads it), advertising its interface `global` at `version` while this
    /// generation runs. `f` runs on the compositor thread for each bind, request and destroyed object, with a [`ProtocolSender`] to
    /// answer. When this generation ends (a reload, the plugin switched off), the global is removed and the objects clients hold are
    /// ended: an object whose interface has a destructor event without arguments is sent it, and a client holding any other object
    /// of the protocol is disconnected with a protocol error naming the plugin. A `new_id` that names no interface or one the XML does
    /// not declare, and a request that makes an object of its own interface, are not served.
    ///
    /// # Errors
    ///
    /// As [`input_filter`](Self::input_filter), and the XML is not a protocol the core can serve (the error says why).
    pub fn serve_protocol<F>(&self, xml: &str, global: &str, version: u32, f: F) -> Result<Subscription>
    where
        F: Fn(&ProtocolSender, &ProtocolMessage<'_>) + Send + Sync + 'static,
    {
        self.has_hooks(
            core::mem::offset_of!(GnoblinApi, protocol_post_error) + size_of::<usize>(),
            "serve a protocol",
        )?;
        let slot = Box::into_raw(Box::new(ProtocolSlot {
            f,
            sender: self.protocol_sender(),
        }));
        // SAFETY: as `input_filter`; `xml` and `global` are borrowed for the call.
        let reg = unsafe {
            (self.api().protocol_serve)(
                self.ctx(),
                GnoblinStr::borrowed(xml),
                GnoblinStr::borrowed(global),
                version,
                protocol_tramp::<F>,
                slot.cast(),
                Some(drop_slot::<ProtocolSlot<F>>),
            )
        };
        self.adopt(reg, slot)
    }

    /// The sender of this generation's protocols, to answer from another thread.
    #[must_use]
    pub fn protocol_sender(&self) -> ProtocolSender {
        ProtocolSender {
            api: self.api(),
            ctx: self.ctx(),
        }
    }
}
