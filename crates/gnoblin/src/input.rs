//! Input claims: key chords, pointer chords, touchpad gestures, devices and input grabs.
//!
//! A plugin takes input from the compositor by claiming it on a seat. The compositor then withholds a claimed chord from every
//! client and tells the plugin instead; a claim lasts until its [`Subscription`] is removed or the generation retires, and a
//! reload hands a chord from the old generation to the new one without the compositor ever seeing it claimed twice.
//!
//! The claims are calls of [`Host`] (`bind_pointer`, `bind_gesture`, `bind_touch_gesture`, `bind_region`, `grab_input`). This module
//! holds what they take ([`GestureKind`], [`ScreenEdge`], [`GrabScope`]) and what their callbacks are handed ([`ChordEvent`],
//! [`PointerDrag`], [`GestureEvent`], [`PointerButton`]).
//!
//! These functions claim a chord and call back for each event: the compositor's claims, one for each call. A plugin that wants the input
//! matcher (a context for each seat, tiers, priority and decline, claims shared between bindings) uses `Gnoblin::input` of the object model.
//!
//! ```ignore
//! g.bind("<Super>Return", || { g.spawn("foot").ok(); })?;
//! g.bind_pointer("<Super>Button1", |drag| { /* move a window by drag.dx, drag.dy */ })?;
//! ```
#![allow(unsafe_code)]

use core::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::Ordering;

use crate::abi::{self as abi, GnoblinClaim, GnoblinClaimEvent, GnoblinStr};

use crate::callback::CallbackResult;
use crate::error::Result;
use crate::events::Slot;
use crate::gnoblin::{CALLS, Host, Subscription, drop_slot};
use crate::tree::Node;

/// The state a chord changed to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChordState {
    /// The chord went down.
    Press,
    /// The chord was released (a claim made with a grab hears it).
    Release,
    /// The key repeats while held.
    Repeat,
}

/// A claimed chord changed state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChordEvent {
    /// The chord as the compositor spells it after canonicalising what the plugin claimed.
    pub chord: String,
    /// What happened to it.
    pub state: ChordState,
}

impl ChordEvent {
    /// Whether the chord went down (a region: the pointer has rested in it for its dwell), as opposed to a release or a
    /// repeat. A page can test it without naming the state's type.
    #[must_use]
    pub fn pressed(&self) -> bool {
        self.state == ChordState::Press
    }
}

/// The phase of a pointer drag or a touchpad gesture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragPhase {
    /// The press (or the gesture's begin).
    Start,
    /// The pointer moved.
    Update,
    /// The button was released.
    End,
    /// The compositor ended it: the session locked, the claim went.
    Cancel,
}

impl DragPhase {
    fn parse(text: &str) -> DragPhase {
        match text {
            "start" | "begin" => DragPhase::Start,
            "end" => DragPhase::End,
            "cancel" | "cancelled" => DragPhase::Cancel,
            _ => DragPhase::Update,
        }
    }
}

/// One step of a pointer chord's drag (`<Super>Button1`): where the pointer is and how far it moved since the press.
#[derive(Clone, Debug, PartialEq)]
pub struct PointerDrag {
    /// Where in the drag this is.
    pub phase: DragPhase,
    /// The pointer's global place.
    pub x: f64,
    /// The pointer's global place.
    pub y: f64,
    /// Horizontal movement since the press.
    pub dx: f64,
    /// Vertical movement since the press.
    pub dy: f64,
    /// The chord's button number (1 left, 2 middle, 3 right, 8 back, 9 forward).
    pub button: i64,
    /// The chord's modifiers as the compositor spells them.
    pub modifiers: String,
    /// The input event's time in milliseconds.
    pub time: i64,
}

/// Which gesture a touchpad claim wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GestureKind {
    /// Fingers moving together.
    Swipe,
    /// Fingers moving apart or together.
    Pinch,
    /// Fingers resting on the touchpad without moving: a `begin`, then an `end` when they lift or a `cancel` when they
    /// start to move. Its steps report no movement.
    Hold,
}

/// The border of the screen a touchscreen swipe starts at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenEdge {
    /// The left border.
    Left,
    /// The right border.
    Right,
    /// The top border.
    Top,
    /// The bottom border.
    Bottom,
}

