//! Popups: where the pointer finds them, how a grab holds the seat, and when one is dismissed.
//!
//! An `xdg_popup` is placed by its positioner relative to the window geometry of its parent, and a popup may be
//! the parent of another. The pointer reaches a popup wherever it is, including outside the window it belongs to:
//! a menu opened at the edge of a window hangs past it, and a pointer over the part that hangs is over the menu.
//! A popup is above its own window and above every popup beneath it in the tree, and a window above that window
//! covers both.
//!
//! A popup that asked for a grab takes the keyboard, and the pointer follows the client: a press that lands on
//! another client dismisses the grab, children first. Smithay's `PopupGrab` is the mechanism, and what this module
//! adds is the rule that is the compositor's own: a window that takes keyboard focus from the popup's window ends
//! the grab, because the popup would otherwise stay open over a window nobody can see it belongs to.
//!
//! A popup is drawn as a node under its window's node (`surface_tree.rs`), at the position the compositor last
//! configured it at: the same position the pointer finds it from. The compositor answers its frame callbacks too,
//! because a client that paces a menu by them would never draw it otherwise.

use smithay::backend::input::InputTime;
use smithay::desktop::utils::under_from_surface_tree;
use smithay::desktop::{PopupGrab, PopupKeyboardGrab, PopupKind, PopupPointerGrab, PopupUngrabStrategy};
use smithay::desktop::{PopupManager, WindowSurfaceType, find_popup_root_surface};
use smithay::input::Seat;
use smithay::input::pointer::{Focus, MotionEvent};
use smithay::reexports::wayland_server::protocol::wl_seat::WlSeat;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{IsAlive, Logical, Point, SERIAL_COUNTER, Serial};
use smithay::wayland::compositor::{get_parent, get_role, with_states};
use smithay::wayland::shell::xdg::{PopupSurface, SurfaceCachedState, XDG_POPUP_ROLE, XdgPopupSurfaceData};

use gnoblin_backend::render::compose::TreeOwner;
use gnoblin_types::{NodeId, Rect, WindowId};

use crate::State;
use crate::log;

/// A popup grab the seat holds, with the surface of the window its popups hang from.
pub(crate) struct HeldGrab {
    /// The surface at the root of the popup chain: the window's, or a layer surface's.
    root: WlSurface,
    grab: PopupGrab<State>,
}

/// Where a popup's window geometry starts, relative to its parent's, as the compositor last configured it.
///
/// The configured position is the one that counts for finding the popup: the compositor decided it and told the
/// client, and a client that was told to move a popup draws it there from its next commit. Waiting for the client's
/// acknowledgement or commit would leave the pointer hitting the old place for the round trip between them. A popup
/// the plugin placed that is not reactive is the exception: it may not be configured again, so the place the plugin put
/// it at is the one that counts.
fn configured_location(surface: &WlSurface) -> Point<i32, Logical> {
    // A popup the plugin placed that its client was not told of (a positioner that is not reactive may not be
    // reconfigured) is where the plugin put it: that is what the screen shows, so it is what the pointer finds.
    if let Some(place) = crate::surface_override::plugin_place(surface) {
        return place;
    }
    with_states(surface, |states| {
        states
            .data_map
            .get::<XdgPopupSurfaceData>()
            .and_then(|data| Some(data.lock().ok()?.current_server_state().geometry.loc))
            .unwrap_or_default()
    })
}

/// A popup's window geometry origin relative to its root's window geometry origin: its own location plus that of
/// each popup it hangs from.
fn location_in_root(popup: &PopupSurface) -> Point<i32, Logical> {
    let mut total = configured_location(popup.wl_surface());
    let mut parent = popup.get_parent_surface();
    while let Some(surface) = parent.filter(|surface| get_role(surface) == Some(XDG_POPUP_ROLE)) {
        total += configured_location(&surface);
        parent = with_states(&surface, |states| {
            states
                .data_map
                .get::<XdgPopupSurfaceData>()
                .and_then(|data| data.lock().ok()?.parent.clone())
        });
    }
    total
}

