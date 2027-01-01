//! What the tree says a window is: its toplevel surface node and its `extent`.
//!
//! A window's node (class `window`) has one compositor-made child, the node of the client's own surface (class `surface`,
//! `role` `toplevel`). Its rectangle is the client's whole buffer, placed at the negative of the window geometry's origin,
//! so a shadow or a bar the client draws outside its window geometry is inside it. It is made with the window's node,
//! kept to the buffer and the geometry the client committed, and goes with the window's node, so a window has exactly one
//! and the plugin, which can neither make nor move nor destroy it (`gnoblin-render`'s transaction rules), cannot add another.
//! It is the window's first child, so what the plugin inserts under the window sits above it.
//!
//! The node describes the client's surface for the tree: the window's node still draws the buffer, and the pick still lands
//! on the window's node, so this node has `input` off and draws nothing.
//!
//! The window's `extent` is the rectangle the node's subtree draws into ([`gnoblin_render::Scene::subtree_extent`]), written
//! to the node when it changes, at most once a frame.

use super::views::{VIEW_FAR, VIEW_NEAR, VIEW_ORTHO_DEPTH, ViewFraming};
use super::*;

/// The `role` the toplevel surface node publishes.
const TOPLEVEL_ROLE: &str = "toplevel";

/// The scene node of a window's toplevel surface.
#[derive(Clone, Copy, Debug)]
pub(super) struct ToplevelNode {
    node: NodeId,
    /// The position and size last published to the tree, as `[x, y, width, height]`; NaN before the first.
    published: [f64; 4],
}

impl ToplevelNode {
    /// The node.
    pub(super) const fn node(self) -> NodeId {
        self.node
    }
}

impl Composer {
    /// The scene node of a window's toplevel surface, once the window has one: the child of [`Composer::window_node`] that
    /// stands for the client's whole buffer.
    #[must_use]
    pub fn window_toplevel_node(&self, window: WindowId) -> Option<NodeId> {
        self.windows.get(&window)?.toplevel.map(|toplevel| toplevel.node)
    }

    /// Makes a window's toplevel surface node when it has none, and brings it to the window's buffer and geometry: its
    /// rectangle is the buffer's size and it sits at the negative of the window geometry's origin. Does nothing while the
    /// window has no node or no content.
    pub(super) fn sync_toplevel_surface(&mut self, window: WindowId) {
        let Some(entry) = self.windows.get(&window) else {
            return;
        };
        let (Some(parent), Some(content)) = (entry.node, entry.content) else {
            return;
        };
        let bounds = Rect::from_size(content.size);
        let at = (-entry.surface_offset.0, -entry.surface_offset.1);
        let held = entry.toplevel;
        let mut toplevel = match held {
            Some(toplevel) => toplevel,
            None => match self.create_toplevel_node(parent, bounds, at) {
                Some(toplevel) => toplevel,
                None => return,
            },
        };
        let node = toplevel.node;
        if self.scene.bounds(node) != Some(bounds) {
            let _ = self.scene.set_bounds(node, bounds);
        }
        // Only the place is the compositor's: the rest of the transform (opacity, tint) is the plugin's to write.
        if let Some(mut transform) = self.scene.transform(node).copied() {
            let offset = Vec3::new(f64::from(at.0), f64::from(at.1), transform.base.offset.z);
            if transform.base.offset != offset {
                transform.base.offset = offset;
                let _ = self.scene.set_transform(node, transform);
            }
        }
        // A rectangle the plugin wrote that the compositor does not honour is published back, so the plugin reads where the
        // node is and not where it asked for it.
        for (index, key) in [
            member::node::X,
            member::node::Y,
            member::node::WIDTH,
            member::node::HEIGHT,
        ]
        .into_iter()
        .enumerate()
        {
            if matches!(self.scene.value(node, key), Some(TreeValue::Double(held)) if *held != toplevel.published[index])
            {
                toplevel.published[index] = f64::NAN;
            }
        }
        let rect = [
            f64::from(at.0),
            f64::from(at.1),
            f64::from(bounds.width),
            f64::from(bounds.height),
        ];
        self.write_rect(node, &mut toplevel.published, rect, 0);
        if let Some(entry) = self.windows.get_mut(&window) {
            entry.toplevel = Some(toplevel);
        }
    }

    /// Makes the node of a window's toplevel surface under the window's node `parent` and announces it to the tree.
    fn create_toplevel_node(&mut self, parent: NodeId, bounds: Rect, at: (i32, i32)) -> Option<ToplevelNode> {
        let Some(id) = self.node_ids.allocate() else {
            log::warn!(
                area = "render",
                "no compositor node id is left; a window has no toplevel surface node"
            );
            return None;
        };
        let mut spec = NodeSpec::new(bounds);
        spec.parent = Some(parent);
        spec.transform.base.offset = Vec3::new(f64::from(at.0), f64::from(at.1), 0.0);
        // The pointer reaches the client through the protocol engine's own surface lookup, which is what knows input
        // regions, and the window's node is what the scene's pick lands on: the pick passes through this node.
        spec.input = false;
        if let Err(error) = self.create(id, spec, class::SURFACE) {
            log::warn!(
                area = "render",
                ?error,
                "the window's toplevel surface node is refused; the window has none"
            );
            return None;
        }
        self.write(id, member::surface::ROLE, TreeValue::Text(TOPLEVEL_ROLE.to_owned()));
        self.write(id, member::surface::MAPPED, TreeValue::Bool(true));
        Some(ToplevelNode {
            node: id,
            published: [f64::NAN; 4],
        })
    }

