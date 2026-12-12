//! The edges a resize holds while a window's client draws its own size.
//!
//! A plugin resizes a window from its left or top side by writing the window's rectangle with its right or bottom edge where
//! it was. A client that draws in steps (a terminal's whole character cells) answers with another size than the one
//! written, and the window's node takes the size it drew (`Composer::follow_client_size`) at the place the plugin wrote: the
//! far edge then showed where the place and the drawn size put it, short of the held edge by part of a cell while the
//! pointer moved within one, and a cell or two past it when the terminal crossed into the next, until the plugin heard the
//! size and moved the window back (gnoblin-s70n).
//!
//! So the composer applies a resize's gravity itself, as a window manager does. From the plugin's write, a window whose
//! client answers sizes is drawn with its `x` (or `y`) at the held edge less the width (or height) the client draws, so no
//! frame shows the far edge anywhere else, whether or not the client has answered in time for it. The node keeps the
//! rectangle the plugin wrote until the client answers the size it was asked; then the node takes the place it is drawn
//! at, and the edge is let go. A client that has never answered a configure that named a size draws one size whatever it is
//! told, so it is drawn where the plugin put it, as before. Which edge is held is read from the write itself
//! ([`EdgeHold::of`]): one that moved the near side and kept the far one holds the far one, and anything else holds
//! nothing. A client that draws exactly what it was asked ends where the plugin put it, so the rule moves only a window
//! whose client chose another size.
//!
//! # Failure modes
//!
//! 1. **The far edge moves during a left or top resize.** Covered by gnoblin-bin's
//!    `stepped_sizes::a_stepped_window_keeps_its_held_edges_in_every_frame_of_a_left_top_and_corner_drag` and
//!    `stepped_sizes::foot_keeps_its_held_edges_in_every_frame_of_a_left_top_and_corner_drag`, which copy every frame.
//! 2. **The node says the compositor moved a window its client has not redrawn for.** A plugin that reads the window back
//!    sees the rectangle it wrote until the client answers. Covered by gnoblin-bin's
//!    `desktop_windows::a_resize_handle_outside_the_window_takes_the_pointer_and_one_drag_resizes_it_by_exactly_that_much`,
//!    whose client never redraws.
//! 3. **A client that never redraws for a size is held where it was.** It follows the resize as the plugin wrote it. Covered
//!    by wlcs's `XdgToplevelStableTest.surface_can_be_resized_interactively`.
//! 4. **A window the plugin moved is pulled back to an old edge.** A write that moves the window, or its far side, lets the
//!    held edge go ([`EdgeHold::Free`]), and the client's answer lets it go too. Covered by the unit tests below.

use gnoblin_animation::{PropertyValue, VisualProperty};
use gnoblin_render::transaction::TreeValue;
use gnoblin_types::{NodeId, WindowId};

use super::{Composer, member};

/// What a plugin's write did to one axis of a window's rectangle.
#[derive(Clone, Copy, Debug, PartialEq)]
enum EdgeHold {
    /// It left the axis alone: an edge held on it stays held.
    Untouched,
    /// It moved the near side (the left or the top) and kept the far one (the right or the bottom) here.
    Far(f64),
    /// It moved the window or its far side: nothing is held on the axis.
    Free,
}

impl EdgeHold {
    /// What a write that took an axis of a window from `before` to `after`, each the axis's position and size, did to it.
    fn of(before: (f64, f64), after: (f64, f64)) -> EdgeHold {
        let far = after.0 + after.1;
        if before == after {
            EdgeHold::Untouched
        } else if after.0 != before.0 && after.1 != before.1 && far == before.0 + before.1 {
            EdgeHold::Far(far)
        } else {
            EdgeHold::Free
        }
    }
}

/// Where a window's far edges stay until its client answers, and whether the client answers sizes at all.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct HeldEdges {
    /// The right edge's place, and the bottom edge's, when held.
    right: Option<f64>,
    bottom: Option<f64>,
    /// The client has answered a configure that named a size: it redraws for one, so the window is drawn where the held edge
    /// stays for what it draws until it answers this one. A client that never has (it draws one size whatever it is told)
    /// is drawn where the plugin put it.
    client_answers_sizes: bool,
}

