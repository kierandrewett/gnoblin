//! The edges a resize holds while a window's client draws its own size.
//!
//! A plugin that resizes a window names the edges it is moving in the window node's `resize_edges`. A client that draws in
//! steps (a terminal's whole character cells) answers with another size than the one written, and the window's node takes the
//! size it drew (`Composer::follow_client_size`). Left at the place the plugin wrote, the window showed its far edge short of
//! where the drag held it by part of a cell while the pointer moved within one, and a cell or two past it when the terminal
//! crossed into the next, until the plugin heard the size and moved the window back (gnoblin-s70n).
//!
//! So while `resize_edges` holds `left` (`top`), the composer keeps the right (bottom) edge itself, as a window manager keeps
//! a resize's gravity, at the place the plugin's latest write of the window's rectangle puts it (`x + width`, `y + height`),
//! or where it was when the plugin named the edge, if it has not written the rectangle since. A window whose client answers
//! sizes is drawn with its `x` (`y`) at that edge less the width (height) the client draws now, so no frame shows the far edge
//! anywhere else, whether or not the client has answered in time for it. The node keeps the rectangle the plugin wrote until
//! the client answers the size it was asked; then the node takes the place it is drawn at, which leaves the far edge where it
//! was. A write that moves the window during the resize moves the held edge with it. The edge is held in the window's own
//! plane: a window drawn with a `scale` or `rotation` about its centre keeps its local `x + width`, not its place on screen.
//! A client that has never answered a configure that named a size draws one size whatever it is told, so it is drawn where
//! the plugin put it. A configure sent to the mapped window that left the size to the client (the one a new window's hold ends
//! with, when the plugins kept the size the client chose) counts as one that named it: the client drew the size it was left. An X11 window is drawn where the X server places it, from the geometry it is told.
//!
//! The plugin clears `resize_edges` when the resize ends; an edge it cleared stays held until the client draws the last size
//! it was asked while held, so the resize's last step keeps the edge too, and a write of the rectangle lets it go at once.
//! The compositor clears `resize_edges` when the window unmaps and when the plugin host lets go of the tree
//! (`Composer::release_plugin_controls`), so no hold outlives what ran it.
//!
//! # Failure modes
//!
//! 1. **The far edge moves during a left or top resize.** Covered by gnoblin-bin's
//!    `stepped_sizes::a_stepped_window_keeps_its_held_edges_in_every_frame_of_a_left_top_and_corner_drag` and
//!    `stepped_sizes::foot_keeps_its_held_edges_in_every_frame_of_a_left_top_and_corner_drag`, which copy every frame, and,
//!    for a client that answers a configure after the plugin wrote the next size, gnoblin-wayland's
//!    `resize_edges::a_commit_that_answers_an_older_configure_is_drawn_where_the_far_edge_is_held`.
//! 2. **The node says the compositor moved a window its client has not redrawn for.** A plugin that reads the window back
//!    sees the rectangle it wrote until the client answers. Covered by gnoblin-bin's
//!    `desktop_windows::a_resize_handle_outside_the_window_takes_the_pointer_and_one_drag_resizes_it_by_exactly_that_much`,
//!    whose client never redraws.
//! 3. **A client that never redraws for a size is held where it was.** It follows the resize as the plugin wrote it. Covered
//!    by wlcs's `XdgToplevelStableTest.surface_can_be_resized_interactively`.
//! 4. **A hold outlives the resize, or is held at an old place.** Covered by the unit tests below and gnoblin-bin's
//!    `stepped_sizes::resize_edges_hold_only_while_a_resize_runs`.

use gnoblin_animation::{PropertyValue, VisualProperty};
use gnoblin_render::transaction::TreeValue;
use gnoblin_types::{NodeId, WindowId};

use super::{Composer, member};

/// Where a window's far edges are held, and whether its client answers sizes at all.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct HeldEdges {
    /// The right edge's place while `resize_edges` holds `left`, and the bottom edge's while it holds `top`.
    right: Option<f64>,
    bottom: Option<f64>,
    /// The plugin wrote the rectangle while an edge was held, and the client has not answered that size yet: an edge the
    /// plugin lets go of meanwhile (the resize ended) is held until the client draws the resize's last size.
    unanswered: bool,
    /// The client has answered a configure that named a size: it redraws for one, so the window is drawn where the held edge
    /// stays for what it draws. A client that never has (it draws one size whatever it is told) is drawn where the plugin put
    /// it.
    client_answers_sizes: bool,
}

