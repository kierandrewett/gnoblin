//! Nodes that follow their parent's size: the compositor's side of a node's `pin` and `pin_offset`, and of a `buffer`'s
//! `repaint_on_resize`.
//!
//! A frame a plugin draws round a window (a titlebar, the handles that reach past its edges) has to be as wide as the window in
//! every frame that shows it. The plugin learns a window's new size from the batch that follows the frame, writes the places of
//! its nodes in a transaction that applies a frame or more later, and so trails the window. A node that names the edges it keeps
//! at a distance from its parent's (`pin`, `pin_offset`) is placed by the compositor instead, in the frame that shows the
//! window's size, whatever the plugin has written.
//!
//! # What a pin works out
//!
//! A frame draws [`Composer::resolve_pins`] before it takes the scene's damage: each pinned node's rectangle is worked out from
//! its parent's size and put in the scene, in the order of the tree (a pinned node under a pinned node sees its parent's worked
//! out size). The place and the size an axis's pins decide are also written to the node's `x`, `y`, `width` and `height` as the
//! compositor's own values, as the compositor writes the size a window's client drew, so a reader of the tree (a plugin, a test,
//! a screen reader) sees where the node is. A write of the plugin to what a pin decides is overwritten in the frame that draws it.
//! A window parent has the size it shows, the size of the content its client drew ([`Composer::frame_size`]), and not the size
//! the plugin has asked for: the frame follows what is under it, and a client that lags a resize is not shown with a frame of
//! the size it has not drawn.
//!
//! # The window waits for the pictures of its frame
//!
//! A node of a window that follows the window's size and whose picture is painted for that size (`repaint_on_resize`) cannot be
//! right in the frame that shows the new size unless the plugin painted the new picture first. [`Composer::pictures_fit`] says
//! whether every such node has a picture of a window size; `gnoblin-wayland`'s `size_hold` keeps the window's configure for the
//! size until it does, for a short time at most.
//!
//! Only a direct child of the window counts (`Composer::sized_nodes`). A node deeper in the tree sits under a parent that the
//! window's size already moves (a pinned bar), so its size is the parent's to decide, not the window's; following the pins up
//! to the window for every deeper node would make a window wait for pictures whose size no frame plugin ties to it. A frame
//! that wants its window to wait puts the picture that depends on the window's width in a direct child.
//!
//! # Failure modes
//!
//! 1. **A pin is cleared.** The node stays where it was last worked out, and the plugin's next write moves it.
//! 2. **A pin names an edge on one side only of an axis.** The node's own size stands on that axis, and its place is the one the
//!    edge gives.
//! 3. **A node is pinned under a node that is gone.** It goes with it.

use super::*;

const PIN: &str = "pin";
const PIN_OFFSET: &str = "pin_offset";
const REPAINT_ON_RESIZE: &str = "repaint_on_resize";
const PIXELS: &str = "pixels";
const BUFFER_SCALE: &str = "buffer_scale";

/// The edges a node pins, and how far each lies inside the same edge of its parent.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Pins {
    left: bool,
    top: bool,
    right: bool,
    bottom: bool,
    /// `[left, top, right, bottom]`.
    offset: [f64; 4],
}

impl Pins {
    /// The pins of `node` as the tree holds them: none for a node that has written none.
    pub(super) fn of(scene: &Scene, node: NodeId) -> Self {
        let mut pins = Self::default();
        if let Some(TreeValue::ListText(edges)) = scene.value(node, PIN) {
            for edge in edges {
                match edge.as_str() {
                    "left" => pins.left = true,
                    "top" => pins.top = true,
                    "right" => pins.right = true,
                    "bottom" => pins.bottom = true,
                    _ => {}
                }
            }
        }
        if let Some(TreeValue::ListDouble(offset)) = scene.value(node, PIN_OFFSET)
            && let [left, top, right, bottom] = offset[..]
        {
            pins.offset = [left, top, right, bottom];
        }
        pins
    }

    /// Whether any edge is pinned.
    pub(super) fn any(&self) -> bool {
        self.left || self.top || self.right || self.bottom
    }

    /// Whether both of an axis's edges are pinned, so the size on it follows the parent's: `(width, height)`.
    fn follows(&self) -> (bool, bool) {
        (self.left && self.right, self.top && self.bottom)
    }
}