impl HeldEdges {
    /// The edges held after a write that took the window's `x`, `y`, `width` and `height` from `before` to `after`.
    fn after(self, before: [f64; 4], after: [f64; 4]) -> HeldEdges {
        let follow = |held: Option<f64>, hold: EdgeHold| match hold {
            EdgeHold::Untouched => held,
            EdgeHold::Far(edge) => Some(edge),
            EdgeHold::Free => None,
        };
        HeldEdges {
            right: follow(self.right, EdgeHold::of((before[0], before[2]), (after[0], after[2]))),
            bottom: follow(self.bottom, EdgeHold::of((before[1], before[3]), (after[1], after[3]))),
            ..self
        }
    }
}

impl Composer {
    /// A plugin's write took the window's `x`, `y`, `width` and `height` from `before` to `after`: the far edge a resize from
    /// the near side kept is held until the client answers. A client that answers sizes is drawn from this frame where that
    /// edge stays for the size it draws now; the node keeps the rectangle the plugin wrote until the answer.
    pub fn hold_far_edges(&mut self, window: WindowId, before: [f64; 4], after: [f64; 4]) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        entry.held = entry.held.after(before, after);
        if !entry.held.client_answers_sizes {
            return;
        }
        for (node, property, _, place) in self.held_places(window) {
            let _ = self
                .scene
                .set_property(node, property, PropertyValue::Number(place as f32));
        }
    }

    /// The window's client answered the newest configure, one that named a size when `sized`: the window is drawn where each
    /// held edge stays for the size it drew, the node takes that place, and the edges are let go.
    pub fn release_held_edges(&mut self, window: WindowId, sized: bool) {
        for (node, property, key, place) in self.held_places(window) {
            let _ = self
                .scene
                .set_property(node, property, PropertyValue::Number(place as f32));
            if self.scene.value(node, key) != Some(&TreeValue::Double(place)) {
                self.write(node, key, TreeValue::Double(place));
            }
        }
        if let Some(entry) = self.windows.get_mut(&window) {
            entry.held = HeldEdges {
                client_answers_sizes: entry.held.client_answers_sizes || sized,
                ..HeldEdges::default()
            };
        }
    }

    /// Where the window's node goes on each axis an edge is held on, for the size its client drew: the node, the transform's
    /// offset and the tree's key of the axis, and the place. Nothing while no plugin holds the tree, as the place is the
    /// window manager's then.
    fn held_places(&self, window: WindowId) -> Vec<(NodeId, VisualProperty, &'static str, f64)> {
        let Some(entry) = self.windows.get(&window) else {
            return Vec::new();
        };
        let (Some(node), Some(content), true) = (entry.node, entry.content, self.scene.holder_attached()) else {
            return Vec::new();
        };
        let drawn = Self::frame_size(entry, content);
        [
            (entry.held.right, drawn.width, VisualProperty::OffsetX, member::node::X),
            (
                entry.held.bottom,
                drawn.height,
                VisualProperty::OffsetY,
                member::node::Y,
            ),
        ]
        .into_iter()
        .filter_map(|(edge, size, property, key)| Some((node, property, key, edge? - f64::from(size))))
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{EdgeHold, HeldEdges};

    #[test]
    fn a_write_that_moves_the_near_side_holds_the_far_one_and_any_other_lets_it_go() {
        // The left side 20 pixels out, the right edge where it was.
        assert_eq!(EdgeHold::of((300.0, 400.0), (280.0, 420.0)), EdgeHold::Far(700.0));
        // The right side out: the left one is where it was, and nothing is held.
        assert_eq!(EdgeHold::of((300.0, 400.0), (300.0, 420.0)), EdgeHold::Free);
        // A move.
        assert_eq!(EdgeHold::of((300.0, 400.0), (320.0, 400.0)), EdgeHold::Free);
        // From both sides.
        assert_eq!(EdgeHold::of((300.0, 400.0), (290.0, 440.0)), EdgeHold::Free);
        assert_eq!(EdgeHold::of((300.0, 400.0), (300.0, 400.0)), EdgeHold::Untouched);
    }

    #[test]
    fn an_axis_the_write_left_alone_keeps_its_held_edge_and_a_move_lets_one_go() {
        let held = HeldEdges::default().after([300.0, 200.0, 400.0, 300.0], [280.0, 180.0, 420.0, 320.0]);
        assert_eq!((held.right, held.bottom), (Some(700.0), Some(500.0)));
        // Moved to the right, the height left alone.
        let held = held.after([280.0, 180.0, 420.0, 320.0], [300.0, 180.0, 420.0, 320.0]);
        assert_eq!((held.right, held.bottom), (None, Some(500.0)));
    }
}
