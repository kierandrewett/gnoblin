//! The seat's pointer while a plugin drags a window that a client asked to move or resize.
//!
//! `xdg_toplevel.move` and `xdg_toplevel.resize`, and an X11 client's `_NET_WM_MOVERESIZE` through Xwayland, ask the
//! compositor to start a user gesture with the press that holds the pointer. The plugin that decides for the window runs
//! the drag (`State::window_request_to_plugin`); this module is the seat's part of it, which is the protocol's and moves no window: the press stops being the client's. The pointer leaves the
//! client's surface as the request arrives, so the client is told `wl_pointer.leave` before the drag's first motion, and
//! no client hears the pointer's motion, buttons, scrolling or gestures until the last button is released. Then the
//! pointer is given the surface it is over at that moment, which is told `enter` (`State::input`). The keyboard stays
//! where it was.
//!
//! While the drag holds the pointer, the pointer shows the theme's `grabbing` hand for a move and the resize arrow of
//! the edges a resize names, and no client's cursor request is drawn: the seat still lets the client whose press
//! started the drag set the cursor (Smithay allows it the cursor of a grab its press started, for drag and drop). At the
//! release the seat's arrow is back, until the client the pointer enters sets its own.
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
//! 4. **The pointer disappears for the drag.** The client that lost the pointer may still set the cursor, and a cursor it
//!    sets then is not drawn; the drag's shape is, in every frame until the release, and the client's own again once it
//!    sets one on entering: `a_move_request_draws_the_grabbing_cursor_for_the_whole_drag`,
//!    `a_resize_request_draws_the_resize_cursor_of_its_edge_for_the_whole_drag` and, with GTK 4,
//!    `a_gtk4_window_dragged_by_its_header_bar_and_its_border_keeps_the_pointer_drawn` (the same file).
//! 5. **A plugin's node under the pointer turns the arrow back.** The window lags behind a fast drag, so the pointer crosses
//!    nodes of the plugin's, which may write the cursor shape or image there. The drag's shape stands over them for the whole
//!    drag; only a plugin that hides the cursor outranks it:
//!    `a_resize_request_keeps_its_arrow_over_what_a_plugin_writes_to_the_cursor` (`tests/cursor_shape.rs`).

use gnoblin_wayland_protocols::zwp_pointer_constraints_v1::PointerConstraintsExt as _;
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, CursorIcon, CursorImageStatus, Focus, GestureHoldBeginEvent, GestureHoldEndEvent,
    GesturePinchBeginEvent, GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent,
    GestureSwipeEndEvent, GestureSwipeUpdateEvent, GrabStartData, MotionEvent, PointerGrab, PointerInnerHandle,
    RelativeMotionEvent,
};
use smithay::utils::{Logical, Point, Serial};

use crate::State;
use crate::pointer_focus::PointerFocus;
use crate::tree_frame::RequestEdge;

impl State {
    /// Takes the pointer from the surface that has it, for the drag a client's request started with the press that
    /// `serial` and `start_data` name, until the last button is released. The pointer shows `cursor` until then.
    pub(crate) fn hold_pointer_for_request_drag(
        &mut self,
        serial: Serial,
        start_data: GrabStartData<State>,
        cursor: CursorIcon,
    ) {
        let pointer = self.pointer.clone();
        pointer.set_grab(self, RequestDragGrab { start_data }, serial, Focus::Clear);
        self.show_cursor_image(CursorImageStatus::Named(cursor));
        self.request_drag_cursor = Some(cursor);
        self.update_pointer_constraints();
    }

    /// Whether a drag a client's request started holds the pointer.
    pub(crate) fn request_drag_holds_pointer(&self) -> bool {
        self.pointer
            .with_grab(|_, grab| grab.is::<RequestDragGrab>())
            .unwrap_or(false)
    }
}

/// The theme cursor a resize from `edge` shows: the arrow of that side or corner, as a frame's resize handle shows it, and
/// the arrow of no side for a resize that names none.
pub(crate) const fn resize_cursor(edge: Option<RequestEdge>) -> CursorIcon {
    match edge {
        Some(RequestEdge::Top) => CursorIcon::NResize,
        Some(RequestEdge::Bottom) => CursorIcon::SResize,
        Some(RequestEdge::Left) => CursorIcon::WResize,
        Some(RequestEdge::Right) => CursorIcon::EResize,
        Some(RequestEdge::TopLeft) => CursorIcon::NwResize,
        Some(RequestEdge::TopRight) => CursorIcon::NeResize,
        Some(RequestEdge::BottomLeft) => CursorIcon::SwResize,
        Some(RequestEdge::BottomRight) => CursorIcon::SeResize,
        None => CursorIcon::Default,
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

    fn unset(&mut self, data: &mut State) {
        // The seat's arrow, as when a client loses the pointer: the client the pointer enters next sets its own.
        data.request_drag_cursor = None;
        data.show_cursor_image(CursorImageStatus::default_named());
    }
}
