//! What the seat's pointer is over (`SeatHandler::PointerFocus`): a surface, and the X11 window it belongs to when it is
//! an Xwayland one.
//!
//! Pointer events go to the surface either way: Smithay's own pointer target for an X11 window sends them to its surface
//! too. The X11 window is there for drag and drop. A drag over a Wayland surface speaks `wl_data_device` to that
//! surface's client, and a drag over an X11 window speaks XDND to that window through the X11 window manager
//! (Smithay's `DndFocus` for `X11Surface`): Xwayland does not take a Wayland drag on behalf of its windows, so with the
//! surface alone a Wayland drag over an X11 window entered nothing, and an X11 drag between two X11 windows ran into
//! the window manager's XDND proxy instead of the window under it.
//!
//! # Failure modes
//!
//! 1. **A Wayland drag cannot be dropped on an X11 window.** `a_wayland_drag_drops_on_an_x11_window`
//!    (gnoblin-bin `tests/modular/client_dnd.rs`).
//! 2. **Pointer input to an X11 window changes.** It does not: every pointer event is the surface's, as before.

use std::borrow::Cow;
use std::sync::Arc;

use smithay::backend::input::InputTime;
use smithay::input::Seat;
use smithay::input::dnd::{DndFocus, OfferData, Source};
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent, GesturePinchEndEvent,
    GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent, GestureSwipeUpdateEvent, MotionEvent,
    PointerTarget, RelativeMotionEvent,
};
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{IsAlive, Logical, Point, Serial};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::selection::data_device::WlOfferData;
use smithay::xwayland::xwm::X11Surface;
use smithay::xwayland::xwm::XwmOfferData;

use crate::State;

/// The surface the pointer is over, and the X11 window it belongs to when it is an Xwayland one.
#[derive(Clone, Debug, PartialEq)]
pub struct PointerFocus {
    surface: WlSurface,
    x11: Option<X11Surface>,
}

impl PointerFocus {
    /// The focus of a surface that is no X11 window's.
    #[must_use]
    pub(crate) const fn surface_only(surface: WlSurface) -> Self {
        Self { surface, x11: None }
    }

    /// The surface the pointer is over.
    #[must_use]
    pub(crate) const fn surface(&self) -> &WlSurface {
        &self.surface
    }
}

impl From<WlSurface> for PointerFocus {
    fn from(surface: WlSurface) -> Self {
        Self::surface_only(surface)
    }
}

impl State {
    /// The pointer focus of `surface`: with its X11 window when the surface is one of Xwayland's.
    pub(crate) fn pointer_focus_of(&self, surface: WlSurface) -> PointerFocus {
        let x11 = self.x11_surface_of(&surface);
        PointerFocus { surface, x11 }
    }

    /// The surface the pointer is over, if any.
    pub(crate) fn pointer_surface(&self) -> Option<WlSurface> {
        self.pointer.current_focus().map(|focus| focus.surface)
    }
}

impl IsAlive for PointerFocus {
    fn alive(&self) -> bool {
        self.surface.alive()
    }
}

impl WaylandFocus for PointerFocus {
    fn wl_surface(&self) -> Option<Cow<'_, WlSurface>> {
        Some(Cow::Borrowed(&self.surface))
    }
}

impl PointerTarget<State> for PointerFocus {
    fn enter(&self, seat: &Seat<State>, data: &mut State, event: &MotionEvent) {
        PointerTarget::enter(&self.surface, seat, data, event);
    }

    fn motion(&self, seat: &Seat<State>, data: &mut State, event: &MotionEvent) {
        PointerTarget::motion(&self.surface, seat, data, event);
    }

    fn relative_motion(&self, seat: &Seat<State>, data: &mut State, event: &RelativeMotionEvent) {
        PointerTarget::relative_motion(&self.surface, seat, data, event);
    }

    fn button(&self, seat: &Seat<State>, data: &mut State, event: &ButtonEvent) {
        PointerTarget::button(&self.surface, seat, data, event);
    }

    fn axis(&self, seat: &Seat<State>, data: &mut State, frame: AxisFrame) {
        PointerTarget::axis(&self.surface, seat, data, frame);
    }

    fn frame(&self, seat: &Seat<State>, data: &mut State) {
        PointerTarget::frame(&self.surface, seat, data);
    }

    fn leave(&self, seat: &Seat<State>, data: &mut State, serial: Serial, time: InputTime) {
        PointerTarget::leave(&self.surface, seat, data, serial, time);
    }

    fn gesture_swipe_begin(&self, seat: &Seat<State>, data: &mut State, event: &GestureSwipeBeginEvent) {
        PointerTarget::gesture_swipe_begin(&self.surface, seat, data, event);
    }

    fn gesture_swipe_update(&self, seat: &Seat<State>, data: &mut State, event: &GestureSwipeUpdateEvent) {
        PointerTarget::gesture_swipe_update(&self.surface, seat, data, event);
    }

    fn gesture_swipe_end(&self, seat: &Seat<State>, data: &mut State, event: &GestureSwipeEndEvent) {
        PointerTarget::gesture_swipe_end(&self.surface, seat, data, event);
    }

