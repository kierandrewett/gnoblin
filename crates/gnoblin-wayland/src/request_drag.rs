//! The seat's pointer while a plugin drags a window that a client asked to move or resize.
//!
//! `xdg_toplevel.move` and `xdg_toplevel.resize` ask the compositor to start a user gesture with the press that holds the
//! pointer. The plugin that decides for the window runs the drag (`State::request_to_plugin`); this module is the seat's
//! part of it, which is the protocol's and moves no window: the press stops being the client's. The pointer leaves the
//! client's surface as the request arrives, so the client is told `wl_pointer.leave` before the drag's first motion, and
//! no client hears the pointer's motion, buttons, scrolling or gestures until the last button is released. Then the
//! pointer is given the surface it is over at that moment, which is told `enter` (`State::input`). The keyboard stays
//! where it was.
//!
//! # Failure modes
//!
//! 1. **The client keeps the pointer through the drag.** It hears every motion of the drag with its button down and
//!    takes it for a drag of its own, and it never learns the drag ended. Covered by
//!    `a_move_request_takes_the_pointer_until_the_release` and `a_resize_request_takes_the_pointer_until_the_release`
//!    (gnoblin-bin `tests/modular/request_drags.rs`).
//! 2. **The pointer is not given back.** The release ends the hold and the surface under the pointer is entered at
//!    once, in the same tests.
//! 3. **The release reaches the client.** It does not: the client was told `leave`, so the press it saw is over.

use gnoblin_wayland_protocols::zwp_pointer_constraints_v1::PointerConstraintsExt as _;
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, Focus, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
    GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent,
    GestureSwipeUpdateEvent, GrabStartData, MotionEvent, PointerGrab, PointerInnerHandle, RelativeMotionEvent,
};
use smithay::utils::{Logical, Point, Serial};

use crate::State;
use crate::pointer_focus::PointerFocus;

impl State {
    /// Takes the pointer from the surface that has it, for the drag a client's request started with the press that
    /// `serial` and `start_data` name, until the last button is released.
    pub(crate) fn hold_pointer_for_request_drag(&mut self, serial: Serial, start_data: GrabStartData<State>) {
        let pointer = self.pointer.clone();
        pointer.set_grab(self, RequestDragGrab { start_data }, serial, Focus::Clear);
        self.update_pointer_constraints();
    }

    /// Whether a drag a client's request started holds the pointer.
    pub(crate) fn request_drag_holds_pointer(&self) -> bool {
        self.pointer
            .with_grab(|_, grab| grab.is::<RequestDragGrab>())
            .unwrap_or(false)
    }
}

/// The pointer's grab while a drag a client's request started holds it: no surface has the pointer, and the grab ends
/// when the last button is released.
struct RequestDragGrab {
    /// The press that asked for the drag.
    start_data: GrabStartData<State>,
}

impl PointerGrab<State> for RequestDragGrab {
    fn motion(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        _focus: Option<(PointerFocus, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        handle.motion(data, None, event);
    }

    fn relative_motion(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        _focus: Option<(PointerFocus, Point<f64, Logical>)>,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(data, None, event);
    }

    fn button(&mut self, data: &mut State, handle: &mut PointerInnerHandle<'_, State>, event: &ButtonEvent) {
        handle.button(data, event);
        if handle.current_pressed().is_empty() {
            handle.unset_grab(self, data, event.serial, event.time, false);
        }
    }

    fn axis(&mut self, data: &mut State, handle: &mut PointerInnerHandle<'_, State>, details: AxisFrame) {
        handle.axis(data, details);
    }

    fn frame(&mut self, data: &mut State, handle: &mut PointerInnerHandle<'_, State>) {
        handle.frame(data);
    }

    fn gesture_swipe_begin(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureSwipeBeginEvent,
    ) {
        handle.gesture_swipe_begin(data, event);
    }

    fn gesture_swipe_update(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureSwipeUpdateEvent,
    ) {
        handle.gesture_swipe_update(data, event);
    }

    fn gesture_swipe_end(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureSwipeEndEvent,
    ) {
        handle.gesture_swipe_end(data, event);
    }

    fn gesture_pinch_begin(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GesturePinchBeginEvent,
    ) {
        handle.gesture_pinch_begin(data, event);
    }

    fn gesture_pinch_update(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GesturePinchUpdateEvent,
    ) {
        handle.gesture_pinch_update(data, event);
    }

    fn gesture_pinch_end(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GesturePinchEndEvent,
    ) {
        handle.gesture_pinch_end(data, event);
    }

    fn gesture_hold_begin(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureHoldBeginEvent,
    ) {
        handle.gesture_hold_begin(data, event);
    }

    fn gesture_hold_end(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureHoldEndEvent,
    ) {
        handle.gesture_hold_end(data, event);
    }

    fn start_data(&self) -> &GrabStartData<State> {
        &self.start_data
    }

    fn unset(&mut self, _data: &mut State) {}
}