/// The origin of a toplevel's xdg window geometry in its own surface, which is where a popup's position is
/// measured from.
fn geometry_origin(surface: &WlSurface) -> Point<i32, Logical> {
    with_states(surface, |states| {
        states
            .cached_state
            .get::<SurfaceCachedState>()
            .current()
            .geometry
            .map(|geometry| geometry.loc)
            .unwrap_or_default()
    })
}

/// Whether a popup of `root` that has been configured asked to be placed again as its parent moves.
fn has_reactive_popup(root: &WlSurface) -> bool {
    PopupManager::popups_for_surface(root).any(|(popup, _)| {
        matches!(&popup, PopupKind::Xdg(xdg)
            if xdg.is_initial_configure_sent() && xdg.with_pending_state(|state| state.positioner.reactive))
    })
}

/// Where a popup's surface starts, relative to the origin of the surface its window's toplevel is drawn from: the
/// toplevel's window geometry origin, plus the popup's configured position and those of the popups it hangs from,
/// less the popup's own window geometry origin in its surface.
pub(crate) fn popup_origin(root: &WlSurface, popup: &PopupKind, xdg: &PopupSurface) -> Point<i32, Logical> {
    geometry_origin(root) + location_in_root(xdg) - popup.geometry().loc
}

impl State {
    /// The popup surface under a global position, topmost first, with its origin in global coordinates, in the
    /// shape [`State::surface_under`] answers.
    ///
    /// Windows are walked from the top of the stack down to `ceiling`, the window the scene picked under the
    /// point (every window when none is). A window above the picked one that does not hold the point still
    /// answers for its popups, which hang past its edge; one beneath it never does.
    pub(crate) fn popup_under(
        &self,
        position: Point<f64, Logical>,
        ceiling: Option<WindowId>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        for window in self.composer.window_stack() {
            if self.window_is_pickable(window)
                && let Some(hit) = self.window_popup_under(window, position)
            {
                return Some(hit);
            }
            if Some(window) == ceiling {
                break;
            }
        }
        None
    }

    /// The popup surface under a global position that is drawn above the plugin's node `node` there, in the shape
    /// [`State::surface_under`] answers. A popup hangs past its window, so the window does not hide the plugin's nodes beneath
    /// it there; the popup, drawn above its window, covers those its window is above.
    pub(crate) fn popup_over_node(
        &self,
        position: Point<f64, Logical>,
        node: NodeId,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        self.composer.window_stack().into_iter().find_map(|window| {
            if !self.window_is_pickable(window) {
                return None;
            }
            let (surface, origin) = self.window_popup_under(window, position)?;
            self.composer
                .surface_above_node(TreeOwner::Window(window), crate::surface_tree::key_of(&surface), node)
                .then_some((surface, origin))
        })
    }

    /// The popup of one window under a global position, if any.
    fn window_popup_under(
        &self,
        window: WindowId,
        position: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        // A window with a surface the plugin placed or hid is picked from the order the scene draws its surfaces in.
        if self.owner_has_surface_overrides(TreeOwner::Window(window)) {
            return self.plugin_surface_under(TreeOwner::Window(window), position, true);
        }
        let root = self.windows.get(&window)?.surface.wl_surface()?;
        // The window's frame is its window geometry, and a popup is placed from the surface's own origin, which starts
        // the geometry's offset up and left of the frame.
        let frame = self.composer.window_frame(window)?;
        let geometry = geometry_origin(&root);
        let origin = Point::<i32, Logical>::from((frame.x - geometry.x, frame.y - geometry.y));
        let inside = Point::<f64, Logical>::from((position.x - f64::from(origin.x), position.y - f64::from(origin.y)));
        for (popup, _) in PopupManager::popups_for_surface(&root) {
            let PopupKind::Xdg(xdg) = &popup else {
                continue;
            };
            let at = popup_origin(&root, &popup, xdg);
            if let Some((surface, offset)) =
                under_from_surface_tree(popup.wl_surface(), inside, at, WindowSurfaceType::ALL)
            {
                let global =
                    Point::<f64, Logical>::from((f64::from(origin.x + offset.x), f64::from(origin.y + offset.y)));
                return Some((surface, global));
            }
        }
        None
    }

