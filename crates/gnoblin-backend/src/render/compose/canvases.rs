//! Buffers: the picture of each `buffer` node, the pixels a plugin rendered, and the layers that draw them. Gnoblin
//! draws no UI of its own; a buffer is the one node that shows pixels a plugin made.
//!
//! A move out of `compose.rs`: these are methods of [`Composer`] and read its fields.

use super::*;
use gnoblin_render::PixelsUpdate;

/// A `buffer` node's picture, and the image, or `None` when it holds none.
///
/// The picture is kept until the node's `pixels` is written again. `revision` is the scene's count of byte writes to
/// the node, so a rewrite of an equal picture is taken too: comparing bytes every frame would cost more than the rare
/// repeated write.
#[derive(Debug)]
pub(super) struct CanvasPicture {
    pub(super) revision: u64,
    pub(super) image: Option<Arc<Image>>,
    /// What the picture is, and that it was replaced each time the plugin handed a new one.
    pub(super) track: ContentTrack,
    /// Whether every pixel of the picture is opaque, worked out once when it is taken: in 3D such a picture hides what
    /// lies behind it through the depth test, whatever order the layers are drawn in.
    pub(super) opaque: bool,
}

impl Composer {
    /// Takes the picture of each `buffer` node whose `pixels` was written since, and publishes the scale it should be
    /// rendered at. The scene already damaged the node's rectangle when the pixels or the size changed, so taking a
    /// picture adds no damage of its own.
    pub(super) fn render_canvases(&mut self) {
        let buffers = self.canvas_nodes();
        self.canvases.retain(|buffer, _| buffers.contains(buffer));
        for buffer in buffers {
            let Some(revision) = self.scene.content_revision(buffer) else {
                continue;
            };
            // The plugin renders at the scale it is told; the compositor only draws what it was handed.
            let scale = self.canvas_scale(buffer);
            self.write(buffer, member::buffer::BUFFER_SCALE, TreeValue::Double(scale.as_f64()));
            if self
                .canvases
                .get(&buffer)
                .is_some_and(|picture| picture.revision == revision)
            {
                continue;
            }
            let one_write = self
                .canvases
                .get(&buffer)
                .is_some_and(|picture| picture.revision.checked_add(1) == Some(revision));
            let before = self
                .canvases
                .get(&buffer)
                .and_then(|picture| picture.image.as_deref().map(Image::size));
            let (image, damage) = self.buffer_image(buffer);
            // The picture is new pixels, under the key the buffer has had since it was made. What it names as changed
            // holds only when it is the one write since the last picture (a skipped write's damage is not here) and
            // keeps the picture's size.
            let mut track = self
                .canvases
                .get(&buffer)
                .map_or_else(ContentTrack::new, |picture| picture.track.clone());
            let after = image.as_deref().map(Image::size);
            if one_write && before.is_some() && before == after && !damage.is_empty() {
                track.replaced_in_part(damage.into());
            } else {
                track.replaced();
            }
            let opaque = image.as_deref().is_some_and(wholly_opaque);
            self.canvases.insert(
                buffer,
                CanvasPicture {
                    revision,
                    image,
                    track,
                    opaque,
                },
            );
        }
    }

    /// The scale a buffer should be rendered at: the largest among the outputs it is on, so it is sharp on each and
    /// only shrunk on a lower-density neighbour. A buffer on no output is rendered at one.
    pub(super) fn canvas_scale(&self, buffer: NodeId) -> Scale {
        let placed = self.scene.absolute_bounds(buffer);
        let mut best: Option<Scale> = None;
        for (output, rect) in self.scene.outputs() {
            if placed.is_some_and(|placed| placed.intersection(*rect).is_none()) {
                continue;
            }
            let scale = self.output_scales.get(output).copied().unwrap_or(Scale::IDENTITY);
            if best.is_none_or(|best| scale.as_f64() > best.as_f64()) {
                best = Some(scale);
            }
        }
        best.unwrap_or(Scale::IDENTITY)
    }

