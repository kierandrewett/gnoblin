//! `gnoblin-wayland-xdg-shell`: toplevels, popups, configure and acknowledge, as the state answers them.
//!
//! The crate holds the global; the handler is here because every answer is a window-manager decision.
//!
//! A toplevel is taken into management when the client creates it, and it takes
//! focus when it first commits a buffer: focus follows the map, which is what the
//! window manager's activation event describes and what a person sees.
//!
//! ## Configure ordering
//!
//! The initial configure is sent during the client's first commit, not when the
//! toplevel is created. xdg-shell says the compositor answers the first commit of a
//! surface with its initial configure, and a configure sent before that commit is
//! out of order for a client that has not committed yet. Later configures — a
//! maximise, a resize, an output change — are sent as soon as the window manager
//! asks for them.
//!
//! ## Popups
//!
//! A popup is tracked by Smithay's popup manager so a parentless popup is remembered
//! until it has a parent, and a popup's initial configure is sent on its own first
//! commit. Grabs, the popup under the pointer and dismissal are in `popup.rs`.

use smithay::desktop::{PopupKind, find_popup_root_surface, get_popup_toplevel_coords};
use smithay::input::pointer::CursorIcon;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_seat;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle, Serial, Size};
use smithay::wayland::shell::xdg::{
    Configure, PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
};

use crate::State;
use crate::observation::{MenuAnchor, MenuSource};
use crate::request_drag::resize_cursor;
use crate::state::xdg_geometry;
use crate::tree_frame::{RequestEdge, TreeRequest};
use gnoblin_wayland_types::window::WindowRequest;

use crate::log;

impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    /// The client asks for the compositor's window menu at a point on its surface.
    ///
    /// The request is honoured only with a serial the session handed to this client on
    /// an input event, which is the protocol's rule against a client opening menus on its
    /// own. A serial the session never issued, or one that has aged out, is ignored with
    /// a debug log, and nothing is shown, whether the plugin host holds the tree or not: a menu takes
    /// the keyboard, so an unchecked request would let a client steal it. The point is
    /// surface-local, so it is shifted by the window's own origin, less where its geometry starts
    /// in the surface, to give the output position the menu is anchored at. A plugin that holds the
    /// tree hears it as a `menu` request on the window's node, with that anchor.
    fn show_window_menu(
        &mut self,
        surface: ToplevelSurface,
        _seat: wl_seat::WlSeat,
        serial: Serial,
        location: Point<i32, Logical>,
    ) {
        if !self.activation.issued(u32::from(serial)) {
            log::debug!(
                area = "xdg",
                serial = u32::from(serial),
                "a window menu with an unissued serial was ignored"
            );
            return;
        }
        let Some(window) = self.window_of(surface.wl_surface()) else {
            log::debug!(area = "xdg", "a window menu for an unmanaged surface was ignored");
            return;
        };
        let Some(origin) = self.geometry_of(window) else {
            log::debug!(area = "xdg", ?window, "a window menu for a closed window was ignored");
            return;
        };
        // The point is on the surface, and the window's origin is its geometry's, so the surface starts that far
        // up and left of it.
        let offset = xdg_geometry(surface.wl_surface()).map_or(Point::from((0, 0)), |geometry| geometry.loc);
        let anchor = MenuAnchor::point(origin.x - offset.x + location.x, origin.y - offset.y + location.y);
        self.request_window_menu(window, anchor, MenuSource::Client);
    }

    fn client_pong(&mut self, client: smithay::wayland::shell::xdg::ShellClient) {
        self.record_pong(&client);
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        // The configure is sent on the first commit, not here: see the module
        // documentation.
        self.toplevel_created(surface);
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.seat_figures.mark_stale();
        self.unconstrain_popup(&surface);
        if let Err(error) = self.popups.track_popup(PopupKind::Xdg(surface)) {
            log::warn!(area = "xdg", ?error, "a popup could not be tracked");
        }
    }

    fn reposition_request(&mut self, surface: PopupSurface, positioner: PositionerState, token: u32) {
        surface.with_pending_state(|state| {
            state.positioner = positioner;
        });
        self.unconstrain_popup(&surface);
        surface.send_repositioned(token);
    }

    fn grab(&mut self, surface: PopupSurface, seat: wl_seat::WlSeat, serial: Serial) {
        self.grab_popup(surface, &seat, serial);
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        self.toplevel_request(&surface, WindowRequest::Maximise(true));
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        self.toplevel_request(&surface, WindowRequest::Maximise(false));
    }

    fn fullscreen_request(&mut self, surface: ToplevelSurface, _output: Option<WlOutput>) {
        self.toplevel_request(&surface, WindowRequest::Fullscreen(true));
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        self.toplevel_request(&surface, WindowRequest::Fullscreen(false));
    }

    fn minimize_request(&mut self, surface: ToplevelSurface) {
        self.toplevel_request(&surface, WindowRequest::Minimise(true));
    }

    fn move_request(&mut self, surface: ToplevelSurface, _seat: wl_seat::WlSeat, _serial: Serial) {
        if self.client_drag_holds_pointer("move") {
            return;
        }
        // The drag is the plugin's. With no plugin nothing answers the request, so the window does not move.
        self.request_to_plugin(surface.wl_surface(), TreeRequest::Move, CursorIcon::Grabbing);
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        _seat: wl_seat::WlSeat,
        _serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        if self.client_drag_holds_pointer("resize") {
            return;
        }
        // The resize is the plugin's, from the edge the client named. With no plugin nothing answers the request, so the
        // window keeps its size.
        let edge = named_edge(edges);
        self.request_to_plugin(surface.wl_surface(), TreeRequest::Resize(edge), resize_cursor(edge));
    }

    fn ack_configure(&mut self, surface: WlSurface, configure: Configure) {
        // The acknowledgement is the client's confirmation of a configure. Nothing
        // waits on it: an unacknowledged configure costs that client its own
        // window, and the compositor keeps serving every other one.
        let serial = match configure {
            Configure::Toplevel(toplevel) => toplevel.serial,
            Configure::Popup(popup) => popup.serial,
        };
        log::debug!(area = "xdg", serial = ?serial, surface = ?surface.id(), "configure acknowledged");
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        self.toplevel_destroyed(&surface);
    }

    fn parent_changed(&mut self, surface: ToplevelSurface) {
        if let Some(window) = self.window_of(surface.wl_surface()) {
            self.sync_window_role(window);
        }
    }

    fn popup_destroyed(&mut self, surface: PopupSurface) {
        log::trace!(area = "xdg", surface = ?surface.wl_surface().id(), "popup destroyed");
        self.popup_gone(&surface);
    }
}