    /// The window the seat's keyboard focus belongs to: the focused surface's own window, or, for a popup that
    /// holds the keyboard under a grab, the window the popup hangs from.
    pub(crate) fn keyboard_focus_window(&self) -> Option<WindowId> {
        let surface = self.keyboard.current_focus()?;
        let root = self
            .popups
            .find_popup(&surface)
            .and_then(|popup| find_popup_root_surface(&popup).ok())
            .unwrap_or(surface);
        self.window_of(&root)
    }

    /// A window or a layer surface moved or changed size: its reactive popups are placed again against the new geometry,
    /// and the client is told where they went. A popup that did not ask to be reactive stays where it was put.
    pub(crate) fn reposition_reactive_popups(&mut self, owner: TreeOwner) {
        let Some(root) = self.tree_root_surface(owner) else {
            return;
        };
        for (popup, _) in PopupManager::popups_for_surface(&root) {
            let PopupKind::Xdg(xdg) = popup else {
                continue;
            };
            if !xdg.is_initial_configure_sent() || !xdg.with_pending_state(|state| state.positioner.reactive) {
                continue;
            }
            self.unconstrain_popup(&xdg);
            if let Err(error) = xdg.send_pending_configure() {
                log::debug!(area = "xdg", ?error, "a reactive popup could not be moved");
            }
        }
        self.mark_surface_tree_dirty(owner);
    }

    /// Places the reactive popups of each window drawn somewhere else than when this last looked, whatever moved it. The record's
    /// decisions place them as they apply; a plugin that holds the tree moves and sizes a window by writing its node (a drag, a
    /// layout, an animation), which only the rectangle the window is drawn at shows.
    pub(crate) fn follow_popup_parents(&mut self) {
        let moved: Vec<(WindowId, Rect)> = self
            .windows
            .iter()
            .filter_map(|(window, entry)| {
                let rect = self.geometry_of(*window)?;
                (entry.popup_parent != Some(rect)).then_some((*window, rect))
            })
            .collect();
        for (window, rect) in moved {
            let Some(entry) = self.windows.get_mut(&window) else {
                continue;
            };
            entry.popup_parent = Some(rect);
            if entry.surface.wl_surface().is_some_and(|root| has_reactive_popup(&root)) {
                self.reposition_reactive_popups(TreeOwner::Window(window));
            }
        }
    }

    /// An `xdg_popup.grab`: the popup takes the keyboard and the pointer follows its client.
    ///
    /// The request is honoured when the serial is the one of an input event the client was given, which Smithay
    /// checks against the grab already held: a grab that does not nest on the topmost popup is refused with a
    /// protocol error on that client. A popup with no window or layer surface at the root of its chain has
    /// nothing to be dismissed with, so it is dismissed here.
    pub(crate) fn grab_popup(&mut self, surface: PopupSurface, seat: &WlSeat, serial: Serial) {
        let kind = PopupKind::Xdg(surface.clone());
        let Ok(root) = find_popup_root_surface(&kind) else {
            surface.send_popup_done();
            return;
        };
        if self.window_of(&root).is_none() && self.layer_rect(&root).is_none() {
            // Nothing will ever send this popup `popup_done`, because it has no parent to be dismissed with, so it
            // is dismissed here. Without this the popup stays on screen for the life of the session.
            surface.send_popup_done();
            log::debug!(area = "xdg", "a popup grab with no window at its root was dismissed");
            return;
        }
        let Some(seat) = Seat::<State>::from_resource(seat) else {
            surface.send_popup_done();
            return;
        };
        let mut grab = match self.popups.grab_popup(root.clone(), kind, &seat, serial) {
            Ok(grab) => grab,
            Err(error) => {
                log::debug!(area = "xdg", %error, "a popup grab was refused");
                return;
            }
        };
        if let Some(keyboard) = seat.get_keyboard() {
            if keyboard.is_grabbed()
                && !(keyboard.has_grab(serial) || keyboard.has_grab(grab.previous_serial().unwrap_or(serial)))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            self.move_keyboard_focus(grab.current_grab(), serial);
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        }
        if let Some(pointer) = seat.get_pointer() {
            if pointer.is_grabbed()
                && !(pointer.has_grab(serial) || pointer.has_grab(grab.previous_serial().unwrap_or(serial)))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
        }
        self.popup_grabs.retain(|held| held.root != root);
        self.popup_grabs.push(HeldGrab { root, grab });
    }