/// One step of a claimed touchpad gesture.
#[derive(Clone, Debug, PartialEq)]
pub struct GestureEvent {
    /// `swipe`, `pinch` or `hold`.
    pub kind: String,
    /// How many fingers.
    pub fingers: i64,
    /// Where in the gesture this is.
    pub phase: DragPhase,
    /// Horizontal movement.
    pub dx: f64,
    /// Vertical movement.
    pub dy: f64,
    /// A pinch's scale (1 at the start).
    pub scale: f64,
    /// A pinch's rotation in degrees.
    pub rotation: f64,
}

/// A button of a claimed pointer went down or up.
#[derive(Clone, Debug, PartialEq)]
pub struct PointerButton {
    /// The evdev button code (272 is the left button).
    pub button: i64,
    /// Whether it went down.
    pub pressed: bool,
    /// The pointer's global place.
    pub x: f64,
    /// The pointer's global place.
    pub y: f64,
    /// The input event's time in milliseconds.
    pub time: i64,
}

/// What an input grab takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrabScope {
    /// Every button, the motion and the wheel of every pointer.
    Pointer,
    /// Every key.
    Keyboard,
    /// Both.
    Both,
    /// Every touch point that goes down while the grab holds, until it lifts.
    Touch,
    /// Every drawing tablet tool that comes near while the grab holds, until it leaves.
    Tablet,
}

impl GrabScope {
    fn text(self) -> &'static str {
        match self {
            GrabScope::Pointer => "pointer",
            GrabScope::Keyboard => "keyboard",
            GrabScope::Both => "both",
            GrabScope::Touch => "touch",
            GrabScope::Tablet => "tablet",
        }
    }
}

/// What the core says about one event of a claim, borrowed for the callback.
struct RawClaim<'a> {
    kind: u32,
    state: &'a str,
    text: &'a str,
    fingers: i64,
    button: i64,
    x: f64,
    y: f64,
    dx: f64,
    dy: f64,
    scale: f64,
    rotation: f64,
    time: i64,
}

fn str_of<'a>(raw: &GnoblinStr) -> &'a str {
    if raw.ptr.is_null() || raw.len == 0 {
        return "";
    }
    // SAFETY: the core lends `len` bytes at `ptr` until the callback returns, and the callback's `'a` ends there.
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(raw.ptr, raw.len) }).unwrap_or("")
}

unsafe extern "C" fn claim_tramp<F: FnMut(&Host, &RawClaim<'_>)>(
    user: *mut c_void,
    event: *const GnoblinClaimEvent,
) -> i32 {
    CALLS.fetch_add(1, Ordering::Relaxed);
    // SAFETY: `user` is the `Box<Slot<F>>` leaked at registration, handed back unchanged on the plugin thread and not freed before
    // `drop_slot` runs.
    let slot = unsafe { &mut *user.cast::<Slot<F>>() };
    // SAFETY: the core passes a pointer valid until this callback returns, or null.
    let Some(event) = (unsafe { event.as_ref() }) else {
        return abi::E_ERR;
    };
    let raw = RawClaim {
        kind: event.kind,
        state: str_of(&event.state),
        text: str_of(&event.text),
        fingers: event.fingers,
        button: event.button,
        x: event.x,
        y: event.y,
        dx: event.dx,
        dy: event.dy,
        scale: event.scale,
        rotation: event.rotation,
        time: event.time,
    };
    match catch_unwind(AssertUnwindSafe(|| (slot.f)(&slot.g, &raw))) {
        Ok(()) => abi::E_OK,
        Err(_) => abi::E_PANIC,
    }
}