/// What the node holds for `key` (`x`, `y`, `width` or `height`): the tree's value, else what the scene draws it with, which is
/// what a node that was never written has.
fn held(scene: &Scene, node: NodeId, key: &str) -> f64 {
    if let Some(number) = scene.number(node, key) {
        return number;
    }
    let drawn = match key {
        "x" => scene.property(node, VisualProperty::OffsetX).ok(),
        "y" => scene.property(node, VisualProperty::OffsetY).ok(),
        "width" => scene.property(node, VisualProperty::Width).ok(),
        "height" => scene.property(node, VisualProperty::Height).ok(),
        _ => None,
    };
    match drawn {
        Some(PropertyValue::Number(number)) => f64::from(number),
        _ => 0.0,
    }
}

/// How many parents `node` has.
fn depth(scene: &Scene, node: NodeId) -> usize {
    let mut depth = 0;
    let mut at = node;
    while let Some(parent) = scene.parent(at) {
        depth += 1;
        at = parent;
    }
    depth
}

/// One axis of a pinned node: where it starts in its parent's plane and how long it is, for a parent `room` long. `start` and
/// `end` are the distances of the pinned edges from the parent's, `own_start` and `own_length` what the node held.
fn pinned_axis(room: f64, start: Option<f64>, end: Option<f64>, own_start: f64, own_length: f64) -> (f64, f64) {
    match (start, end) {
        (Some(start), Some(end)) => (start, (room - start - end).max(0.0).round()),
        (Some(start), None) => (start, own_length),
        (None, Some(end)) => (room - end - own_length, own_length),
        (None, None) => (own_start, own_length),
    }
}

impl Composer {
    /// The nodes the plugin wrote a `pin` or `pin_offset` on: a node with a pin is worked out from now on, and one whose pins
    /// were cleared is left where it was worked out last.
    pub fn note_pin_writes(&mut self, nodes: &[NodeId]) {
        for node in nodes {
            if self.scene.contains(*node) && Pins::of(&self.scene, *node).any() {
                self.pinned.insert(*node);
            } else {
                self.pinned.remove(node);
            }
        }
        // The places the writes ask for are in the scene before anything reads it again, not only from the next frame.
        self.resolve_pins();
    }

    /// The size each window shows: the size of its client's content, else its node's. A window that is closing shows its last
    /// picture and is not followed.
    fn shown_sizes(&self) -> BTreeMap<NodeId, Size> {
        self.windows
            .values()
            .filter(|entry| entry.closing.is_none())
            .filter_map(|entry| {
                let node = entry.node?;
                let size = match entry.content {
                    Some(content) => Self::frame_size(entry, content),
                    None => self.scene.bounds(node)?.size(),
                };
                Some((node, size))
            })
            .collect()
    }

    /// Puts `node` at `x`, `y` in its parent's plane with the size `width` by `height`, changing only what differs, and writes
    /// to the tree the numbers `decided` names (`x`, `y`, `width`, `height`): those a pin decides.
    fn place_pinned(&mut self, node: NodeId, rect: [f64; 4], decided: [bool; 4]) {
        let Some(bounds) = self.scene.bounds(node) else {
            return;
        };
        let [x, y, width, height] = rect;
        let (width, height) = (width.max(0.0) as u32, height.max(0.0) as u32);
        if bounds.width != width || bounds.height != height {
            let _ = self
                .scene
                .set_bounds(node, Rect::new(bounds.x, bounds.y, width, height));
        }
        for (property, value) in [(VisualProperty::OffsetX, x), (VisualProperty::OffsetY, y)] {
            let wanted = value as f32;
            if matches!(self.scene.property(node, property), Ok(PropertyValue::Number(have)) if have != wanted) {
                let _ = self.scene.set_property(node, property, PropertyValue::Number(wanted));
            }
        }
        let keys = [
            member::node::X,
            member::node::Y,
            member::node::WIDTH,
            member::node::HEIGHT,
        ];
        let numbers = [x, y, f64::from(width), f64::from(height)];
        for ((key, number), decided) in keys.into_iter().zip(numbers).zip(decided) {
            if decided {
                self.write(node, key, TreeValue::Double(number));
            }
        }
    }