    /// Ends every popup grab that does not belong to the window about to take the keyboard, dismissing its
    /// popups, topmost first. `keeping` is the surface keyboard focus is going to: the window a grab hangs from
    /// keeps it.
    pub(crate) fn dismiss_popup_grabs_for_focus(&mut self, keeping: Option<&WlSurface>) {
        for held in &mut self.popup_grabs {
            if Some(&held.root) != keeping && !held.grab.has_ended() {
                held.grab.ungrab(PopupUngrabStrategy::All);
            }
        }
        self.popup_grabs.retain(|held| !held.grab.has_ended());
    }

    /// Ends the grab of every popup in `hidden` that holds one, topmost first. A popup nobody can see must not keep the
    /// keyboard and the pointer, so it is sent `popup_done` like one the user dismissed, and its client destroys it. The
    /// grab stays in the list until the popup goes ([`State::popup_gone`] hands the seat back).
    pub(crate) fn dismiss_hidden_popup_grabs(&mut self, hidden: &std::collections::BTreeSet<u64>) {
        if hidden.is_empty() {
            return;
        }
        for held in &mut self.popup_grabs {
            while !held.grab.has_ended()
                && held
                    .grab
                    .current_grab()
                    .is_some_and(|top| hidden.contains(&crate::surface_tree::key_of(&top)))
            {
                held.grab.ungrab(PopupUngrabStrategy::Topmost);
            }
        }
    }

    /// A popup went away: the manager forgets it, a grab that held only it is over, the keyboard goes back to the
    /// window the grab hung from instead of staying on a surface that no longer exists, and a pointer that was over
    /// the popup is moved on to whatever is under it now, so the client hears `leave` while the surface is still
    /// there to name.
    pub(crate) fn popup_gone(&mut self, popup: &PopupSurface) {
        self.popups.cleanup();
        // The popup leaves its window's tree, and the scene damages the pixels it held when the tree is next built.
        self.mark_all_surface_trees_dirty();
        let (ended, held): (Vec<HeldGrab>, Vec<HeldGrab>) = std::mem::take(&mut self.popup_grabs)
            .into_iter()
            .partition(|held| held.grab.has_ended());
        self.popup_grabs = held;
        for held in ended {
            let serial = SERIAL_COUNTER.next_serial();
            let keyboard = self.keyboard.clone();
            let previous = held.grab.previous_serial().unwrap_or(held.grab.serial());
            if keyboard.is_grabbed() && (keyboard.has_grab(held.grab.serial()) || keyboard.has_grab(previous)) {
                keyboard.unset_grab(self);
                if held.root.alive() {
                    self.move_keyboard_focus(Some(held.root.clone()), serial);
                }
            }
            let pointer = self.pointer.clone();
            if pointer.is_grabbed() && pointer.has_grab(held.grab.serial()) {
                pointer.unset_grab(self, serial, InputTime::now());
            }
        }
        if let Some(mut focus) = self.pointer_surface() {
            while &focus != popup.wl_surface() {
                let Some(parent) = get_parent(&focus) else {
                    return;
                };
                focus = parent;
            }
            let position = self.pointer_position;
            let under = self
                .surface_under(position)
                .map(|(surface, origin)| (self.pointer_focus_of(surface), origin));
            let serial = SERIAL_COUNTER.next_serial();
            let pointer = self.pointer.clone();
            pointer.motion(
                self,
                under,
                &MotionEvent {
                    location: position,
                    serial,
                    time: InputTime::now(),
                },
            );
            pointer.frame(self);
        }
    }
}