    /// The image of a `buffer`'s pixels, or `None` when it holds none, and the rectangles the write that brought it
    /// changed (empty when it names none, or brought no picture). The tree checked the picture when it was written.
    ///
    /// The picture is taken out of the scene, so the composer's image is the only copy of the rows: the renderers draw
    /// from it, and it is what a GPU reset, a renderer switch or a new output uploads again. A write that carried no
    /// picture (the revision moved for another bytes value) keeps the image it has.
    pub(super) fn buffer_image(&mut self, buffer: NodeId) -> (Option<Arc<Image>>, Vec<Rect>) {
        match self.scene.take_pixels(buffer) {
            PixelsUpdate::Unchanged => (
                self.canvases.get(&buffer).and_then(|picture| picture.image.clone()),
                Vec::new(),
            ),
            PixelsUpdate::Cleared => (None, Vec::new()),
            PixelsUpdate::Picture(mut bytes) => {
                let Ok(picture) = gnoblin_render::pixels::decode(&bytes) else {
                    return (None, Vec::new());
                };
                let (width, height) = (picture.width, picture.height);
                let rows_at = bytes.len() - picture.rows.len();
                let damage = picture.damage;
                // The header and the damage come off the front: the rows move up in the buffer they arrived in.
                bytes.drain(..rows_at);
                let image = Image::new(Size::new(width, height), width as usize * 4, bytes).map(Arc::new);
                (image, damage)
            }
        }
    }

    /// Every `buffer` node in the scene.
    pub(super) fn canvas_nodes(&self) -> BTreeSet<NodeId> {
        self.scene
            .node_ids()
            .filter(|node| self.scene.class(*node) == Some(member::class::BUFFER))
            .collect()
    }

    /// The picture a `buffer` node holds, or `None` when it has none to draw.
    #[must_use]
    pub fn canvas_picture(&self, canvas: NodeId) -> Option<Arc<Image>> {
        self.canvases.get(&canvas)?.image.clone()
    }

    /// The buffers that are drawn before the window they hang under, by that window's node: each buffer child of a
    /// window node whose `placement` is `under` (it is `behind` in the scene) and everything beneath it, in paint order.
    /// A buffer is otherwise drawn after its parent, in front of the window's content.
    pub(super) fn canvases_under_windows(&self) -> BTreeMap<NodeId, Vec<NodeId>> {
        let mut under = BTreeMap::new();
        for entry in self.windows.values() {
            let Some(window_node) = entry.node else {
                continue;
            };
            let mut nodes = Vec::new();
            let mut pending: Vec<NodeId> = self
                .scene
                .children(window_node)
                .unwrap_or(&[])
                .iter()
                .rev()
                .copied()
                .filter(|child| {
                    self.scene.behind(*child) == Some(true) && self.scene.class(*child) == Some(member::class::BUFFER)
                })
                .collect();
            while let Some(next) = pending.pop() {
                nodes.push(next);
                pending.extend(self.scene.children(next).unwrap_or(&[]).iter().rev());
            }
            if !nodes.is_empty() {
                under.insert(window_node, nodes);
            }
        }
        under
    }