impl Host {
    /// Claims `spec` on the seat and calls `f` for each event of the claim, with the generation's handle.
    fn claim_raw<F>(&self, spec: &GnoblinClaim, f: Option<F>) -> Result<Subscription>
    where
        F: FnMut(&Host, &RawClaim<'_>) + 'static,
    {
        self.attach()?;
        let seat = self.main_seat()?;
        match f {
            Some(f) => {
                let slot = Box::into_raw(Box::new(Slot { f, g: self.clone() }));
                // SAFETY: `slot` is a leaked box the core hands back to `claim_tramp::<F>` and `drop_slot::<Slot<F>>`; on failure
                // the core has not adopted it and `adopt` reclaims it. `spec` and the strings it points at live across the call.
                let reg = unsafe {
                    (self.api().claim)(
                        self.ctx(),
                        seat.id().0,
                        spec,
                        Some(claim_tramp::<F>),
                        slot.cast(),
                        Some(drop_slot::<Slot<F>>),
                    )
                };
                self.adopt(reg, slot)
            }
            None => {
                // SAFETY: with no callback there is no `user` to adopt; `spec` and its strings live across the call.
                let reg =
                    unsafe { (self.api().claim)(self.ctx(), seat.id().0, spec, None, core::ptr::null_mut(), None) };
                self.adopt_bare(reg)
            }
        }
    }

    fn claim_spec(kind: u32, flags: u32, fingers: i64, subject: &str, device: &str, node: u64) -> GnoblinClaim {
        GnoblinClaim {
            size: size_of::<GnoblinClaim>() as u32,
            kind,
            flags,
            reserved: 0,
            fingers,
            subject: GnoblinStr::borrowed(subject),
            device: GnoblinStr::borrowed(device),
            node,
        }
    }

    /// Claims the key chord `chord` and calls `f` each time it is pressed, with this generation's handle. The compositor withholds
    /// the chord from every client. The chord is claimed on the plugin's seat, for every keyboard.
    ///
    /// `chord` is written either way: `Super+Return`, `Ctrl+Alt+Delete` (the spelling of the spec and of most plugin authors) or the
    /// compositor's own `<Super>Return`, `<Control><Alt>Delete`. It is claimed as it is written: the compositor's parser reads both
    /// spellings as one chord. `f` returns `()` or a `Result` (an `Err` is logged, see [`CallbackResult`](crate::CallbackResult)), so
    /// `|g| g.spawn("foot")` is a whole callback. A scroll direction with a modifier, `Super+ScrollDown`, is a chord too: it is pressed
    /// once for each notch the wheel turns that way, and that notch reaches no client.
    ///
    /// ```no_run
    /// # fn plugin(g: &gnoblin::Host) -> gnoblin::Result<()> {
    /// g.bind("Super+Return", |g| g.spawn("foot"))?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn bind<F, R>(&self, chord: &str, mut f: F) -> Result<Subscription>
    where
        F: FnMut(&Host) -> R + 'static,
        R: CallbackResult,
    {
        self.bind_events(chord, move |g, event| {
            if event.state == ChordState::Press {
                f(g).settle(g, "bind");
            }
        })
    }

    /// Claims a key chord (either spelling, see [`bind`](Host::bind)) and calls `f` for each press, release and repeat of it.
    pub fn bind_events<F, R>(&self, chord: &str, mut f: F) -> Result<Subscription>
    where
        F: FnMut(&Host, &ChordEvent) -> R + 'static,
        R: CallbackResult,
    {
        let spec = Self::claim_spec(abi::CLAIM_CHORD, abi::CLAIM_FLAG_GRAB, 0, chord, "", 0);
        self.claim_raw(
            &spec,
            Some(move |g: &Host, raw: &RawClaim<'_>| {
                if raw.kind != abi::CLAIM_EVENT_CHORD {
                    return;
                }
                let state = match raw.state {
                    "release" => ChordState::Release,
                    "repeat" => ChordState::Repeat,
                    _ => ChordState::Press,
                };
                f(
                    g,
                    &ChordEvent {
                        chord: raw.text.to_owned(),
                        state,
                    },
                )
                .settle(g, "bind");
            }),
        )
    }