    fn gesture_pinch_begin(&self, seat: &Seat<State>, data: &mut State, event: &GesturePinchBeginEvent) {
        PointerTarget::gesture_pinch_begin(&self.surface, seat, data, event);
    }

    fn gesture_pinch_update(&self, seat: &Seat<State>, data: &mut State, event: &GesturePinchUpdateEvent) {
        PointerTarget::gesture_pinch_update(&self.surface, seat, data, event);
    }

    fn gesture_pinch_end(&self, seat: &Seat<State>, data: &mut State, event: &GesturePinchEndEvent) {
        PointerTarget::gesture_pinch_end(&self.surface, seat, data, event);
    }

    fn gesture_hold_begin(&self, seat: &Seat<State>, data: &mut State, event: &GestureHoldBeginEvent) {
        PointerTarget::gesture_hold_begin(&self.surface, seat, data, event);
    }

    fn gesture_hold_end(&self, seat: &Seat<State>, data: &mut State, event: &GestureHoldEndEvent) {
        PointerTarget::gesture_hold_end(&self.surface, seat, data, event);
    }
}

/// What a drag's target keeps of the offer it was made: a Wayland client's `wl_data_offer`, or an X11 window's XDND
/// exchange.
#[derive(Debug)]
pub enum PointerOffer<S: Source> {
    /// The offer a Wayland surface's client was made.
    Wayland(WlOfferData<S>),
    /// The XDND exchange with an X11 window.
    X11(XwmOfferData<S>),
}

impl<S: Source> OfferData for PointerOffer<S> {
    fn disable(&self) {
        match self {
            Self::Wayland(offer) => offer.disable(),
            Self::X11(offer) => offer.disable(),
        }
    }

    fn drop(&self) {
        match self {
            Self::Wayland(offer) => offer.drop(),
            Self::X11(offer) => offer.drop(),
        }
    }

    fn validated(&self) -> bool {
        match self {
            Self::Wayland(offer) => offer.validated(),
            Self::X11(offer) => offer.validated(),
        }
    }
}

impl DndFocus<State> for PointerFocus {
    type OfferData<S>
        = PointerOffer<S>
    where
        S: Source;

    fn enter<S: Source>(
        &self,
        data: &mut State,
        dh: &DisplayHandle,
        source: Arc<S>,
        seat: &Seat<State>,
        location: Point<f64, Logical>,
        serial: &Serial,
    ) -> Option<PointerOffer<S>> {
        match &self.x11 {
            Some(window) => DndFocus::enter(window, data, dh, source, seat, location, serial).map(PointerOffer::X11),
            None => DndFocus::enter(&self.surface, data, dh, source, seat, location, serial).map(PointerOffer::Wayland),
        }
    }

    fn motion<S: Source>(
        &self,
        data: &mut State,
        offer: Option<&mut PointerOffer<S>>,
        seat: &Seat<State>,
        location: Point<f64, Logical>,
        time: InputTime,
    ) {
        match &self.x11 {
            Some(window) => {
                if let Some(offer) = x11_offer(offer) {
                    DndFocus::motion(window, data, offer, seat, location, time);
                }
            }
            None => {
                if let Some(offer) = wayland_offer(offer) {
                    DndFocus::motion(&self.surface, data, offer, seat, location, time);
                }
            }
        }
    }

    fn leave<S: Source>(&self, data: &mut State, offer: Option<&mut PointerOffer<S>>, seat: &Seat<State>) {
        match &self.x11 {
            Some(window) => {
                if let Some(offer) = x11_offer(offer) {
                    DndFocus::leave(window, data, offer, seat);
                }
            }
            None => {
                if let Some(offer) = wayland_offer(offer) {
                    DndFocus::leave(&self.surface, data, offer, seat);
                }
            }
        }
    }

    fn drop<S: Source>(&self, data: &mut State, offer: Option<&mut PointerOffer<S>>, seat: &Seat<State>) {
        match &self.x11 {
            Some(window) => {
                if let Some(offer) = x11_offer(offer) {
                    DndFocus::drop(window, data, offer, seat);
                }
            }
            None => {
                if let Some(offer) = wayland_offer(offer) {
                    DndFocus::drop(&self.surface, data, offer, seat);
                }
            }
        }
    }
}

/// A drag's offer as an X11 window's XDND exchange: `Some(None)` for no offer, `None` for a Wayland client's offer, which
/// an X11 target never holds (the drag entered it as a Wayland surface).
fn x11_offer<S: Source>(offer: Option<&mut PointerOffer<S>>) -> Option<Option<&mut XwmOfferData<S>>> {
    match offer {
        None => Some(None),
        Some(PointerOffer::X11(offer)) => Some(Some(offer)),
        Some(PointerOffer::Wayland(_)) => None,
    }
}

/// A drag's offer as a Wayland client's: `Some(None)` for no offer, `None` for an X11 window's exchange.
fn wayland_offer<S: Source>(offer: Option<&mut PointerOffer<S>>) -> Option<Option<&mut WlOfferData<S>>> {
    match offer {
        None => Some(None),
        Some(PointerOffer::Wayland(offer)) => Some(Some(offer)),
        Some(PointerOffer::X11(_)) => None,
    }
}