    /// Writes each window's `extent` when its subtree changed since the last frame, or when it has none yet. `dirty` is
    /// the frame's dirty set: a change to a node dirties the node and every node above it, so a window is in it when
    /// anything under it changed.
    pub(super) fn publish_extents(&mut self, dirty: &BTreeSet<NodeId>) {
        let nodes: Vec<NodeId> = self.windows.values().filter_map(|entry| entry.node).collect();
        for node in nodes {
            if !dirty.contains(&node) && self.scene.value(node, member::window::EXTENT).is_some() {
                continue;
            }
            let Some(extent) = self.scene.subtree_extent(node) else {
                continue;
            };
            let value = vec![
                f64::from(extent.x),
                f64::from(extent.y),
                f64::from(extent.width),
                f64::from(extent.height),
            ];
            self.write(node, member::window::EXTENT, TreeValue::ListDouble(value));
        }
    }
}

/// What a capture of a window reads: the window node's subtree drawn over its extent. It is the window as it is, with
/// the client's surface and what it drew outside the window geometry, the frame and every other node the plugin put
/// under the window, the client's subsurfaces and its popups, and nothing outside the extent. A transparent picture: what
/// no node covers is clear.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowPicture {
    /// The window's node. It names the picture among the Views' ([`Composer::view_pictures`],
    /// [`Composer::view_scenes`]).
    pub node: NodeId,
    /// The rectangle of the window node's own plane the picture covers: the window's `extent`.
    pub extent: Rect,
    /// The scale the picture is drawn at: the largest scale of the outputs the window is on, so that a capture has the
    /// pixels the window has on screen.
    pub scale: Scale,
}

impl WindowPicture {
    /// The picture's size in pixels.
    #[must_use]
    pub fn pixels(&self) -> Size {
        pixel_size(Size::new(self.extent.width, self.extent.height), self.scale)
    }
}

impl Composer {
    /// What a capture of `window` reads, once the window has a node and its extent is not empty.
    #[must_use]
    pub fn window_picture(&self, window: WindowId) -> Option<WindowPicture> {
        self.window_picture_of(self.windows.get(&window)?.node?)
    }

    fn window_picture_of(&self, node: NodeId) -> Option<WindowPicture> {
        let extent = self.scene.subtree_extent(node)?;
        (extent.width > 0 && extent.height > 0).then(|| WindowPicture {
            node,
            extent,
            scale: self.canvas_scale(node),
        })
    }

    /// Tells the composer which windows a consumer reads now (a capture session, a frame or a still waiting). Only these
    /// have a picture: it is drawn when one starts to be read and given up when none does.
    pub fn set_captured_windows(&mut self, windows: &BTreeSet<WindowId>) {
        self.captured_windows = windows
            .iter()
            .filter_map(|window| self.windows.get(window)?.node)
            .collect();
    }

    /// The nodes of the windows a consumer reads ([`Composer::set_captured_windows`]).
    pub(super) fn window_picture_nodes(&self) -> BTreeSet<NodeId> {
        self.captured_windows
            .iter()
            .copied()
            .filter(|node| self.scene.class(*node) == Some(class::WINDOW))
            .collect()
    }

    /// The window node whose toplevel surface node is `node`.
    pub(super) fn toplevel_window_node(&self, node: NodeId) -> Option<NodeId> {
        self.windows
            .values()
            .find(|entry| entry.toplevel.is_some_and(|toplevel| toplevel.node == node))?
            .node
    }

    /// The window nodes among `nodes`.
    pub(super) fn window_nodes_of<'a>(&'a self, nodes: &'a BTreeSet<NodeId>) -> impl Iterator<Item = NodeId> + 'a {
        nodes
            .iter()
            .copied()
            .filter(|node| self.scene.class(*node) == Some(class::WINDOW))
    }

    /// How the picture of the window at `node` is drawn: its subtree seen from its root through an orthographic camera
    /// centred on its extent, one unit to the pixel, so the picture holds exactly the extent. `None` for a window with
    /// no extent.
    pub(super) fn window_framing(&self, node: NodeId) -> Option<ViewFraming> {
        let WindowPicture { extent, scale, .. } = self.window_picture_of(node)?;
        let camera = ViewCamera {
            position: Vec3::new(
                f64::from(extent.x) + f64::from(extent.width) / 2.0,
                f64::from(extent.y) + f64::from(extent.height) / 2.0,
                VIEW_ORTHO_DEPTH,
            ),
            rotation: Vec3::default(),
            projection: ViewProjection::Orthographic,
            near: VIEW_NEAR,
            far: VIEW_FAR,
        };
        Some(ViewFraming {
            size: Size::new(extent.width, extent.height),
            scale,
            source: Some(node),
            rig: ViewRig::Mono(camera),
            transparent: true,
            window: true,
        })
    }
}