impl HeldEdges {
    /// The edges held once `resize_edges` names `edges`, the window's rectangle being `rect` (`x`, `y`, `width`, `height`)
    /// and `written` the `resize_edges` in effect at the plugin's latest write of it, when it wrote it since. An edge held at
    /// that write is held where the rectangle puts it, even when `edges` no longer names it (the plugin wrote the resize's
    /// last step and then cleared it): it stays held until the client answers that size. An edge held and not written stays
    /// where it was held; one newly named is held where the rectangle puts it. A write made while no edge was held lets go.
    fn follow(self, edges: &[String], rect: [f64; 4], written: Option<&[String]>) -> HeldEdges {
        let names = |list: &[String], edge: &str| list.iter().any(|named| named == edge);
        let far = |held: Option<f64>, near: &str, place: f64, size: f64| match (names(edges, near), written) {
            (true, Some(_)) => Some(place + size),
            (false, Some(at_write)) if names(at_write, near) => Some(place + size),
            (true, None) => Some(held.unwrap_or(place + size)),
            (false, None) if self.unanswered => held,
            (false, _) => None,
        };
        let right = far(self.right, "left", rect[0], rect[2]);
        let bottom = far(self.bottom, "top", rect[1], rect[3]);
        HeldEdges {
            right,
            bottom,
            unanswered: match written {
                Some(_) => right.is_some() || bottom.is_some(),
                None => self.unanswered,
            },
            ..self
        }
    }

    /// The edges held once the client answered the size it was asked last, `resize_edges` naming `edges`.
    fn answered(self, edges: &[String], rect: [f64; 4]) -> HeldEdges {
        HeldEdges {
            unanswered: false,
            ..self
        }
        .follow(edges, rect, None)
    }

    /// Holds nothing, as after the resize was taken from whatever ran it.
    fn let_go(&mut self) {
        *self = HeldEdges {
            client_answers_sizes: self.client_answers_sizes,
            ..HeldEdges::default()
        };
    }
}

impl Composer {
    /// Follows the plugin's `resize_edges` and its writes of window rectangles after a drain of its transactions:
    /// `written` holds the windows whose rectangle it wrote, each with the `resize_edges` in effect at its latest such write.
    /// A window whose client answers sizes is drawn from this frame where each held edge stays for the size its client draws
    /// now; the node keeps the rectangle the plugin wrote until the client answers.
    pub fn hold_resize_edges(&mut self, written: &[(WindowId, Vec<String>)]) {
        let windows: Vec<WindowId> = self.windows.keys().copied().collect();
        for window in windows {
            let Some((edges, rect)) = self.resize_of(window) else {
                continue;
            };
            let Some(entry) = self.windows.get_mut(&window) else {
                continue;
            };
            // The latest of the drain's writes of the window.
            let at_write = written
                .iter()
                .rev()
                .find(|(written, _)| *written == window)
                .map(|(_, edges)| edges.as_slice());
            let held = entry.held.follow(&edges, rect, at_write);
            // The plugin's write drew the window where it put it: one whose edge is held is drawn again where that keeps.
            if held == entry.held && at_write.is_none() {
                continue;
            }
            entry.held = held;
            self.draw_at_held_edges(window);
        }
    }

    /// Draws the window where each held edge stays for the size its client draws now, when its client answers sizes. The node
    /// keeps the rectangle the plugin wrote: a commit that answers a configure older than the newest (the plugin wrote the next
    /// size before the client drew the last) is drawn here, and the node takes the place only once the client answers the
    /// newest ([`Composer::place_held_edges`]).
    pub fn draw_at_held_edges(&mut self, window: WindowId) {
        if !self
            .windows
            .get(&window)
            .is_some_and(|entry| entry.held.client_answers_sizes)
        {
            return;
        }
        for (node, property, _, place) in self.held_places(window) {
            let _ = self
                .scene
                .set_property(node, property, PropertyValue::Number(place as f32));
        }
    }