    /// Claims a pointer chord (a chord that ends in `Button1` to `Button9`: `Super+Button1` or `<Super>Button1`) and calls `f` for
    /// each step of the drag. With exactly the chord's modifiers held, the press is withheld from clients.
    pub fn bind_pointer<F, R>(&self, chord: &str, mut f: F) -> Result<Subscription>
    where
        F: FnMut(&Host, &PointerDrag) -> R + 'static,
        R: CallbackResult,
    {
        let spec = Self::claim_spec(abi::CLAIM_CHORD, 0, 0, chord, "", 0);
        self.claim_raw(
            &spec,
            Some(move |g: &Host, raw: &RawClaim<'_>| {
                if raw.kind != abi::CLAIM_EVENT_POINTER_CHORD {
                    return;
                }
                f(
                    g,
                    &PointerDrag {
                        phase: DragPhase::parse(raw.state),
                        x: raw.x,
                        y: raw.y,
                        dx: raw.dx,
                        dy: raw.dy,
                        button: raw.button,
                        modifiers: raw.text.to_owned(),
                        time: raw.time,
                    },
                )
                .settle(g, "bind_pointer");
            }),
        )
    }

    /// Claims every touchpad gesture of `kind` with `fingers` contacts (2 to 5) and calls `f` for each step.
    pub fn bind_gesture<F, R>(&self, kind: GestureKind, fingers: u8, f: F) -> Result<Subscription>
    where
        F: FnMut(&Host, &GestureEvent) -> R + 'static,
        R: CallbackResult,
    {
        let name = match kind {
            GestureKind::Swipe => "swipe",
            GestureKind::Pinch => "pinch",
            GestureKind::Hold => "hold",
        };
        let spec = Self::claim_spec(abi::CLAIM_GESTURE, 0, i64::from(fingers), name, "", 0);
        self.claim_gesture_steps(&spec, "bind_gesture", f)
    }

    /// Claims every touchscreen gesture of `kind` (a swipe or a pinch; a touchscreen has no hold) made with `fingers` touch
    /// points (2 to 5), and with `edge` only a swipe that starts at that border of the screen, and calls `f` for each step.
    /// The clients that had the touch points lose them when the gesture begins; its movement is in logical pixels.
    ///
    /// ```no_run
    /// # fn plugin(g: &gnoblin::Host) -> gnoblin::Result<()> {
    /// use gnoblin::input::{GestureKind, ScreenEdge};
    /// g.bind_touch_gesture(GestureKind::Swipe, 2, Some(ScreenEdge::Left), |_, step| {
    ///     println!("{:?} {}", step.phase, step.dx);
    /// })?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn bind_touch_gesture<F, R>(
        &self,
        kind: GestureKind,
        fingers: u8,
        edge: Option<ScreenEdge>,
        f: F,
    ) -> Result<Subscription>
    where
        F: FnMut(&Host, &GestureEvent) -> R + 'static,
        R: CallbackResult,
    {
        let name = match kind {
            GestureKind::Swipe => "swipe",
            GestureKind::Pinch => "pinch",
            GestureKind::Hold => "hold",
        };
        let subject = match edge {
            None => name.to_owned(),
            Some(edge) => {
                let edge = match edge {
                    ScreenEdge::Left => "left",
                    ScreenEdge::Right => "right",
                    ScreenEdge::Top => "top",
                    ScreenEdge::Bottom => "bottom",
                };
                format!("{edge}\n{name}")
            }
        };
        let spec = Self::claim_spec(abi::CLAIM_TOUCH_GESTURE, 0, i64::from(fingers), &subject, "", 0);
        self.claim_gesture_steps(&spec, "bind_touch_gesture", f)
    }

    /// Makes the gesture claim `spec` and calls `f` with each step of a gesture it takes.
    fn claim_gesture_steps<F, R>(&self, spec: &GnoblinClaim, what: &'static str, mut f: F) -> Result<Subscription>
    where
        F: FnMut(&Host, &GestureEvent) -> R + 'static,
        R: CallbackResult,
    {
        self.claim_raw(
            spec,
            Some(move |g: &Host, raw: &RawClaim<'_>| {
                if raw.kind != abi::CLAIM_EVENT_GESTURE {
                    return;
                }
                f(
                    g,
                    &GestureEvent {
                        kind: raw.text.to_owned(),
                        fingers: raw.fingers,
                        phase: DragPhase::parse(raw.state),
                        dx: raw.dx,
                        dy: raw.dy,
                        scale: raw.scale,
                        rotation: raw.rotation,
                    },
                )
                .settle(g, what);
            }),
        )
    }

    /// Claims a corner or edge of the outputs (`top-left`, `top-right`, `bottom-left`, `bottom-right`, `top`, `bottom`,
    /// `left` or `right`) and calls `f` with a [`ChordState::Press`] once the pointer has rested there for `dwell_ms`
    /// milliseconds (0 to 10000), and a [`ChordState::Release`] when it leaves. The event's `chord` is the region. The pointer
    /// keeps moving and clients still hear it: a region takes nothing from them.
    ///
    /// ```no_run
    /// # fn plugin(g: &gnoblin::Host) -> gnoblin::Result<()> {
    /// use gnoblin::input::ChordState;
    /// g.bind_region("top-left", 150, |g, event| {
    ///     if event.state == ChordState::Press {
    ///         g.spawn("fuzzel").ok();
    ///     }
    /// })?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn bind_region<F, R>(&self, region: &str, dwell_ms: u32, mut f: F) -> Result<Subscription>
    where
        F: FnMut(&Host, &ChordEvent) -> R + 'static,
        R: CallbackResult,
    {
        let spec = Self::claim_spec(abi::CLAIM_REGION, 0, i64::from(dwell_ms), region, "", 0);
        self.claim_raw(
            &spec,
            Some(move |g: &Host, raw: &RawClaim<'_>| {
                if raw.kind != abi::CLAIM_EVENT_CHORD {
                    return;
                }
                let state = if raw.state == "release" {
                    ChordState::Release
                } else {
                    ChordState::Press
                };
                f(
                    g,
                    &ChordEvent {
                        chord: raw.text.to_owned(),
                        state,
                    },
                )
                .settle(g, "bind_region");
            }),
        )
    }

    /// Claims every pointer button of the pointers that report `device` (a name from the seat's `device`) and calls `f` for each
    /// press and release: the buttons reach no client or node while the claim stands.
    pub fn claim_pointer_buttons<F, R>(&self, device: &str, mut f: F) -> Result<Subscription>
    where
        F: FnMut(&Host, &PointerButton) -> R + 'static,
        R: CallbackResult,
    {
        let spec = Self::claim_spec(abi::CLAIM_POINTER, 0, 0, "", device, 0);
        self.claim_raw(
            &spec,
            Some(move |g: &Host, raw: &RawClaim<'_>| {
                if raw.kind != abi::CLAIM_EVENT_POINTER_BUTTON {
                    return;
                }
                f(
                    g,
                    &PointerButton {
                        button: raw.button,
                        pressed: raw.state == "press",
                        x: raw.x,
                        y: raw.y,
                        time: raw.time,
                    },
                )
                .settle(g, "claim_pointer_buttons");
            }),
        )
    }

    /// Makes the devices that report `device` binding-only: their keys reach no client and fire only the chords claimed for them or
    /// for every device, while the claim stands.
    pub fn claim_device(&self, device: &str) -> Result<Subscription> {
        let spec = Self::claim_spec(abi::CLAIM_DEVICE, 0, 0, "", device, 0);
        self.claim_raw::<fn(&Host, &RawClaim<'_>)>(&spec, None)
    }

    /// Takes the seat's pointer, keyboard, both, touch or tablets for `node`, a node of the plugin's own: while the grab stands, no
    /// client, claim or other node hears what it takes, and `node` hears it as events ([`Host::on_node_event`]). One grab at a time.
    pub fn grab_input(&self, node: &Node, scope: GrabScope) -> Result<Subscription> {
        self.grab_inputs(node, &[scope])
    }

    /// Takes every scope in `scopes` for `node` as one grab, as [`Host::grab_input`] takes one: `&[GrabScope::Pointer,
    /// GrabScope::Tablet]` takes the pointer and the tablets' tools together.
    pub fn grab_inputs(&self, node: &Node, scopes: &[GrabScope]) -> Result<Subscription> {
        let text = scopes.iter().map(|scope| scope.text()).collect::<Vec<_>>().join("+");
        let spec = Self::claim_spec(abi::CLAIM_GRAB, 0, 0, &text, "", node.id().0);
        self.claim_raw::<fn(&Host, &RawClaim<'_>)>(&spec, None)
    }
}
