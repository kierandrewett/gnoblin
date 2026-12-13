//! `hook_input`, `hook_hit_test`, `hook_frame`, `protocol_serve`, `protocol_send`, `protocol_post_error` and `protocol_create`: the
//! ABI face of the compositor's plugin hooks (`gnoblin_wayland`'s `plugin_hooks`).
//!
//! A plugin's hook is a C function and a `user` pointer. This module wraps each as the Rust trait the compositor thread calls,
//! converting the compositor's events to the ABI's structs and the plugin's answers back, and puts it in the process's one table
//! ([`table`]), which `gnoblin_main` hands the compositor. Each hook is a registration of its generation, like an export: its
//! cleanup takes the hook out of the table, waiting for a call of it that is running on the compositor thread, before the plugin's
//! `drop_user` runs on the plugin thread. A hook of a staged generation is not called until the generation takes over ([`activated`]).
//!
//! The functions that register run on the plugin thread. `protocol_send`, `protocol_post_error` and `protocol_create` run on any
//! thread: a protocol's handler calls them on the compositor thread.
#![allow(unsafe_code)]

use core::ffi::c_void;
use std::os::fd::BorrowedFd;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use gnoblin_compositor::plugin_hooks::{
    AxisSource, DeviceCaps, DeviceId, FilterContext, FrameHook, FrameInfo, FramePhase, FrameRefusal, FrameWriter, Hit,
    HitTester, HookOwner, HookedInput, InArg, InputEvent, InputFilter, NodeId, OutArg, OutputId, PluginHooks, Point,
    PointF, ProtocolError, ProtocolEvent, ProtocolHandler, ProtocolMessage, RawTouchpadKind, RawTouchpadPhase,
    RawTouchpadSample, ScrollAxis, ScrollFrame, TabletEvent, TouchPhase, Verdict,
};
use gnoblin_core_abi::{
    self as abi, GnoblinCtx, GnoblinDropFn, GnoblinFrameHookFn, GnoblinFrameInfo, GnoblinFrameRect, GnoblinFrameWriter,
    GnoblinHitQuery, GnoblinHitTestFn, GnoblinInputEvent, GnoblinInputHookFn, GnoblinInputSink, GnoblinNode,
    GnoblinProtocolArg, GnoblinProtocolFn, GnoblinProtocolMessage, GnoblinReg, GnoblinStr,
};
use gnoblin_plugin_host::generation::{CallbackOutcome, GenerationState, PluginId};
use gnoblin_plugin_host::handle::{KIND_REG, encode};

use crate::guard::set_code_error;
use crate::registry::{self, HOST, Subscription};

/// The hooks of this process.
static HOOKS: LazyLock<PluginHooks> = LazyLock::new(PluginHooks::new);

/// The plugins in load order, which orders hooks of one priority.
static ORDER: Mutex<Vec<PluginId>> = Mutex::new(Vec::new());

/// The process's table of plugin hooks: registered into by the table functions, called by the compositor thread.
#[must_use]
pub fn table() -> PluginHooks {
    HOOKS.clone()
}

/// Ranks hooks by the plugins' load order. The plugin host calls it with the order it loads them in.
pub(crate) fn set_order(order: &[PluginId]) {
    *ORDER.lock().unwrap_or_else(PoisonError::into_inner) = order.to_vec();
}

/// The generation `generation` took over: its hooks run from now on and its protocols' globals are advertised.
pub(crate) fn activated(generation: u64) {
    HOOKS.activate(generation);
}

/// The owner of a hook the generation `generation` registers: its plugin's name and place in load order, and whether it serves.
fn owner_of(ctx: GnoblinCtx, generation: u64) -> HookOwner {
    let plugin = registry::plugin_of(generation);
    let rank = plugin
        .and_then(|plugin| {
            ORDER
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .position(|ordered| *ordered == plugin)
        })
        .unwrap_or(usize::MAX);
    HookOwner {
        generation,
        plugin: plugin_name(generation),
        rank,
        active: registry::state_of(ctx) == Some(GenerationState::Active),
    }
}

/// The name of the plugin of `generation`, as `config.kdl` names it.
fn plugin_name(generation: u64) -> String {
    HOST.info(generation)
        .map(|info| info.plugin_name.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| format!("generation {generation}"))
}

/// Registers a hook `add` puts in the table as a registration of the generation `ctx`, adopting `user`. Zero, with the last error
/// set and `user` not adopted, when the context is not live or `add` refused.
fn register(
    ctx: GnoblinCtx,
    what: &str,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
    add: impl FnOnce(&HookOwner) -> Result<u64, (i32, String)>,
) -> GnoblinReg {
    let Ok(generation) = registry::check_ctx(ctx, what, true) else {
        return 0;
    };
    let owner = owner_of(ctx, generation);
    let id = match add(&owner) {
        Ok(id) => id,
        Err((code, message)) => {
            set_code_error(code, format!("{what}: {message}"));
            return 0;
        }
    };
    let subscription = Subscription {
        // The hook is a registration of the generation for its lifetime and its cleanup only: no event is for it.
        matches: Box::new(|_| false),
        call: Arc::new(|_| CallbackOutcome::Handled),
        cleanup: Some(Box::new(move || HOOKS.remove(id))),
    };
    match registry::subscribe(ctx, what, subscription, user, drop_user) {
        Ok(reg) => encode(KIND_REG, reg),
        Err(_) => {
            // The removal waits for a call that may have begun, so the caller frees `user` after nothing uses it.
            HOOKS.remove(id);
            0
        }
    }
}

// ---- input --------------------------------------------------------------------------------------------------------------

/// An empty event of the current layout.
fn blank_event() -> GnoblinInputEvent {
    GnoblinInputEvent {
        size: size_of::<GnoblinInputEvent>() as u32,
        kind: 0,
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
        name: GnoblinStr::EMPTY,
        keysym: 0,
    }
}

fn touch_state(phase: TouchPhase) -> u32 {
    match phase {
        TouchPhase::Down => abi::TOUCH_DOWN,
        TouchPhase::Motion => abi::TOUCH_MOTION,
        TouchPhase::Up => abi::TOUCH_UP,
        TouchPhase::Cancel => abi::TOUCH_CANCEL,
    }
}

fn touch_phase(state: u32) -> Option<TouchPhase> {
    match state {
        abi::TOUCH_DOWN => Some(TouchPhase::Down),
        abi::TOUCH_MOTION => Some(TouchPhase::Motion),
        abi::TOUCH_UP => Some(TouchPhase::Up),
        abi::TOUCH_CANCEL => Some(TouchPhase::Cancel),
        _ => None,
    }
}

fn gesture_kind(kind: RawTouchpadKind) -> u32 {
    match kind {
        RawTouchpadKind::Swipe => abi::INPUT_GESTURE_SWIPE,
        RawTouchpadKind::Pinch => abi::INPUT_GESTURE_PINCH,
        RawTouchpadKind::Hold => abi::INPUT_GESTURE_HOLD,
    }
}