    /// The window's client answered the newest configure, one that named a size when `sized`: the window is drawn where each
    /// held edge stays for the size it drew, and the node takes that place. An edge stays held while `resize_edges` names
    /// it; one it no longer names is let go, the client having drawn the resize's last size.
    pub fn place_held_edges(&mut self, window: WindowId, sized: bool) {
        if let Some(entry) = self.windows.get_mut(&window) {
            entry.held.client_answers_sizes |= sized;
        }
        for (node, property, key, place) in self.held_places(window) {
            let _ = self
                .scene
                .set_property(node, property, PropertyValue::Number(place as f32));
            if self.scene.value(node, key) != Some(&TreeValue::Double(place)) {
                self.write(node, key, TreeValue::Double(place));
            }
        }
        if let Some((edges, rect)) = self.resize_of(window)
            && let Some(entry) = self.windows.get_mut(&window)
        {
            entry.held = entry.held.answered(&edges, rect);
        }
    }

    /// The window unmapped: a resize of it is over, so its `resize_edges` is cleared and nothing is held.
    pub fn end_resize(&mut self, window: WindowId) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        entry.held.let_go();
        let Some(node) = entry.node else {
            return;
        };
        if matches!(self.scene.value(node, member::window::RESIZE_EDGES), Some(TreeValue::ListText(edges)) if !edges.is_empty())
        {
            self.write(node, member::window::RESIZE_EDGES, TreeValue::ListText(Vec::new()));
        }
    }

    /// The plugin host let go of the tree: no window holds an edge for a resize it ran. The caller clears `resize_edges`.
    pub(super) fn let_go_of_held_edges(&mut self) {
        for entry in self.windows.values_mut() {
            entry.held.let_go();
        }
    }

    /// The edges the window's `resize_edges` names and its node's `x`, `y`, `width` and `height`, for a window with a node.
    fn resize_of(&self, window: WindowId) -> Option<(Vec<String>, [f64; 4])> {
        let node = self.windows.get(&window)?.node?;
        let edges = match self.scene.value(node, member::window::RESIZE_EDGES) {
            Some(TreeValue::ListText(edges)) => edges.clone(),
            _ => Vec::new(),
        };
        let number = |key: &str| match self.scene.value(node, key) {
            Some(TreeValue::Double(value)) => *value,
            _ => 0.0,
        };
        Some((
            edges,
            [
                member::node::X,
                member::node::Y,
                member::node::WIDTH,
                member::node::HEIGHT,
            ]
            .map(number),
        ))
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
    use super::HeldEdges;

    fn edges(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn naming_the_left_edge_holds_the_right_one_where_the_rectangle_puts_it() {
        let held = HeldEdges::default().follow(&edges(&["left"]), [300.0, 100.0, 400.0, 200.0], None);
        assert_eq!((held.right, held.bottom), (Some(700.0), None));
        let held = HeldEdges::default().follow(&edges(&["top", "left"]), [300.0, 100.0, 400.0, 200.0], None);
        assert_eq!((held.right, held.bottom), (Some(700.0), Some(300.0)));
        // A resize from the right or the bottom holds nothing: the client is drawn from where it starts.
        let held = HeldEdges::default().follow(&edges(&["right", "bottom"]), [300.0, 100.0, 400.0, 200.0], None);
        assert_eq!((held.right, held.bottom), (None, None));
    }

    #[test]
    fn a_write_during_the_hold_holds_the_far_edge_where_it_puts_it() {
        let left = edges(&["left"]);
        let held = HeldEdges::default().follow(&left, [300.0, 100.0, 400.0, 200.0], None);
        // A resize step: the left side 20 pixels out.
        let held = held.follow(&left, [280.0, 100.0, 420.0, 200.0], Some(&left));
        assert_eq!(held.right, Some(700.0));
        // A move: the held edge goes with the window.
        let held = held.follow(&left, [380.0, 100.0, 420.0, 200.0], Some(&left));
        assert_eq!(held.right, Some(800.0));
    }

    #[test]
    fn a_rectangle_the_compositor_wrote_leaves_the_held_edge_where_it_was() {
        // The client drew a cell narrower than asked and the node took its size; the plugin wrote nothing.
        let held = HeldEdges::default().follow(&edges(&["left"]), [280.0, 100.0, 420.0, 200.0], None);
        let held = held.follow(&edges(&["left"]), [280.0, 100.0, 413.0, 200.0], None);
        assert_eq!(held.right, Some(700.0));
    }

    #[test]
    fn clearing_the_edges_lets_the_hold_go_and_keeps_what_the_client_answers() {
        let held = HeldEdges {
            client_answers_sizes: true,
            ..HeldEdges::default()
        }
        .follow(&edges(&["left", "top"]), [300.0, 100.0, 400.0, 200.0], None);
        let held = held.follow(&[], [300.0, 100.0, 400.0, 200.0], None);
        assert_eq!(
            held,
            HeldEdges {
                client_answers_sizes: true,
                ..HeldEdges::default()
            }
        );
    }

    #[test]
    fn an_edge_cleared_before_the_client_drew_the_last_step_is_held_for_that_step_only() {
        let left = edges(&["left"]);
        let held = HeldEdges::default().follow(&left, [300.0, 100.0, 400.0, 200.0], None);
        // The last step, then the end of the resize in a later frame.
        let held = held.follow(&left, [280.0, 100.0, 420.0, 200.0], Some(&left));
        let held = held.follow(&[], [280.0, 100.0, 420.0, 200.0], None);
        assert_eq!(held.right, Some(700.0), "held until the client draws the last step");
        // The client drew it: the node took the place the edge keeps, and nothing is held any more.
        let held = held.answered(&[], [287.0, 100.0, 413.0, 200.0]);
        assert_eq!((held.right, held.unanswered), (None, false));
    }

    #[test]
    fn the_last_step_and_the_end_of_the_resize_in_one_transaction_hold_the_edge_for_that_step() {
        let left = edges(&["left"]);
        let held = HeldEdges::default().follow(&left, [300.0, 100.0, 400.0, 200.0], None);
        // The step was written while `left` was named, and the names were cleared after it.
        let held = held.follow(&[], [280.0, 100.0, 420.0, 200.0], Some(&left));
        assert_eq!((held.right, held.unanswered), (Some(700.0), true));
    }

    #[test]
    fn a_write_after_the_resize_ended_lets_the_held_edge_go_at_once() {
        let left = edges(&["left"]);
        let held = HeldEdges::default().follow(&left, [300.0, 100.0, 400.0, 200.0], None);
        let held = held.follow(&left, [280.0, 100.0, 420.0, 200.0], Some(&left));
        let held = held.follow(&[], [280.0, 100.0, 420.0, 200.0], None);
        // A move, or a maximise, before the client drew the last step.
        let held = held.follow(&[], [0.0, 0.0, 1024.0, 768.0], Some(&[]));
        assert_eq!((held.right, held.unanswered), (None, false));
    }

    #[test]
    fn a_write_before_the_edge_is_named_in_one_transaction_is_held_where_it_puts_it() {
        let left = edges(&["left"]);
        let held = HeldEdges::default().follow(&left, [300.0, 100.0, 400.0, 200.0], None);
        // The window moved, and a new resize from the left named the edge after the move.
        let held = held.follow(&left, [500.0, 100.0, 400.0, 200.0], Some(&[]));
        assert_eq!(held.right, Some(900.0));
    }

    #[test]
    fn an_answer_during_the_resize_keeps_the_edge_held() {
        let left = edges(&["left"]);
        let held = HeldEdges::default().follow(&left, [300.0, 100.0, 400.0, 200.0], None);
        let held = held.follow(&left, [280.0, 100.0, 420.0, 200.0], Some(&left));
        let held = held.answered(&left, [287.0, 100.0, 413.0, 200.0]);
        assert_eq!((held.right, held.unanswered), (Some(700.0), false));
    }

    #[test]
    fn letting_go_holds_nothing_and_keeps_what_the_client_answers() {
        let left = edges(&["left"]);
        let mut held = HeldEdges {
            client_answers_sizes: true,
            ..HeldEdges::default()
        }
        .follow(&left, [280.0, 100.0, 420.0, 200.0], Some(&left));
        held.let_go();
        assert_eq!(
            held,
            HeldEdges {
                client_answers_sizes: true,
                ..HeldEdges::default()
            }
        );
    }
}