    /// Adds the layer of a `buffer` node's picture, where the scene places the node now and at the opacity and
    /// corner radius it composes to. A frame part of a window whose client lags a resize draws the picture it kept at
    /// the client's size, where it sat then against the window ([`super::frame_hold`]).
    pub(super) fn push_canvas(&self, canvas: NodeId, output: Rect, frame: &mut OutputFrame, spatial: &mut bool) {
        let Some(picture) = self.canvases.get(&canvas) else {
            return;
        };
        let held = self.frame_parts.get(&canvas).and_then(|part| part.held.as_ref());
        let (image, key) = match held {
            Some(held) => (&held.image, Arc::clone(&held.key)),
            None => match picture.image.as_ref() {
                Some(image) => (image, picture.track.key()),
                None => return,
            },
        };
        let placed = match held {
            Some(held) => Some(held.placed),
            None => self.scene.content_bounds(canvas),
        };
        let (Some(placed), Some(transform), Some(opacity)) = (
            placed,
            self.scene.transform(canvas),
            self.scene.composed_opacity(canvas),
        ) else {
            return;
        };
        let mut dst = Rect::new(
            placed.x.round() as i32 - output.x,
            placed.y.round() as i32 - output.y,
            placed.width.round() as u32,
            placed.height.round() as u32,
        );
        let model = self.model(canvas, output);
        let on_output = match model {
            Some(_) => self
                .scene
                .absolute_bounds(canvas)
                .is_some_and(|bounds| bounds.intersection(output).is_some()),
            None => dst.intersection(Rect::new(0, 0, output.width, output.height)).is_some(),
        };
        if !on_output {
            return;
        }
        if model.is_some() && !*spatial {
            frame.push_damage(Rect::new(0, 0, output.width, output.height));
            *spatial = true;
        }
        if model.is_some()
            && let Some(bounds) = self.scene.bounds(canvas)
        {
            // A canvas a matrix places is a rectangle of its own plane, its picture stretched over its bounds.
            dst = Rect::new(dst.x, dst.y, bounds.width, bounds.height);
        }
        let size = image.size();
        // A decoration child of a rounded window (its titlebar) takes the window's radius and is clipped to the
        // window's frame, so the bar and the content have one set of corners and not two.
        // A layer over or under the window (`placement`) is not part of the frame and is not rounded to it.
        let parent = (transform.corner_radius <= 0.0 && self.scene.framed(canvas) != Some(false))
            .then(|| self.scene.parent(canvas))
            .flatten()
            .filter(|parent| self.window_of_node(*parent).is_some());
        let inherited = parent
            .and_then(|parent| self.window_shape(parent, output).map(|shape| (parent, shape)))
            .filter(|(_, shape)| shape.radius > 0.0);
        let (corner_radius, silhouette) = match (inherited, model) {
            (Some((_, shape)), None) => (shape.radius, Some(shape.rect)),
            // In 3D the frame is stated in the canvas's own plane, from its corner, as its window's content states it.
            (Some((parent, shape)), Some(_)) => {
                let silhouette = self.window_frame_local(parent).map(|frame| {
                    let offset = transform.base.offset;
                    Rect::new(
                        dst.x + (frame.x - offset.x).round() as i32,
                        dst.y + (frame.y - offset.y).round() as i32,
                        frame.width.round() as u32,
                        frame.height.round() as u32,
                    )
                });
                (shape.radius, silhouette)
            }
            (None, _) => (transform.corner_radius, None),
        };
        // A wholly opaque picture at full opacity with square corners hides what lies behind it in 3D: it writes depth, so a
        // layer behind it stays hidden and one just in front of it shows, whatever order the layers are drawn in (layers
        // that let what is behind show are drawn from the back by their middles, which puts a view one pixel before a
        // cube's turned face behind the face when it sits on the face's far half).
        let model = model.map(|model| Model {
            opaque: held.is_none() && picture.opaque && opacity >= 1.0 && corner_radius <= 0.0 && silhouette.is_none(),
            ..model
        });
        let space = match model {
            Some(_) => LayerSpace::Plane {
                node: canvas,
                origin: (0.0, 0.0),
            },
            None => LayerSpace::Flat {
                origin: (f64::from(dst.x + output.x), f64::from(dst.y + output.y)),
            },
        };
        let effects = self.bent_effects(
            self.scene.effects(canvas).cloned().unwrap_or_else(Effects::new),
            canvas,
            space,
            (f64::from(dst.width), f64::from(dst.height)),
        );
        frame.push_layer(Layer::Surface(Surface {
            source: SurfaceSource::Picture(Arc::clone(image)),
            src: RectF {
                x: 0.0,
                y: 0.0,
                width: f64::from(size.width),
                height: f64::from(size.height),
            },
            dst,
            transform: Transform::Normal,
            opacity,
            tint: Color::new(1.0, 1.0, 1.0, 1.0),
            corner_radius,
            silhouette,
            effects,
            model,
            secure: self.secure_scope.contains(&canvas),
            content: Some(key),
        }));
    }
}

/// Whether every pixel of `image` is opaque. An image with no pixels is not.
fn wholly_opaque(image: &Image) -> bool {
    let size = image.size();
    let row = size.width as usize * 4;
    size.width > 0
        && size.height > 0
        && image
            .data()
            .chunks(image.stride())
            .take(size.height as usize)
            .all(|line| line[..row].as_chunks::<4>().0.iter().all(|pixel| pixel[3] == u8::MAX))
}
