//! What the session does with a layer surface that is on the screen: where the pointer finds it, which of its clients is
//! answered a frame, and who gets the keyboard when the user clicks it.
//!
//! The protocol side (the rectangle, the configure, the exclusive zone, the exclusive keyboard) is
//! `layer_shell.rs`, and the pixels are the composer's (`gnoblin-backend`, `render/compose/layers.rs`).
//! This module is the part of the protocol that is neither: what a layer surface is to the seat.
//!
//! # Where the pointer finds a layer surface
//!
//! The pointer finds what is drawn, so a lookup walks the frame's stacking (`STACKING`) from the top:
//!
//! 1. the popups of every layer surface, which are above everything,
//! 2. the plugin's nodes at the `overlay` band, then the surfaces of the `overlay` layer,
//! 3. the popups of every window, the topmost window's first,
//! 4. the plugin's nodes at the `top` band, then the surfaces of the `top` layer,
//! 5. the plugin's nodes at the `normal` band and the windows (`State::surface_under`),
//! 6. the plugin's nodes at the `bottom` band, then the surfaces of the `bottom` layer,
//! 7. the plugin's nodes at the `background` band, then the surfaces of the `background` layer.
//!
//! A surface answers only where its input region says so, so a bar's transparent corner lets the pointer through to the
//! window beneath it. While a layer surface or a node of the plugin's is under the pointer nothing under it hears the
//! pointer: a bar covers the windows and the plugin's nodes of the bands under it, and a node of the plugin's at
//! `overlay` covers the bar.
//!
//! On an output where a fullscreen window covers the panel level (`Composer::panels_covered`), the frame leaves out the
//! `top` layer and the plugin's nodes at the `top` band, so the pointer does not find them there either: it finds the
//! fullscreen window where its bar was. Nothing at `overlay` is covered.
//!
//! # Who has the keyboard
//!
//! An exclusive surface on the `top` or `overlay` layer holds the keyboard from the moment it is drawn (the protocol
//! module). A surface that asked for focus on demand, and an exclusive one on a layer that grants none, takes it when the
//! user clicks it, and keeps it until the user clicks something else, a window takes the focus, or the surface goes. A
//! surface that asked for no keyboard never has it, whatever is clicked.
//!
//! # Failure modes
//!
//! 1. **A window under a bar hears a click on the bar.** A press on a layer surface is the layer surface's alone:
//!    `the_pointer_reaches_a_layer_surface_where_it_is_drawn_and_not_the_window_beneath`.
//! 2. **A click on a window leaves the keyboard on a bar.** A press anywhere but on the surface that holds the keyboard on
//!    demand gives the keyboard back to the window: `a_click_gives_the_keyboard_to_a_surface_that_asked_for_it_on_demand`.
//! 3. **A window's menu over a bar or a dock is not reached.** A popup that hangs past its window over a `top` layer surface is
//!    drawn over it and takes the pointer there, and the `overlay` layer covers it:
//!    `a_popup_over_a_dock_takes_the_pointer_and_the_press` and `an_overlay_covers_a_popup_and_takes_the_pointer` (modular).
//! 4. **A hidden surface answers a frame.** A surface the plugin hid is not shown, so its client is left waiting for the
//!    callback: `a_layer_surface_is_answered_its_frame_callbacks`.

use smithay::desktop::utils::under_from_surface_tree;
use smithay::desktop::{PopupKind, PopupManager, WindowSurfaceType};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point};

use gnoblin_backend::render::compose::{Landing, STACKING, Stratum, TreeOwner};
use gnoblin_lock::State as LockState;
use gnoblin_render::Band;
use gnoblin_types::{PointF, WindowId};
use gnoblin_wayland_types::layer::LayerBand;

use crate::State;
use crate::popup::popup_origin;

/// Which layer surfaces a lookup considers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LayerPick {
    /// The popups of every layer surface: they are above everything.
    Popups,
    /// The surfaces on one layer, without their popups.
    Layer(LayerBand),
}