fn gesture_state(phase: RawTouchpadPhase) -> u32 {
    match phase {
        RawTouchpadPhase::Begin => abi::GESTURE_BEGIN,
        RawTouchpadPhase::Update => abi::GESTURE_UPDATE,
        RawTouchpadPhase::End => abi::GESTURE_END,
        RawTouchpadPhase::Cancel => abi::GESTURE_CANCEL,
    }
}

fn gesture_phase(state: u32) -> Option<RawTouchpadPhase> {
    match state {
        abi::GESTURE_BEGIN => Some(RawTouchpadPhase::Begin),
        abi::GESTURE_UPDATE => Some(RawTouchpadPhase::Update),
        abi::GESTURE_END => Some(RawTouchpadPhase::End),
        abi::GESTURE_CANCEL => Some(RawTouchpadPhase::Cancel),
        _ => None,
    }
}

/// A device's capabilities as `DEVICE_CAP_*` bits.
fn device_caps(caps: DeviceCaps) -> u32 {
    [
        (DeviceCaps::KEYBOARD, abi::DEVICE_CAP_KEYBOARD),
        (DeviceCaps::POINTER, abi::DEVICE_CAP_POINTER),
        (DeviceCaps::TOUCH, abi::DEVICE_CAP_TOUCH),
        (DeviceCaps::GESTURE, abi::DEVICE_CAP_GESTURE),
        (DeviceCaps::TABLET_TOOL, abi::DEVICE_CAP_TABLET_TOOL),
        (DeviceCaps::TABLET_PAD, abi::DEVICE_CAP_TABLET_PAD),
        (DeviceCaps::SWITCH, abi::DEVICE_CAP_SWITCH),
    ]
    .into_iter()
    .filter(|(cap, _)| caps.contains(*cap))
    .fold(0, |bits, (_, bit)| bits | bit)
}

fn scroll_source(source: AxisSource) -> u32 {
    match source {
        AxisSource::Wheel => abi::SCROLL_SOURCE_WHEEL,
        AxisSource::Finger => abi::SCROLL_SOURCE_FINGER,
        AxisSource::Continuous => abi::SCROLL_SOURCE_CONTINUOUS,
        AxisSource::WheelTilt => abi::SCROLL_SOURCE_WHEEL_TILT,
    }
}

fn axis_source(source: u32) -> Option<AxisSource> {
    match source {
        abi::SCROLL_SOURCE_WHEEL => Some(AxisSource::Wheel),
        abi::SCROLL_SOURCE_FINGER => Some(AxisSource::Finger),
        abi::SCROLL_SOURCE_CONTINUOUS => Some(AxisSource::Continuous),
        abi::SCROLL_SOURCE_WHEEL_TILT => Some(AxisSource::WheelTilt),
        _ => None,
    }
}

/// The `SCROLL_*` bits of the horizontal axis: it is there, it stopped, it counts steps.
const HORIZONTAL: [u32; 3] = [
    abi::SCROLL_HORIZONTAL,
    abi::SCROLL_STOP_HORIZONTAL,
    abi::SCROLL_STEPS_HORIZONTAL,
];
/// The `SCROLL_*` bits of the vertical axis.
const VERTICAL: [u32; 3] = [
    abi::SCROLL_VERTICAL,
    abi::SCROLL_STOP_VERTICAL,
    abi::SCROLL_STEPS_VERTICAL,
];

/// One axis of a scroll frame as the event's distance, steps and flags.
fn axis_fields(axis: Option<ScrollAxis>, [there, stop, steps]: [u32; 3]) -> (f64, i32, u32) {
    let Some(axis) = axis else {
        return (0.0, 0, 0);
    };
    let mut flags = there;
    if axis.stop {
        flags |= stop;
    }
    if axis.steps.is_some() {
        flags |= steps;
    }
    (axis.pixels, axis.steps.unwrap_or(0), flags)
}

/// One axis of a scroll frame from the event's distance, steps and flags; `None` when the frame does not touch it, or its distance
/// is not a number.
fn axis_of(pixels: f64, count: i32, flags: u32, [there, stop, steps]: [u32; 3]) -> Option<Option<ScrollAxis>> {
    if flags & there == 0 {
        return Some(None);
    }
    if !pixels.is_finite() {
        return None;
    }
    Some(Some(ScrollAxis {
        pixels,
        steps: (flags & steps != 0).then_some(count),
        stop: flags & stop != 0,
    }))
}

/// `event` as a filter sees it, or `None` for an event no filter is offered (the pointer leaving every output; a keyboard's layout
/// or modifier state never reaches the filters). A device's name is lent from `event`; a key is told its code's keysym in `context`,
/// and carries `KEY_SHORTCUTS_INHIBITED` when `context` says the focused window inhibits the session's shortcuts.
fn to_raw(event: &HookedInput, context: &FilterContext<'_>) -> Option<GnoblinInputEvent> {
    let mut raw = GnoblinInputEvent {
        time_us: context.time_us,
        ..blank_event()
    };
    let event = match event {
        HookedInput::Event(event) => event,
        HookedInput::Scroll(frame) => {
            raw.kind = abi::INPUT_POINTER_SCROLL;
            raw.device = DeviceId::VIRTUAL.get();
            raw.source = scroll_source(frame.source);
            let (x, steps_x, horizontal) = axis_fields(frame.horizontal, HORIZONTAL);
            let (y, steps_y, vertical) = axis_fields(frame.vertical, VERTICAL);
            (raw.x, raw.steps_x, raw.y, raw.steps_y, raw.flags) = (x, steps_x, y, steps_y, horizontal | vertical);
            return Some(raw);
        }
    };
    match event {
        InputEvent::Key {
            device,
            keycode,
            pressed,
        } => {
            raw.kind = abi::INPUT_KEY;
            raw.device = device.get();
            raw.code = *keycode;
            raw.state = u32::from(*pressed);
            raw.keysym = context.keysym(*keycode);
            if context.shortcuts_inhibited {
                raw.flags |= abi::KEY_SHORTCUTS_INHIBITED;
            }
        }
        InputEvent::PointerMotion {
            device,
            output,
            position,
        } => {
            raw.kind = abi::INPUT_POINTER_MOTION;
            raw.device = device.get();
            raw.output = output.get();
            raw.x = f64::from(position.x);
            raw.y = f64::from(position.y);
        }
        InputEvent::PointerMotionRelative { device, dx, dy } => {
            raw.kind = abi::INPUT_POINTER_MOTION_RELATIVE;
            raw.device = device.get();
            raw.x = f64::from(*dx);
            raw.y = f64::from(*dy);
        }
        InputEvent::PointerButton {
            device,
            button,
            pressed,
        } => {
            raw.kind = abi::INPUT_POINTER_BUTTON;
            raw.device = device.get();
            raw.code = *button;
            raw.state = u32::from(*pressed);
        }
        InputEvent::PointerAxis {
            device,
            horizontal,
            vertical,
        } => {
            raw.kind = abi::INPUT_POINTER_AXIS;
            raw.device = device.get();
            raw.x = f64::from(*horizontal);
            raw.y = f64::from(*vertical);
        }
        InputEvent::Touch {
            device,
            output,
            slot,
            position,
            phase,
        } => {
            raw.kind = abi::INPUT_TOUCH;
            raw.device = device.get();
            raw.output = output.get();
            raw.code = *slot;
            raw.state = touch_state(*phase);
            raw.x = f64::from(position.x);
            raw.y = f64::from(position.y);
        }
        InputEvent::Touchpad(sample) => {
            raw.kind = gesture_kind(sample.kind);
            raw.device = sample.device.get();
            raw.code = u32::from(sample.fingers);
            raw.state = gesture_state(sample.phase);
            raw.x = sample.dx;
            raw.y = sample.dy;
            raw.scale = sample.scale;
            raw.angle = sample.angle;
        }
        InputEvent::DeviceAdded { device } => {
            raw.kind = abi::INPUT_DEVICE_ADDED;
            raw.device = device.id.get();
            raw.code = device_caps(device.caps);
            raw.name = GnoblinStr::borrowed(&device.name);
        }
        InputEvent::DeviceRemoved { id } => {
            raw.kind = abi::INPUT_DEVICE_REMOVED;
            raw.device = id.get();
        }
        InputEvent::Tablet(_) => return to_raw_tablet(event, raw),
        _ => return None,
    }
    Some(raw)
}

