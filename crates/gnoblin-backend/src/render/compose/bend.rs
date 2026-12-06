//! Meshes: each layer of a bent subtree gets the mesh of the node that bends it, resampled over the layer's own rectangle.
//!
//! A plugin sets `mesh` on a node (`gnoblin_render::Mesh`, over the node's rectangle). Every layer drawn for that node or
//! for a node under it (a window's content, its popups and subsurfaces, its titlebar and other buffer nodes, its border
//! ring) is bent by it: a point of the layer moves where the mesh moves the same point of the bent node. The layer's mesh
//! has the bent node's columns and rows over the layer's own rectangle, in the space the layer is drawn in: the output's
//! logical pixels for a flat layer, the layer's own plane for a layer a [`Model`] places.
//!
//! The point goes through the bent node's plane and back with the scene's own matrices (`Scene::world_matrix`,
//! `Scene::local_point`), so a node that is scaled, moved or placed in 3D bends as its mesh says in its own pixels.

use super::*;

/// Where a layer's points lie, so they can be taken to the bent node's plane and back.
#[derive(Clone, Copy, Debug)]
pub(super) enum LayerSpace {
    /// A flat layer: the output's logical space, its rectangle at `origin` (the output's place added back).
    Flat { origin: (f64, f64) },
    /// A layer a model places: the plane of `node`, the layer's corner at `origin` in the node's own pixels.
    Plane { node: NodeId, origin: (f64, f64) },
}

impl Composer {
    /// The mesh of a layer of `node` whose rectangle is `size` logical pixels in `space`, or `None` when no node bends
    /// it, the renderer draws no mesh, or the mesh moves nothing there.
    pub(super) fn layer_mesh(&self, node: NodeId, space: LayerSpace, size: (f64, f64)) -> Option<Mesh> {
        if !self.meshes {
            return None;
        }
        let bent = self.scene.bent_by(node)?;
        let mesh = self.scene.mesh(bent)?;
        let bounds = self.scene.bounds(bent)?.to_f64();
        let bent_world = self.scene.world_matrix(bent)?;
        let node_world = match space {
            LayerSpace::Plane { .. } => Some(self.scene.world_matrix(node)?),
            LayerSpace::Flat { .. } => None,
        };
        let project = |world: &Mat4, x: f64, y: f64| -> Option<PointF> {
            let [px, py, _, w] = world.apply([x, y, 0.0, 1.0]);
            (w > 0.0 && w.is_finite()).then(|| PointF::new(px / w, py / w))
        };
        // The layer's point at (x, y) of its own space, on the output plane, and back.
        let to_output = |x: f64, y: f64| -> Option<PointF> {
            match (space, &node_world) {
                (LayerSpace::Flat { origin }, _) => Some(PointF::new(origin.0 + x, origin.1 + y)),
                (LayerSpace::Plane { origin, .. }, Some(world)) => project(world, origin.0 + x, origin.1 + y),
                (LayerSpace::Plane { .. }, None) => None,
            }
        };
        let from_output = |point: PointF| -> Option<(f64, f64)> {
            match space {
                LayerSpace::Flat { origin } => Some((point.x - origin.0, point.y - origin.1)),
                LayerSpace::Plane { node, origin } => {
                    let local = self.scene.local_point(node, point)?;
                    Some((local.x - origin.0, local.y - origin.1))
                }
            }
        };
        let (width, height) = size;
        let layer = Mesh::sampled(mesh.columns(), mesh.rows(), |u, v| {
            let (x, y) = (u * width, v * height);
            let moved = to_output(x, y)
                .and_then(|point| self.scene.local_point(bent, point))
                .and_then(|at| {
                    let [dx, dy] = mesh.at(
                        (at.x - bounds.x) / bounds.width.max(1.0),
                        (at.y - bounds.y) / bounds.height.max(1.0),
                    );
                    project(&bent_world, at.x + dx, at.y + dy)
                })
                .and_then(from_output);
            moved.map_or([0.0, 0.0], |(mx, my)| [mx - x, my - y])
        })
        .ok()?;
        (!layer.is_flat()).then_some(layer)
    }

    /// `effects` with the mesh of a layer of `node` (see [`Composer::layer_mesh`]).
    pub(super) fn bent_effects(
        &self,
        mut effects: Effects,
        node: NodeId,
        space: LayerSpace,
        size: (f64, f64),
    ) -> Effects {
        effects.set_mesh(self.layer_mesh(node, space, size));
        effects
    }

    /// The text `mesh: <reason>` for a node whose mesh is not drawn, for its `skipped` list.
    pub(super) fn skipped_mesh(&self, node: NodeId) -> Option<String> {
        (self.scene.mesh(node).is_some() && !self.meshes).then(|| format!("mesh: {SKIPPED_BY_RENDERER}"))
    }

    /// Whether the renderer draws meshes; the frame carries none otherwise, and a node's mesh is named in its
    /// `skipped` list. The compositor calls it once, from the renderer's [`Draws`](gnoblin_render_frame::capabilities::Draws).
    pub fn set_meshes(&mut self, meshes: bool) {
        self.meshes = meshes;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layer_of_a_bent_window_takes_the_mesh_moved_into_its_own_space() {
        let mut composer = Composer::new();
        let node = NodeId::new(9_000_000_001);
        composer.with_scene(|scene| {
            let mut transform = VisualTransform::IDENTITY;
            transform.base.offset = Vec3::new(100.0, 50.0, 0.0);
            transform.base.scale = Vec3::new(2.0, 2.0, 1.0);
            scene
                .insert(
                    node,
                    NodeSpec {
                        parent: None,
                        bounds: Rect::new(0, 0, 40, 20),
                        transform,
                        effects: Effects::new(),
                        kind: NodeKind::Visual,
                        visible: true,
                        clip: false,
                        input: true,
                    },
                )
                .expect("the node is inserted");
            // Every grid point moves 5 pixels right in the node's own pixels.
            let mesh = Mesh::sampled(2, 2, |_, _| [5.0, 0.0]).expect("a mesh");
            scene.set_mesh(node, Some(mesh)).expect("the mesh is set");
        });
        let placed = composer.scene.content_bounds(node).expect("the node is placed");
        let layer = composer
            .layer_mesh(
                node,
                LayerSpace::Flat {
                    origin: (placed.x, placed.y),
                },
                (placed.width, placed.height),
            )
            .expect("the layer is bent");
        assert_eq!((layer.columns(), layer.rows()), (2, 2));
        for offset in layer.offsets() {
            // The node is drawn at twice its size, so 5 of its pixels are 10 of the output's.
            assert!((offset[0] - 10.0).abs() < 1e-3 && offset[1].abs() < 1e-3, "{offset:?}");
        }
        composer.set_meshes(false);
        assert_eq!(
            composer.layer_mesh(node, LayerSpace::Flat { origin: (0.0, 0.0) }, (80.0, 40.0)),
            None,
            "a renderer that draws no mesh gets none"
        );
        assert_eq!(
            composer.skipped_mesh(node).as_deref(),
            Some("mesh: unsupported-by-renderer")
        );
    }
}