/// What a pointer finds above or below the windows and the plugin's nodes of the `normal` band.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Over {
    /// A surface of a layer surface's tree, with its origin in global logical coordinates.
    Surface(WlSurface, Point<f64, Logical>),
    /// A surface of a window's popups, with its origin in global logical coordinates.
    Popup(WindowId, WlSurface, Point<f64, Logical>),
    /// Where the ray lands among the plugin's nodes of a band: one of them, a window a View of the band shows, or
    /// nothing (a View's picture shows nothing that takes input there).
    Node(Landing),
}

impl State {
    /// The surface of a layer surface's tree under a global position, topmost first, with the surface's own origin in global
    /// logical coordinates: the shape [`State::surface_under`] answers. Only a surface the user can see answers, and only
    /// while the session is unlocked: the lock is the only thing a locked session shows. A layer surface the plugin lets the
    /// pointer through (`pointer_through`) is passed over with its subsurfaces; its popups still answer.
    pub(crate) fn layer_surface_under(
        &self,
        position: Point<f64, Logical>,
        pick: LayerPick,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        if self.lock.state() != LockState::Unlocked {
            return None;
        }
        for node in self.composer.layer_stack().into_iter().rev() {
            let wanted = match (pick, self.composer.layer_band(node)) {
                (LayerPick::Popups, Some(_)) => true,
                (LayerPick::Layer(layer), Some(band)) => band == layer && !self.composer.layer_pointer_through(node),
                (_, None) => false,
            };
            if !wanted {
                continue;
            }
            let Some(entry) = self.layers.entry_of_node(node).filter(|entry| entry.mapped) else {
                continue;
            };
            let Some(local) = self
                .composer
                .layer_local_point(node, PointF::new(position.x, position.y))
            else {
                continue;
            };
            let owner = TreeOwner::Layer(node);
            let root = entry.surface.wl_surface();
            let popups = pick == LayerPick::Popups;
            let found = if self.owner_has_surface_overrides(owner) {
                // A tree with a surface the plugin placed, restacked or hid is picked from the order the scene draws it in.
                self.plugin_surface_under(owner, position, popups)
            } else {
                Self::layer_tree_under(root, local, position, popups)
            };
            if found.is_some() {
                return found;
            }
        }
        None
    }

    /// The surface of one layer surface's tree that holds the point `local` of the surface's own plane, and its origin on
    /// the output plane: `position` is where the pointer is there, and the surface starts that far from it.
    fn layer_tree_under(
        root: &WlSurface,
        local: PointF,
        position: Point<f64, Logical>,
        popups: bool,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        let inside = Point::<f64, Logical>::from((local.x, local.y));
        let (surface, offset) = if popups {
            PopupManager::popups_for_surface(root).find_map(|(popup, _)| {
                let PopupKind::Xdg(xdg) = &popup else {
                    return None;
                };
                let at = popup_origin(root, &popup, xdg);
                under_from_surface_tree(popup.wl_surface(), inside, at, WindowSurfaceType::ALL)
            })?
        } else {
            under_from_surface_tree(root, inside, (0, 0), WindowSurfaceType::ALL)?
        };
        let origin = Point::from((
            position.x - local.x + f64::from(offset.x),
            position.y - local.y + f64::from(offset.y),
        ));
        Some((surface, origin))
    }

    /// What a pointer at `position` finds above the windows and the plugin's nodes of the `normal` band, topmost first in the
    /// order the frame draws (`STACKING`). `None` when none of it is there, so the windows and the plugin's nodes of the
    /// `normal` band are what the pointer is over, if anything.
    pub(crate) fn above_windows_at(&self, position: Point<f64, Logical>) -> Option<Over> {
        STACKING
            .iter()
            .rev()
            .take_while(|stratum| **stratum != Stratum::Windows)
            .find_map(|stratum| self.stratum_at(position, *stratum))
    }

    /// What a pointer at `position` finds below the windows and the plugin's nodes of the `normal` band, topmost first in the
    /// order the frame draws (`STACKING`). The caller asks only where nothing of the `normal` band is.
    pub(crate) fn below_windows_at(&self, position: Point<f64, Logical>) -> Option<Over> {
        STACKING
            .iter()
            .rev()
            .skip_while(|stratum| **stratum != Stratum::Windows)
            .skip(1)
            .find_map(|stratum| self.stratum_at(position, *stratum))
    }