/// A tablet event as a filter sees it.
fn to_raw_tablet(event: &InputEvent, mut raw: GnoblinInputEvent) -> Option<GnoblinInputEvent> {
    let InputEvent::Tablet(tablet) = event else {
        return None;
    };
    match tablet {
        TabletEvent::ToolIn {
            device,
            output,
            tool,
            position,
            axes,
        }
        | TabletEvent::ToolMotion {
            device,
            output,
            tool,
            position,
            axes,
        } => {
            raw.kind = if matches!(tablet, TabletEvent::ToolIn { .. }) {
                abi::INPUT_TABLET_TOOL_IN
            } else {
                abi::INPUT_TABLET_TOOL_MOTION
            };
            raw.device = device.get();
            raw.output = output.get();
            raw.tool = tool.serial;
            raw.x = position.x;
            raw.y = position.y;
            raw.pressure = axes.pressure.unwrap_or(f64::NAN);
        }
        TabletEvent::ToolOut { device, tool } => {
            raw.kind = abi::INPUT_TABLET_TOOL_OUT;
            raw.device = device.get();
            raw.tool = tool.serial;
        }
        TabletEvent::ToolTip { device, tool, down } => {
            raw.kind = abi::INPUT_TABLET_TOOL_TIP;
            raw.device = device.get();
            raw.tool = tool.serial;
            raw.state = u32::from(*down);
        }
        TabletEvent::ToolButton {
            device,
            tool,
            button,
            pressed,
        } => {
            raw.kind = abi::INPUT_TABLET_TOOL_BUTTON;
            raw.device = device.get();
            raw.tool = tool.serial;
            raw.code = *button;
            raw.state = u32::from(*pressed);
        }
        TabletEvent::PadButton {
            device,
            button,
            pressed,
        } => {
            raw.kind = abi::INPUT_TABLET_PAD;
            raw.device = device.get();
            raw.code = *button;
            raw.state = u32::from(*pressed);
        }
        TabletEvent::PadRing { device, ring, angle } => {
            raw.kind = abi::INPUT_TABLET_PAD;
            raw.device = device.get();
            raw.code = *ring;
            raw.x = angle.unwrap_or(f64::NAN);
        }
        TabletEvent::PadStrip {
            device,
            strip,
            position,
        } => {
            raw.kind = abi::INPUT_TABLET_PAD;
            raw.device = device.get();
            raw.code = *strip;
            raw.x = position.unwrap_or(f64::NAN);
        }
    }
    Some(raw)
}

/// A whole number of the event's `f64` field, clamped to `i32`.
fn whole(value: f64) -> i32 {
    if value.is_nan() {
        0
    } else {
        value.round().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
    }
}