/// The side or corner `xdg_toplevel.resize`'s `edges` name: none for `none` and for a value the protocol does not define.
const fn named_edge(edges: xdg_toplevel::ResizeEdge) -> Option<RequestEdge> {
    match edges {
        xdg_toplevel::ResizeEdge::Top => Some(RequestEdge::Top),
        xdg_toplevel::ResizeEdge::Bottom => Some(RequestEdge::Bottom),
        xdg_toplevel::ResizeEdge::Left => Some(RequestEdge::Left),
        xdg_toplevel::ResizeEdge::Right => Some(RequestEdge::Right),
        xdg_toplevel::ResizeEdge::TopLeft => Some(RequestEdge::TopLeft),
        xdg_toplevel::ResizeEdge::TopRight => Some(RequestEdge::TopRight),
        xdg_toplevel::ResizeEdge::BottomLeft => Some(RequestEdge::BottomLeft),
        xdg_toplevel::ResizeEdge::BottomRight => Some(RequestEdge::BottomRight),
        _ => None,
    }
}

impl State {
    /// Tells the popup manager about a commit and sends a popup's initial configure.
    pub(crate) fn popup_committed(&mut self, surface: &WlSurface) {
        let Some(PopupKind::Xdg(popup)) = self.popups.find_popup(surface) else {
            return;
        };
        // A popup with pixels is drawn as a node of its window's surface tree, so its commit damages exactly where
        // it is drawn when the tree is next built. A popup that is not drawn on any output (it has no buffer yet,
        // or hangs wholly off the outputs) damages nothing, and its frame callback is answered at the end of the
        // iteration instead, so a client that paces a menu by it still draws it.
        self.callbacks_due = true;
        if popup.is_initial_configure_sent() {
            return;
        }
        if let Err(error) = popup.send_configure() {
            log::warn!(area = "xdg", ?error, "a popup configure could not be sent");
        }
    }

    /// Hands a toplevel's request to whoever decides it: the plugin, or the window manager when none is attached.
    fn toplevel_request(&mut self, surface: &ToplevelSurface, request: WindowRequest) {
        if let Some(window) = self.window_of(surface.wl_surface()) {
            self.window_request(window, request);
        }
    }

    /// Moves a popup inside its output.
    ///
    /// A positioner places a popup relative to its parent's window geometry; the
    /// result is clamped to the monitor the parent is on, so a menu opened at the
    /// bottom of the screen flips up instead of hanging off the edge. A popup whose
    /// root is a layer surface is clamped to that surface's own rectangle instead: a
    /// bar's menu belongs over the bar, not over the whole monitor.
    pub(crate) fn unconstrain_popup(&mut self, popup: &PopupSurface) {
        if let Some(geometry) = self.popup_geometry(popup) {
            popup.with_pending_state(|state| state.geometry = geometry);
        }
    }

    /// Where [`State::unconstrain_popup`] puts a popup: its positioner's place, or the place a plugin that placed it asked
    /// for, either way adjusted as the positioner's `constraint_adjustment` says so it stays on the monitor. `None` while
    /// the popup has no root or its window is gone.
    pub(crate) fn popup_geometry(&self, popup: &PopupSurface) -> Option<Rectangle<i32, Logical>> {
        let Ok(root) = find_popup_root_surface(&PopupKind::Xdg(popup.clone())) else {
            log::trace!(area = "xdg", "a popup has no root surface yet");
            return None;
        };
        let (rectangle, origin) = match (self.window_of(&root), self.layer_rect(&root)) {
            (Some(window), _) => {
                let (geometry, monitor) = (self.geometry_of(window)?, self.monitor_of(window)?);
                (
                    Rectangle::new(
                        Point::from((monitor.x, monitor.y)),
                        Size::from((monitor.width as i32, monitor.height as i32)),
                    ),
                    Point::from((geometry.x, geometry.y)),
                )
            }
            (None, Some(rect)) => (
                Rectangle::new(
                    Point::from((rect.x, rect.y)),
                    Size::from((rect.width as i32, rect.height as i32)),
                ),
                Point::from((rect.x, rect.y)),
            ),
            (None, None) => return None,
        };
        let mut target = rectangle;
        target.loc -= get_popup_toplevel_coords(&PopupKind::Xdg(popup.clone()));
        target.loc -= origin;
        // A plugin that placed the popup asked for a place of its own: the positioner is moved so that place is where it
        // starts, and its constraint adjustment then keeps the popup on the monitor as the client asked.
        let wanted = self.popup_override_place(popup);
        Some(popup.with_pending_state(|state| {
            let mut positioner = state.positioner;
            if let Some(wanted) = wanted {
                positioner.offset += wanted - positioner.get_geometry().loc;
            }
            positioner.get_unconstrained_geometry(target)
        }))
    }
}