    /// What a pointer at `position` finds in one part of the stacking other than the windows'.
    fn stratum_at(&self, position: Point<f64, Logical>, stratum: Stratum) -> Option<Over> {
        if stratum.is_covered_by_fullscreen() && self.composer.panels_covered_at(PointF::new(position.x, position.y)) {
            return None;
        }
        let surface = |pick| {
            self.layer_surface_under(position, pick)
                .map(|(surface, origin)| Over::Surface(surface, origin))
        };
        match stratum {
            Stratum::Layer(layer) => surface(LayerPick::Layer(layer)),
            Stratum::Band(band) => self.band_at(position, band),
            Stratum::WindowPopups => self
                .popup_under(position)
                .map(|(window, surface, origin)| Over::Popup(window, surface, origin)),
            Stratum::LayerPopups => surface(LayerPick::Popups),
            Stratum::Windows => None,
        }
    }

    /// Where the ray lands among the plugin's nodes of one band other than `normal`, while the session is unlocked and the
    /// plugin holds the tree.
    fn band_at(&self, position: Point<f64, Logical>, band: Band) -> Option<Over> {
        if self.lock.state() != LockState::Unlocked || !self.composer.holder_attached() {
            return None;
        }
        self.composer
            .landing_at(
                PointF::new(position.x, position.y),
                band,
                &self.window_input_at(position),
            )
            .map(Over::Node)
    }

    /// The root surface of the layer surface a surface belongs to, as its own surface, a subsurface of it or a popup of it:
    /// `None` for a surface that belongs to a window or to nothing.
    fn layer_root_of(&self, surface: &WlSurface) -> Option<WlSurface> {
        match self.tree_owner_of(surface)? {
            TreeOwner::Layer(node) => Some(self.layers.entry_of_node(node)?.surface.wl_surface().clone()),
            TreeOwner::Window(_) => None,
        }
    }

    /// Notes a press at `position`, before the windows and the plugin hear it.
    ///
    /// A press that lands on a layer surface focuses it when it asked for focus on demand, unless an exclusive surface holds
    /// the keyboard: that one keeps it, as the protocol says. A press anywhere else gives the keyboard back, when a layer
    /// surface had it on demand: the window that was focused before gets it again. A press on a surface that asked for no
    /// keyboard changes nothing, so a bar's clock can be clicked without the typing going away.
    pub(crate) fn layer_press(&mut self, position: Point<f64, Logical>) {
        if self.lock.state() != LockState::Unlocked {
            return;
        }
        let pressed = self
            .surface_under(position)
            .and_then(|(surface, _)| self.layer_root_of(&surface));
        match pressed {
            Some(root) => {
                if self
                    .layers
                    .entry_of(&root)
                    .is_some_and(|entry| entry.takes_focus_on_click())
                {
                    self.layers.on_demand = Some(root);
                    self.refresh_layer_focus();
                }
            }
            None => {
                if self.layers.on_demand.take().is_some() {
                    self.refresh_layer_focus();
                }
            }
        }
    }

    /// Answers the frame callbacks of every layer surface the user can see. A client that paces its drawing by them gets one
    /// answer per frame, as a window does; a surface the plugin hid is left waiting, because a client that cannot be seen
    /// must not draw a frame nobody will look at.
    pub(crate) fn answer_layer_frame_callbacks(&self, time: u32) {
        for entry in &self.layers.entries {
            let hidden = entry.node.is_none_or(|node| self.composer.layer_hidden(node));
            // A panel a fullscreen window covers is not on the screen, so it is left waiting like a hidden one.
            let covered = entry.output.is_some_and(|output| self.composer.panels_covered(output))
                && entry
                    .node
                    .and_then(|node| self.composer.layer_band(node))
                    .is_some_and(|band| Stratum::Layer(band).is_covered_by_fullscreen());
            if entry.mapped && entry.output.is_some() && !hidden && !covered {
                Self::done_frame_callbacks(entry.surface.wl_surface(), time);
            }
        }
    }
}