/// A key or button state: 0 or 1.
fn pressed(state: u32) -> Option<bool> {
    match state {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// The event a filter made up (`inject`) or turned another into (a changed `kind`): a key, a pointer event, a scroll frame, a touch
/// point or a touchpad gesture sample. A tablet event cannot be made up (it names a tool the backend announced), nor can a device
/// joining or leaving, an unknown kind, or a state, source or finger count out of range.
fn from_raw(raw: &GnoblinInputEvent) -> Option<HookedInput> {
    let device = DeviceId::new(raw.device);
    let gesture = |kind: RawTouchpadKind| -> Option<HookedInput> {
        let finite = |value: f64| value.is_finite().then_some(value);
        Some(HookedInput::Event(InputEvent::Touchpad(RawTouchpadSample {
            device,
            phase: gesture_phase(raw.state)?,
            kind,
            fingers: u8::try_from(raw.code).ok()?,
            dx: finite(raw.x)?,
            dy: finite(raw.y)?,
            scale: finite(raw.scale)?,
            angle: finite(raw.angle)?,
        })))
    };
    let event = match raw.kind {
        abi::INPUT_KEY => InputEvent::Key {
            device,
            keycode: raw.code,
            pressed: pressed(raw.state)?,
        },
        abi::INPUT_POINTER_MOTION => InputEvent::PointerMotion {
            device,
            output: OutputId::new(raw.output),
            position: Point::new(whole(raw.x), whole(raw.y)),
        },
        abi::INPUT_POINTER_MOTION_RELATIVE => InputEvent::PointerMotionRelative {
            device,
            dx: whole(raw.x),
            dy: whole(raw.y),
        },
        abi::INPUT_POINTER_BUTTON => InputEvent::PointerButton {
            device,
            button: raw.code,
            pressed: pressed(raw.state)?,
        },
        abi::INPUT_POINTER_AXIS => InputEvent::PointerAxis {
            device,
            horizontal: whole(raw.x),
            vertical: whole(raw.y),
        },
        abi::INPUT_TOUCH => InputEvent::Touch {
            device,
            output: OutputId::new(raw.output),
            slot: raw.code,
            position: Point::new(whole(raw.x), whole(raw.y)),
            phase: touch_phase(raw.state)?,
        },
        abi::INPUT_POINTER_SCROLL => {
            return Some(HookedInput::Scroll(ScrollFrame {
                source: axis_source(raw.source)?,
                horizontal: axis_of(raw.x, raw.steps_x, raw.flags, HORIZONTAL)?,
                vertical: axis_of(raw.y, raw.steps_y, raw.flags, VERTICAL)?,
            }));
        }
        abi::INPUT_GESTURE_SWIPE => return gesture(RawTouchpadKind::Swipe),
        abi::INPUT_GESTURE_PINCH => return gesture(RawTouchpadKind::Pinch),
        abi::INPUT_GESTURE_HOLD => return gesture(RawTouchpadKind::Hold),
        _ => return None,
    };
    Some(HookedInput::Event(event))
}

/// Writes what a filter changed in `raw` back to `event`. A field a filter cannot change (the time, a tool's serial, a pad's
/// fields, a device's name) keeps its value, and so does a field it set out of range. A changed `kind` replaces the event with the
/// one `raw` describes, when the compositor can route such an event. A device joining or leaving is never changed.
fn apply(event: &mut HookedInput, raw: &GnoblinInputEvent, offered: u32) {
    match event {
        HookedInput::Event(InputEvent::Tablet(tablet)) if raw.kind == offered => {
            apply_tablet(tablet, raw);
            return;
        }
        HookedInput::Event(InputEvent::DeviceAdded { .. } | InputEvent::DeviceRemoved { .. }) => return,
        _ => {}
    }
    // A key, pointer, scroll, touch or gesture event is all the filter's fields, so it becomes the one `raw` says; so does an event
    // whose kind the filter changed. One the compositor cannot route (a state out of range, a made-up tablet event) stays as it was.
    if let Some(made) = from_raw(raw) {
        *event = made;
    }
}

fn apply_tablet(tablet: &mut TabletEvent, raw: &GnoblinInputEvent) {
    match tablet {
        TabletEvent::ToolIn {
            device,
            output,
            position,
            axes,
            ..
        }
        | TabletEvent::ToolMotion {
            device,
            output,
            position,
            axes,
            ..
        } => {
            *device = DeviceId::new(raw.device);
            *output = OutputId::new(raw.output);
            *position = PointF::new(raw.x, raw.y);
            axes.pressure = if raw.pressure.is_nan() {
                None
            } else {
                Some(raw.pressure.clamp(0.0, 1.0))
            };
        }
        TabletEvent::ToolTip { down, .. } => {
            if let Some(state) = pressed(raw.state) {
                *down = state;
            }
        }
        TabletEvent::ToolButton {
            button, pressed: held, ..
        } => {
            *button = raw.code;
            if let Some(state) = pressed(raw.state) {
                *held = state;
            }
        }
        TabletEvent::ToolOut { .. }
        | TabletEvent::PadButton { .. }
        | TabletEvent::PadRing { .. }
        | TabletEvent::PadStrip { .. } => {}
    }
}

/// Where `push` puts the events a filter injects during one call.
struct Injected<'a> {
    events: &'a mut Vec<HookedInput>,
}

/// `GnoblinInputSink.push`.
unsafe extern "C" fn push_injected(sink: *mut c_void, event: *const GnoblinInputEvent) -> i32 {
    crate::guard::guard(abi::E_PANIC, "inject", || {
        if sink.is_null() || event.is_null() {
            set_code_error(abi::E_ERR, "inject: a null pointer");
            return abi::E_ERR;
        }
        let mut copy = blank_event();
        // SAFETY: the sink's contract: `event` points at a struct that starts with its `size` and is readable for that many bytes;
        // at most the current layout's bytes are copied into `copy`, whose layout is the current one.
        unsafe {
            let given = (*event).size as usize;
            let len = given.min(size_of::<GnoblinInputEvent>());
            core::ptr::copy_nonoverlapping(event.cast::<u8>(), (&raw mut copy).cast::<u8>(), len);
        }
        copy.size = size_of::<GnoblinInputEvent>() as u32;
        let Some(made) = from_raw(&copy) else {
            set_code_error(
                abi::E_TYPE,
                format!(
                    "inject: an event of kind {} with state {} cannot be routed (a key, a pointer event, a scroll frame, a touch \
                     point or a touchpad gesture sample can)",
                    copy.kind, copy.state
                ),
            );
            return abi::E_TYPE;
        };
        // SAFETY: `sink` is the `Injected` the hook's call made, which lives until the hook returns; the sink is valid only then.
        let injected = unsafe { &mut *sink.cast::<Injected<'_>>() };
        injected.events.push(made);
        abi::E_OK
    })
}

/// A plugin's input filter.
struct ForeignInput {
    cb: GnoblinInputHookFn,
    user: usize,
}

impl InputFilter for ForeignInput {
    fn filter(&self, event: &mut HookedInput, context: &FilterContext<'_>, inject: &mut Vec<HookedInput>) -> Verdict {
        let Some(mut raw) = to_raw(event, context) else {
            return Verdict::Pass;
        };
        let offered = raw.kind;
        let before = inject.len();
        let mut injected = Injected { events: inject };
        let sink = GnoblinInputSink {
            size: size_of::<GnoblinInputSink>() as u32,
            reserved: 0,
            sink: (&raw mut injected).cast(),
            push: push_injected,
        };
        // SAFETY: `cb` and `user` came from one `hook_input` call, and the registration is live (the table takes the hook out before
        // the plugin's `drop_user` runs). `raw` and `sink` are live locals for the call.
        let rc = unsafe { (self.cb)(self.user as *mut c_void, &raw mut raw, &raw const sink) };
        match rc {
            abi::HOOK_DROP => Verdict::Drop,
            abi::HOOK_PASS => {
                apply(event, &raw, offered);
                Verdict::Pass
            }
            _ => {
                // A panic (or a code the ABI does not have): the event goes on as this hook was given it, without what it injected.
                inject.truncate(before);
                Verdict::Pass
            }
        }
    }
}

// SAFETY: `hook_input` states that the hook runs on the compositor thread; the plugin made `user` for that.
unsafe impl Send for ForeignInput {}
// SAFETY: as `Send`; the compositor thread is the only caller.
unsafe impl Sync for ForeignInput {}

// ---- hit tests and frames ---------------------------------------------------------------------------------------------------

/// A plugin's hit test.
struct ForeignHit {
    cb: GnoblinHitTestFn,
    user: usize,
}

impl HitTester for ForeignHit {
    fn hit(&self, x: f64, y: f64) -> Hit {
        let query = GnoblinHitQuery {
            size: size_of::<GnoblinHitQuery>() as u32,
            reserved: 0,
            x,
            y,
        };
        let mut out: GnoblinNode = 0;
        // SAFETY: as `ForeignInput::filter`, for one `hook_hit_test` call.
        let rc = unsafe { (self.cb)(self.user as *mut c_void, &raw const query, &raw mut out) };
        match rc {
            abi::HIT_NODE if out != 0 => Hit::Node(out),
            abi::HIT_NOTHING => Hit::Nothing,
            _ => Hit::Default,
        }
    }
}

// SAFETY: as `ForeignInput`.
unsafe impl Send for ForeignHit {}
// SAFETY: as `ForeignInput`.
unsafe impl Sync for ForeignHit {}

/// A plugin's frame hook.
struct ForeignFrame {
    cb: GnoblinFrameHookFn,
    user: usize,
}

impl FrameHook for ForeignFrame {
    fn frame(&self, frame: &FrameInfo<'_>, mut writer: Option<&mut FrameWriter<'_>>) -> bool {
        let mark = writer.as_deref().map(FrameWriter::mark);
        let sink = writer.as_deref_mut().map(|writer| GnoblinFrameWriter {
            size: size_of::<GnoblinFrameWriter>() as u32,
            reserved: 0,
            writer: core::ptr::from_mut(writer).cast(),
            set_mesh: frame_set_mesh,
            rect: frame_rect,
        });
        let raw = GnoblinFrameInfo {
            size: size_of::<GnoblinFrameInfo>() as u32,
            phase: match frame.phase {
                FramePhase::BeforeCompose => abi::FRAME_BEFORE_COMPOSE,
                FramePhase::Presented => abi::FRAME_PRESENTED,
            },
            output: frame.output.get(),
            name: GnoblinStr::borrowed(frame.name),
            sequence: frame.sequence,
            time_ns: frame.time_ns,
            refresh_ns: frame.refresh_ns,
            interval_ns: frame.interval_ns,
            draw_ns: frame.draw_ns,
            missed: u32::from(frame.missed),
            reserved: 0,
            writer: sink.as_ref().map_or(core::ptr::null(), core::ptr::from_ref),
        };
        // SAFETY: as `ForeignInput::filter`, for one `hook_frame` call; `raw` borrows `frame.name` and `sink`, which outlive the call.
        let rc = unsafe { (self.cb)(self.user as *mut c_void, &raw const raw) };
        if rc == abi::E_PANIC
            && let (Some(writer), Some(mark)) = (writer, mark)
        {
            // A hook that panicked leaves nothing of what it wrote, as a filter's injected events.
            writer.forget_since(mark);
        }
        rc == abi::FRAME_REDRAW
    }
}

/// `GnoblinFrameWriter.set_mesh`.
unsafe extern "C" fn frame_set_mesh(writer: *mut c_void, node: GnoblinNode, values: *const f64, n: usize) -> i32 {
    crate::guard::guard(abi::E_PANIC, "set_mesh", || {
        if writer.is_null() || (values.is_null() && n != 0) {
            set_code_error(abi::E_ERR, "set_mesh: a null pointer");
            return abi::E_ERR;
        }
        let values = if n == 0 {
            &[][..]
        } else {
            // SAFETY: the writer's contract: `values` points at `n` readable doubles for the call.
            unsafe { std::slice::from_raw_parts(values, n) }
        };
        // SAFETY: `writer` is the `FrameWriter` of the hook's call, which lives until the hook returns; the writer is valid only then,
        // on the thread that calls the hook.
        let writer = unsafe { &mut *writer.cast::<FrameWriter<'_>>() };
        match writer.set_mesh(NodeId::new(node), values) {
            Ok(()) => abi::E_OK,
            Err(code) => {
                let rc = match code {
                    FrameRefusal::UnknownNode => abi::E_NO_SUCH_NODE,
                    FrameRefusal::UnknownMember => abi::E_NO_SUCH_MEMBER,
                    FrameRefusal::ReadOnly | FrameRefusal::TooLarge => abi::E_REFUSED,
                    _ => abi::E_ERR,
                };
                set_code_error(rc, format!("set_mesh: node {node}: {}", code.as_str()));
                rc
            }
        }
    })
}

/// `GnoblinFrameWriter.rect`.
unsafe extern "C" fn frame_rect(writer: *mut c_void, node: GnoblinNode, out: *mut GnoblinFrameRect) -> i32 {
    crate::guard::guard(abi::E_PANIC, "rect", || {
        if writer.is_null() || out.is_null() {
            set_code_error(abi::E_ERR, "rect: a null pointer");
            return abi::E_ERR;
        }
        // SAFETY: as `frame_set_mesh`.
        let writer = unsafe { &*writer.cast::<FrameWriter<'_>>() };
        let Some([x, y, width, height]) = writer.rect(NodeId::new(node)) else {
            set_code_error(abi::E_NO_SUCH_NODE, format!("rect: node {node} is not in the tree"));
            return abi::E_NO_SUCH_NODE;
        };
        // SAFETY: `out` is the caller's, writable for the call.
        unsafe { out.write(GnoblinFrameRect { x, y, width, height }) };
        abi::E_OK
    })
}

// SAFETY: as `ForeignInput`.
unsafe impl Send for ForeignFrame {}
// SAFETY: as `ForeignInput`.
unsafe impl Sync for ForeignFrame {}

// ---- protocols --------------------------------------------------------------------------------------------------------------

/// A plugin's protocol handler.
struct ForeignProtocol {
    cb: GnoblinProtocolFn,
    user: usize,
}

/// `text` as a borrowed ABI string.
fn borrowed_bytes(bytes: &[u8]) -> GnoblinStr {
    GnoblinStr {
        ptr: bytes.as_ptr(),
        len: bytes.len(),
    }
}

/// An empty argument.
fn blank_arg(kind: u32) -> GnoblinProtocolArg {
    GnoblinProtocolArg {
        kind,
        fd: -1,
        integer: 0,
        object: 0,
        number: 0.0,
        bytes: GnoblinStr::EMPTY,
    }
}

impl ProtocolHandler for ForeignProtocol {
    fn message(&self, message: &ProtocolMessage<'_>) {
        let args: Vec<GnoblinProtocolArg> = message
            .args
            .iter()
            .map(|arg| match *arg {
                InArg::Int(value) => GnoblinProtocolArg {
                    integer: i64::from(value),
                    ..blank_arg(abi::ARG_INT)
                },
                InArg::Uint(value) => GnoblinProtocolArg {
                    integer: i64::from(value),
                    ..blank_arg(abi::ARG_UINT)
                },
                InArg::Fixed(value) => GnoblinProtocolArg {
                    number: value,
                    ..blank_arg(abi::ARG_FIXED)
                },
                InArg::Str(text) => GnoblinProtocolArg {
                    bytes: text.map_or(GnoblinStr::EMPTY, borrowed_bytes),
                    ..blank_arg(abi::ARG_STRING)
                },
                InArg::Object { handle, id, interface }
                | InArg::NewId { handle, id, interface }
                | InArg::Node {
                    node: handle,
                    id,
                    interface,
                } => GnoblinProtocolArg {
                    integer: i64::from(id),
                    object: handle,
                    bytes: GnoblinStr::borrowed(interface),
                    ..blank_arg(match arg {
                        InArg::NewId { .. } => abi::ARG_NEW_ID,
                        InArg::Node { .. } => abi::ARG_NODE,
                        _ => abi::ARG_OBJECT,
                    })
                },
                InArg::Array(bytes) => GnoblinProtocolArg {
                    bytes: borrowed_bytes(bytes),
                    ..blank_arg(abi::ARG_ARRAY)
                },
                InArg::Fd(fd) => GnoblinProtocolArg {
                    fd,
                    ..blank_arg(abi::ARG_FD)
                },
            })
            .collect();
        let raw = GnoblinProtocolMessage {
            size: size_of::<GnoblinProtocolMessage>() as u32,
            kind: match message.kind {
                ProtocolEvent::Bind => abi::PROTOCOL_BIND,
                ProtocolEvent::Request => abi::PROTOCOL_REQUEST,
                ProtocolEvent::Destroyed => abi::PROTOCOL_DESTROYED,
            },
            client: message.client,
            object: message.object,
            interface: GnoblinStr::borrowed(message.interface),
            protocol_id: message.protocol_id,
            version: message.version,
            opcode: message.opcode,
            reserved: 0,
            request: GnoblinStr::borrowed(message.request),
            args: args.as_ptr(),
            n_args: args.len(),
        };
        // SAFETY: as `ForeignInput::filter`, for one `protocol_serve` call; `raw`, `args` and what they borrow outlive the call.
        let _ = unsafe { (self.cb)(self.user as *mut c_void, &raw const raw) };
    }
}

// SAFETY: as `ForeignInput`.
unsafe impl Send for ForeignProtocol {}
// SAFETY: as `ForeignInput`.
unsafe impl Sync for ForeignProtocol {}

/// The ABI code of a refused send, with the last error set.
fn refused(what: &str, error: &ProtocolError) -> i32 {
    let code = match error {
        ProtocolError::Stale(_) => abi::E_STALE,
        ProtocolError::Type(_) => abi::E_TYPE,
        ProtocolError::Refused(_) => abi::E_REFUSED,
        ProtocolError::Unservable(_) => abi::E_ERR,
    };
    set_code_error(code, format!("{what}: {error}"));
    code
}

/// The bytes of an ABI string, or `None` for a null pointer.
///
/// # Safety
///
/// A non-null `text.ptr` points at `text.len` readable bytes for the call.
unsafe fn bytes_of(text: GnoblinStr) -> Option<Vec<u8>> {
    if text.ptr.is_null() {
        return None;
    }
    // SAFETY: the caller's contract.
    Some(unsafe { std::slice::from_raw_parts(text.ptr, text.len) }.to_vec())
}

/// One argument a plugin gave `protocol_send` as the compositor's, its descriptor duplicated.
///
/// # Safety
///
/// `arg`'s pointers are valid for the call, and an `ARG_FD` names a descriptor open in the process.
unsafe fn out_arg(arg: &GnoblinProtocolArg, at: usize) -> Result<OutArg, (i32, String)> {
    let wrong = |words: &str| (abi::E_TYPE, format!("argument {at} {words}"));
    Ok(match arg.kind {
        abi::ARG_INT => OutArg::Int(i32::try_from(arg.integer).map_err(|_| wrong("does not fit an int"))?),
        abi::ARG_UINT => OutArg::Uint(u32::try_from(arg.integer).map_err(|_| wrong("does not fit a uint"))?),
        abi::ARG_FIXED => OutArg::Fixed(arg.number),
        // SAFETY: forwarded.
        abi::ARG_STRING => OutArg::Str(unsafe { bytes_of(arg.bytes) }),
        abi::ARG_OBJECT => OutArg::Object(arg.object),
        // SAFETY: forwarded; an array never has a null pointer with bytes.
        abi::ARG_ARRAY => OutArg::Array(unsafe { bytes_of(arg.bytes) }.unwrap_or_default()),
        abi::ARG_FD => {
            if arg.fd < 0 {
                return Err(wrong("is not a file descriptor"));
            }
            // SAFETY: the caller's contract: the descriptor is open for the call; it is duplicated, so the plugin keeps its own.
            let fd = unsafe { BorrowedFd::borrow_raw(arg.fd) };
            OutArg::Fd(fd.try_clone_to_owned().map_err(|error| {
                (
                    abi::E_ERR,
                    format!("argument {at}: the descriptor cannot be duplicated: {error}"),
                )
            })?)
        }
        abi::ARG_NEW_ID => OutArg::NewId(arg.object),
        abi::ARG_NODE => OutArg::Node(arg.object),
        other => return Err(wrong(&format!("has the kind {other}, which is not an ARG_* kind"))),
    })
}

// ---- the table's functions ------------------------------------------------------------------------------------------------

/// `hook_input`.
pub(crate) fn hook_input(
    ctx: GnoblinCtx,
    priority: i32,
    cb: GnoblinInputHookFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    let hook = ForeignInput {
        cb,
        user: user as usize,
    };
    register(ctx, "hook_input", user, drop_user, |owner| {
        Ok(HOOKS.add_input(owner, priority, Box::new(hook)))
    })
}

/// `hook_hit_test`.
pub(crate) fn hook_hit_test(
    ctx: GnoblinCtx,
    priority: i32,
    cb: GnoblinHitTestFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    let hook = ForeignHit {
        cb,
        user: user as usize,
    };
    register(ctx, "hook_hit_test", user, drop_user, |owner| {
        Ok(HOOKS.add_hit_test(owner, priority, Box::new(hook)))
    })
}

/// `hook_frame`.
pub(crate) fn hook_frame(
    ctx: GnoblinCtx,
    output: &str,
    cb: GnoblinFrameHookFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    let hook = ForeignFrame {
        cb,
        user: user as usize,
    };
    let output = (!output.is_empty()).then(|| output.to_owned());
    register(ctx, "hook_frame", user, drop_user, |owner| {
        Ok(HOOKS.add_frame(owner, output, Box::new(hook)))
    })
}

/// `protocol_serve`.
pub(crate) fn protocol_serve(
    ctx: GnoblinCtx,
    xml: &str,
    global: &str,
    version: u32,
    cb: GnoblinProtocolFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    let handler = ForeignProtocol {
        cb,
        user: user as usize,
    };
    register(ctx, "protocol_serve", user, drop_user, |owner| {
        HOOKS
            .serve_protocol(owner, xml, global, version, Box::new(handler))
            .map_err(|error| (abi::E_ERR, error.to_string()))
    })
}

/// `protocol_send`.
///
/// # Safety
///
/// `args` points at `n_args` readable arguments (or is null with zero), each as `out_arg` requires.
pub(crate) unsafe fn protocol_send(
    ctx: GnoblinCtx,
    object: u64,
    opcode: u32,
    args: *const GnoblinProtocolArg,
    n_args: usize,
) -> i32 {
    const WHAT: &str = "protocol_send";
    let generation = match registry::check_ctx(ctx, WHAT, false) {
        Ok(generation) => generation,
        Err(code) => return code,
    };
    let given: &[GnoblinProtocolArg] = if n_args == 0 {
        &[]
    } else if args.is_null() {
        set_code_error(
            abi::E_ERR,
            format!("{WHAT}: a null argument list with {n_args} arguments"),
        );
        return abi::E_ERR;
    } else {
        // SAFETY: the caller's contract.
        unsafe { std::slice::from_raw_parts(args, n_args) }
    };
    let mut out = Vec::with_capacity(given.len());
    for (at, arg) in given.iter().enumerate() {
        // SAFETY: the caller's contract.
        match unsafe { out_arg(arg, at) } {
            Ok(arg) => out.push(arg),
            Err((code, message)) => {
                set_code_error(code, format!("{WHAT}: {message}"));
                return code;
            }
        }
    }
    match HOOKS.protocol_send(&plugin_name(generation), object, opcode, out) {
        Ok(()) => abi::E_OK,
        Err(error) => refused(WHAT, &error),
    }
}

/// `protocol_post_error`.
pub(crate) fn protocol_post_error(ctx: GnoblinCtx, object: u64, code: u32, message: &str) -> i32 {
    const WHAT: &str = "protocol_post_error";
    let generation = match registry::check_ctx(ctx, WHAT, false) {
        Ok(generation) => generation,
        Err(code) => return code,
    };
    match HOOKS.protocol_post_error(&plugin_name(generation), object, code, message) {
        Ok(()) => abi::E_OK,
        Err(error) => refused(WHAT, &error),
    }
}

/// `protocol_create`: the new object's handle, or the ABI code with the last error set.
pub(crate) fn protocol_create(ctx: GnoblinCtx, object: u64, interface: &str) -> Result<u64, i32> {
    const WHAT: &str = "protocol_create";
    let generation = registry::check_ctx(ctx, WHAT, false)?;
    HOOKS
        .protocol_create(&plugin_name(generation), object, interface)
        .map_err(|error| refused(WHAT, &error))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(keycode: u32, pressed: bool) -> HookedInput {
        HookedInput::Event(InputEvent::Key {
            device: DeviceId::new(3),
            keycode,
            pressed,
        })
    }

    fn swipe(phase: RawTouchpadPhase, dx: f64) -> HookedInput {
        HookedInput::Event(InputEvent::Touchpad(RawTouchpadSample {
            device: DeviceId::new(6),
            phase,
            kind: RawTouchpadKind::Swipe,
            fingers: 3,
            dx,
            dy: -2.5,
            scale: 1.0,
            angle: 0.0,
        }))
    }

    /// A finger scroll of a virtual pointer that moved horizontally and stopped vertically.
    fn finger_scroll() -> HookedInput {
        HookedInput::Scroll(ScrollFrame {
            source: AxisSource::Finger,
            horizontal: Some(ScrollAxis {
                pixels: 12.5,
                steps: None,
                stop: false,
            }),
            vertical: Some(ScrollAxis {
                pixels: 0.0,
                steps: None,
                stop: true,
            }),
        })
    }

    #[test]
    fn an_event_crosses_to_the_abi_and_back_unchanged() {
        let events = [
            key(30, true),
            HookedInput::Event(InputEvent::PointerMotion {
                device: DeviceId::new(1),
                output: OutputId::new(2),
                position: Point::new(10, -4),
            }),
            HookedInput::Event(InputEvent::PointerMotionRelative {
                device: DeviceId::new(1),
                dx: -3,
                dy: 7,
            }),
            HookedInput::Event(InputEvent::PointerButton {
                device: DeviceId::new(1),
                button: 272,
                pressed: false,
            }),
            HookedInput::Event(InputEvent::PointerAxis {
                device: DeviceId::new(1),
                horizontal: 0,
                vertical: 120,
            }),
            HookedInput::Event(InputEvent::Touch {
                device: DeviceId::new(4),
                output: OutputId::new(2),
                slot: 1,
                position: Point::new(5, 6),
                phase: TouchPhase::Up,
            }),
            swipe(RawTouchpadPhase::Update, 4.0),
            HookedInput::Event(InputEvent::Touchpad(RawTouchpadSample {
                device: DeviceId::new(6),
                phase: RawTouchpadPhase::End,
                kind: RawTouchpadKind::Pinch,
                fingers: 2,
                dx: 0.5,
                dy: 0.25,
                scale: 1.5,
                angle: -0.125,
            })),
            finger_scroll(),
            HookedInput::Scroll(ScrollFrame::wheel(0, -240)),
        ];
        for event in events {
            let raw = to_raw(
                &event,
                &FilterContext {
                    time_us: 99,
                    ..FilterContext::default()
                },
            )
            .expect("offered to the filters");
            assert_eq!(raw.time_us, 99);
            let mut back = event.clone();
            apply(&mut back, &raw, raw.kind);
            assert_eq!(back, event);
        }
    }

    #[test]
    fn a_scroll_frame_and_a_gesture_cross_with_every_field() {
        let raw = to_raw(&finger_scroll(), &FilterContext::default()).expect("a scroll frame is offered");
        assert_eq!(
            (raw.kind, raw.source, raw.x, raw.y),
            (abi::INPUT_POINTER_SCROLL, abi::SCROLL_SOURCE_FINGER, 12.5, 0.0)
        );
        assert_eq!(
            raw.flags,
            abi::SCROLL_HORIZONTAL | abi::SCROLL_VERTICAL | abi::SCROLL_STOP_VERTICAL
        );
        let wheel = to_raw(
            &HookedInput::Scroll(ScrollFrame::wheel(120, 0)),
            &FilterContext::default(),
        )
        .expect("offered");
        assert_eq!(wheel.flags, abi::SCROLL_HORIZONTAL | abi::SCROLL_STEPS_HORIZONTAL);
        assert_eq!(wheel.steps_x, 120);

        let raw =
            to_raw(&swipe(RawTouchpadPhase::Begin, 1.0), &FilterContext::default()).expect("a gesture is offered");
        assert_eq!(
            (raw.kind, raw.code, raw.state, raw.device),
            (abi::INPUT_GESTURE_SWIPE, 3, abi::GESTURE_BEGIN, 6)
        );
        // A filter that turns a three-finger swipe into a four-finger one, and a scroll into a wheel scroll.
        let mut event = swipe(RawTouchpadPhase::Begin, 1.0);
        let mut raw = to_raw(&event, &FilterContext::default()).expect("offered");
        raw.code = 4;
        apply(&mut event, &raw, abi::INPUT_GESTURE_SWIPE);
        assert!(matches!(event, HookedInput::Event(InputEvent::Touchpad(sample)) if sample.fingers == 4));
        let mut raw = to_raw(&finger_scroll(), &FilterContext::default()).expect("offered");
        raw.source = 99;
        assert_eq!(from_raw(&raw), None, "a source the ABI does not have cannot be routed");
        raw.source = abi::SCROLL_SOURCE_WHEEL;
        raw.flags = abi::SCROLL_VERTICAL | abi::SCROLL_STEPS_VERTICAL;
        (raw.y, raw.steps_y) = (15.0, 120);
        assert_eq!(from_raw(&raw), Some(HookedInput::Scroll(ScrollFrame::wheel(0, 120))));
        raw.code = 300;
        raw.kind = abi::INPUT_GESTURE_HOLD;
        raw.state = abi::GESTURE_END;
        assert_eq!(from_raw(&raw), None, "a finger count past 255 cannot be routed");
    }

    #[test]
    fn a_device_joining_or_leaving_is_offered_with_its_name_and_never_changed_or_made_up() {
        let mut device = gnoblin_compositor::plugin_hooks::DeviceInfo::new(
            DeviceId::new(9),
            "Test Pad",
            gnoblin_compositor::plugin_hooks::DeviceKind::Touchpad,
        );
        device.caps = DeviceCaps::POINTER.union(DeviceCaps::GESTURE);
        let mut added = HookedInput::Event(InputEvent::DeviceAdded { device });
        let mut raw = to_raw(&added, &FilterContext::default()).expect("a device joining is offered");
        assert_eq!(raw.kind, abi::INPUT_DEVICE_ADDED);
        assert_eq!(raw.device, 9);
        assert_eq!(raw.code, abi::DEVICE_CAP_POINTER | abi::DEVICE_CAP_GESTURE);
        // SAFETY: the name is lent from `added`, which is alive.
        let name = unsafe { std::slice::from_raw_parts(raw.name.ptr, raw.name.len) };
        assert_eq!(name, b"Test Pad");
        let before = added.clone();
        raw.kind = abi::INPUT_KEY;
        apply(&mut added, &raw, abi::INPUT_DEVICE_ADDED);
        assert_eq!(
            added, before,
            "a filter cannot turn a device's arrival into something else"
        );
        let removed = HookedInput::Event(InputEvent::DeviceRemoved { id: DeviceId::new(9) });
        let raw = to_raw(&removed, &FilterContext::default()).expect("a device leaving is offered");
        assert_eq!((raw.kind, raw.device), (abi::INPUT_DEVICE_REMOVED, 9));
        assert_eq!(from_raw(&raw), None, "a device leaving cannot be injected");
    }

    #[test]
    fn a_filter_rewrites_fields_and_kinds_and_a_bad_state_keeps_the_event() {
        let mut event = key(30, true);
        let mut raw = to_raw(&event, &FilterContext::default()).expect("a key is offered");
        raw.code = 48;
        apply(&mut event, &raw, abi::INPUT_KEY);
        assert_eq!(event, key(48, true));

        let mut raw = to_raw(&event, &FilterContext::default()).expect("a key is offered");
        raw.kind = abi::INPUT_POINTER_BUTTON;
        raw.code = 274;
        apply(&mut event, &raw, abi::INPUT_KEY);
        assert_eq!(
            event,
            HookedInput::Event(InputEvent::PointerButton {
                device: DeviceId::new(3),
                button: 274,
                pressed: true,
            })
        );

        let mut raw = to_raw(&event, &FilterContext::default()).expect("a button is offered");
        raw.state = 7;
        let before = event.clone();
        apply(&mut event, &raw, abi::INPUT_POINTER_BUTTON);
        assert_eq!(event, before, "a state that is not 0 or 1 changes nothing");

        let mut unknown = blank_event();
        unknown.kind = abi::INPUT_TABLET_TOOL_MOTION;
        assert_eq!(from_raw(&unknown), None, "a tablet event cannot be made up");
    }

    #[test]
    fn a_key_is_told_its_codes_keysym_which_a_filter_cannot_change() {
        // The keymap of `altwin:swap_alt_win`: the left Alt key (56) is Super_L and the left Super key (125) Alt_L.
        let mut keysyms = vec![0; 126];
        (keysyms[56], keysyms[125]) = (0xffeb, 0xffe9);
        let context = FilterContext {
            keysyms: &keysyms,
            ..FilterContext::default()
        };
        let mut event = key(56, true);
        let mut raw = to_raw(&event, &context).expect("a key is offered");
        assert_eq!(raw.keysym, 0xffeb, "the left Alt key is Super_L in this keymap");
        raw.keysym = 0x61;
        apply(&mut event, &raw, abi::INPUT_KEY);
        assert_eq!(event, key(56, true), "the keysym is read only");
        raw.code = 125;
        apply(&mut event, &raw, abi::INPUT_KEY);
        let raw = to_raw(&event, &context).expect("a key is offered");
        assert_eq!(
            raw.keysym, 0xffe9,
            "the next filter is told the keysym of the code a filter changed"
        );
        let raw = to_raw(&key(700, false), &context).expect("a key is offered");
        assert_eq!(raw.keysym, 0, "a code the keymap has no symbol for has none");
        let button = HookedInput::Event(InputEvent::PointerButton {
            device: DeviceId::new(3),
            button: 56,
            pressed: true,
        });
        let raw = to_raw(&button, &context).expect("a button is offered");
        assert_eq!(raw.keysym, 0, "only a key has a keysym");
    }

    #[test]
    fn a_key_says_when_the_focused_window_inhibits_shortcuts_which_a_filter_cannot_change() {
        let grabbing = FilterContext {
            shortcuts_inhibited: true,
            ..FilterContext::default()
        };
        let mut event = key(125, true);
        let raw = to_raw(&event, &FilterContext::default()).expect("a key is offered");
        assert_eq!(raw.flags, 0, "a key to a window that inhibits nothing carries no flag");
        let mut raw = to_raw(&event, &grabbing).expect("a key is offered");
        assert_eq!(raw.flags, abi::KEY_SHORTCUTS_INHIBITED);
        raw.flags = 0;
        apply(&mut event, &raw, abi::INPUT_KEY);
        assert_eq!(event, key(125, true), "the flag is read only");
        let button = HookedInput::Event(InputEvent::PointerButton {
            device: DeviceId::new(3),
            button: 0x110,
            pressed: true,
        });
        let raw = to_raw(&button, &grabbing).expect("a button is offered");
        assert_eq!(raw.flags, 0, "only a key carries it");
    }

    #[test]
    fn what_a_filter_is_not_offered_passes_untouched() {
        assert!(to_raw(&HookedInput::Event(InputEvent::PointerLeave), &FilterContext::default()).is_none());
    }
}