    /// Works out the place and size of every pinned node from its parent's size, parents before children. Called at the start of
    /// a frame, before the scene's damage is taken, so the frame draws and hits what it worked out.
    pub(super) fn resolve_pins(&mut self) {
        if self.pinned.is_empty() {
            return;
        }
        let scene = &self.scene;
        self.pinned.retain(|node| scene.contains(*node));
        let shown = self.shown_sizes();
        let mut order: Vec<(usize, NodeId)> = self
            .pinned
            .iter()
            .map(|node| (depth(&self.scene, *node), *node))
            .collect();
        order.sort_unstable();
        for (_, node) in order {
            let Some(parent) = self.scene.parent(node) else {
                continue;
            };
            let Some(room) = shown
                .get(&parent)
                .copied()
                .or_else(|| self.scene.bounds(parent).map(Rect::size))
            else {
                continue;
            };
            let pins = Pins::of(&self.scene, node);
            let [left, top, right, bottom] = pins.offset;
            let (x, width) = pinned_axis(
                f64::from(room.width),
                pins.left.then_some(left),
                pins.right.then_some(right),
                held(&self.scene, node, "x"),
                held(&self.scene, node, "width"),
            );
            let (y, height) = pinned_axis(
                f64::from(room.height),
                pins.top.then_some(top),
                pins.bottom.then_some(bottom),
                held(&self.scene, node, "y"),
                held(&self.scene, node, "height"),
            );
            let (wide, tall) = pins.follows();
            self.place_pinned(
                node,
                [x, y, width, height],
                [pins.left || pins.right, pins.top || pins.bottom, wide, tall],
            );
        }
    }

    /// The nodes under `window` that its new size has to wait for: a child of the window that is visible, follows its size
    /// (`pin` on both edges of an axis) and has a picture painted for that size (`repaint_on_resize`), with the axes it follows.
    fn sized_nodes(&self, window: WindowId) -> Vec<(NodeId, Pins)> {
        let Some(root) = self.windows.get(&window).and_then(|entry| entry.node) else {
            return Vec::new();
        };
        self.pinned
            .iter()
            .filter(|node| self.scene.parent(**node) == Some(root))
            .filter(|node| {
                matches!(self.scene.value(**node, REPAINT_ON_RESIZE), Some(TreeValue::Bool(true)))
                    && self.scene.visible(**node) == Some(true)
            })
            .map(|node| (*node, Pins::of(&self.scene, *node)))
            .filter(|(_, pins)| {
                let (wide, tall) = pins.follows();
                wide || tall
            })
            .collect()
    }

    /// Whether some node of `window` has a picture painted for the size of the window, so that a new size of it has to wait
    /// for the picture ([`Composer::pictures_fit`]).
    #[must_use]
    pub fn window_waits_for_pictures(&self, window: WindowId) -> bool {
        !self.sized_nodes(window).is_empty()
    }

    /// Whether every node that has a picture painted for the window's size (`repaint_on_resize`) has one for a window of `size`
    /// (width, height): `ceil(length * buffer_scale)` pixels on each axis it follows. True when no node waits for one.
    #[must_use]
    pub fn pictures_fit(&self, window: WindowId, size: (u32, u32)) -> bool {
        self.sized_nodes(window).into_iter().all(|(node, pins)| {
            let Some(TreeValue::Bytes(echoed)) = self.scene.value(node, PIXELS) else {
                return false;
            };
            let Some((picture_width, picture_height)) = gnoblin_render::pixels::echoed_size(echoed) else {
                return false;
            };
            let scale = self
                .scene
                .number(node, BUFFER_SCALE)
                .filter(|scale| *scale > 0.0)
                .unwrap_or(1.0);
            let [left, top, right, bottom] = pins.offset;
            let (wide, tall) = pins.follows();
            let needs = |room: u32, near: f64, far: f64| {
                let length = (f64::from(room) - near - far).max(0.0).round();
                (length * scale).ceil() as u64
            };
            (!wide || u64::from(picture_width) == needs(size.0, left, right))
                && (!tall || u64::from(picture_height) == needs(size.1, top, bottom))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::pinned_axis;

    #[test]
    fn both_edges_pinned_follow_the_parent_whatever_the_node_held() {
        assert_eq!(pinned_axis(1000.0, Some(10.0), Some(20.0), 3.0, 50.0), (10.0, 970.0));
        assert_eq!(pinned_axis(1024.0, Some(0.0), Some(0.0), 0.0, 1.0), (0.0, 1024.0));
    }

    #[test]
    fn a_parent_smaller_than_the_offsets_leaves_a_node_of_no_size() {
        assert_eq!(pinned_axis(10.0, Some(8.0), Some(8.0), 0.0, 5.0), (8.0, 0.0));
    }

    #[test]
    fn one_pinned_edge_keeps_the_nodes_own_length() {
        assert_eq!(pinned_axis(500.0, Some(12.0), None, 99.0, 40.0), (12.0, 40.0));
        assert_eq!(pinned_axis(500.0, None, Some(12.0), 99.0, 40.0), (448.0, 40.0));
    }

    #[test]
    fn no_pinned_edge_leaves_the_node_where_it_is() {
        assert_eq!(pinned_axis(500.0, None, None, 7.0, 40.0), (7.0, 40.0));
    }
}
