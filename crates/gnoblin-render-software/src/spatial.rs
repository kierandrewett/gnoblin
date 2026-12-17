//! The layers a matrix places ([`Model`]): drawn through their matrix with a depth test, as the GPU renderers draw them.
//!
//! A layer carries a model when its node is tilted, moved in depth or drawn under a perspective camera: the faces of a
//! cube of workspaces, a View standing on one of them, a window turned in 3D. Pixman composites upright rectangles, so
//! these layers are drawn here, pixel by pixel, on a [`Patch`] of the output, by the rules of the GLES renderer
//! (`spatial_order` and `draw_parts` in `gnoblin-render-gles`):
//!
//! - They are drawn after every flat layer, over the flat picture, and before the overlay and the cursor.
//! - The opaque ones are drawn first, nearest first, and write depth; then the transparent ones, farthest first, which
//!   test depth and do not write it. A layer's place in the order is the depth of its middle. The depth starts at the
//!   far plane on every frame, so a layer hides another only where it is nearer.
//! - A pixel is drawn when its centre maps back into the layer's rectangle on the layer's own plane, and the plane point
//!   lies in front of the camera, between its near and far planes: the volume a GPU clips a quad to. The plane maps to
//!   the output by a homography, and the pixel centre through its inverse is the plane point, so a picture is sampled
//!   with the perspective a GPU interpolates it with.
//! - A surface's pixels are sampled bilinearly with their edge pixels repeated beyond the edge, as a GPU samples a
//!   texture; a solid is its colour. Both take the layer's opacity and are cut to its rounded corners on its own plane.
//! - The layer's effects (shadows, background, borders, filter) are not drawn: this renderer states no
//!   `spatial_effects`, and the node's `skipped` list names them `unsupported-effect-on-3d`.

use gnoblin_render_frame::effect::MAX_RADIUS;
use gnoblin_render_frame::frame::{Layer, Model, Surface};
use gnoblin_render_frame::geometry::TextureMap;
use gnoblin_types::{Color, Rect, Scale};

use crate::raster::{self, Patch};

/// A layer of the frame that a matrix places, and where it comes in the 3D pass.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Placed {
    /// The layer's place in the frame's list.
    pub(crate) index: usize,
    /// The depth of the layer's middle, 0 at the near plane and 1 at the far one.
    depth: f64,
    /// Whether the layer writes depth: its model says its pixels are opaque.
    opaque: bool,
}

/// The model of `layer`, or `None` for a flat layer and the overlay.
pub(crate) fn model_of(layer: &Layer) -> Option<&Model> {
    match layer {
        Layer::Solid(solid) => solid.model.as_ref(),
        Layer::Surface(surface) => surface.model.as_ref(),
        Layer::Overlay(_) => None,
    }
}

/// The layers of `layers` a matrix places, in the order the 3D pass draws them, into `order`: the opaque ones nearest
/// first, then the transparent ones farthest first, each group in list order where two are at one depth.
pub(crate) fn order(layers: &[Layer], order: &mut Vec<Placed>) {
    order.clear();
    for (index, layer) in layers.iter().enumerate() {
        let (Some(model), Some(dst)) = (model_of(layer), dst_of(layer)) else {
            continue;
        };
        let [_, _, z, w] = model
            .matrix
            .apply([f64::from(dst.width) / 2.0, f64::from(dst.height) / 2.0, 0.0, 1.0]);
        order.push(Placed {
            index,
            depth: (z / w + 1.0) / 2.0,
            opaque: model.opaque,
        });
    }
    order.sort_by(|a, b| {
        b.opaque.cmp(&a.opaque).then_with(|| {
            if a.opaque {
                a.depth.total_cmp(&b.depth)
            } else {
                b.depth.total_cmp(&a.depth)
            }
        })
    });
}

/// The rectangle a layer's plane has: its `dst`, whose size is the plane's and whose place the matrix already holds.
fn dst_of(layer: &Layer) -> Option<Rect> {
    match layer {
        Layer::Solid(solid) => Some(solid.dst),
        Layer::Surface(surface) => Some(surface.dst),
        Layer::Overlay(_) => None,
    }
}

/// A layer's pixels as the 3D pass samples them: its imported texture read back, premultiplied, rows packed, and the
/// part of it the layer shows.
pub(crate) struct Texels<'a> {
    /// The texture's pixels in the byte order of `READBACK_FORMAT`, `width * 4` bytes a row.
    pub(crate) bytes: &'a [u8],
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// How the layer's plane maps onto the texture, in texture coordinates from 0 to 1.
    pub(crate) map: TextureMap,
}

impl Texels<'_> {
    /// The mapping of `surface`'s crop, `src` in the texels of a texture of `width` by `height`, under its buffer
    /// transform.
    pub(crate) fn map_of(surface: &Surface, src: [f64; 4], width: u32, height: u32) -> TextureMap {
        let (width, height) = (f64::from(width), f64::from(height));
        TextureMap::oriented(
            [
                (src[0] / width) as f32,
                (src[1] / height) as f32,
                (src[2] / width) as f32,
                (src[3] / height) as f32,
            ],
            surface.transform,
        )
    }

    /// The premultiplied colour at `local`, a point of the layer's plane from 0 to 1 across it: the four texels round
    /// it blended by their distance, an edge texel standing in for every texel beyond the edge.
    fn sample(&self, local: [f32; 2]) -> [f32; 4] {
        let [u, v] = self.map.sample(local);
        let x = f64::from(u) * f64::from(self.width) - 0.5;
        let y = f64::from(v) * f64::from(self.height) - 0.5;
        let (left, top) = (x.floor(), y.floor());
        let (across, down) = ((x - left) as f32, (y - top) as f32);
        let column = |at: f64| at.clamp(0.0, f64::from(self.width - 1)) as usize;
        let row = |at: f64| at.clamp(0.0, f64::from(self.height - 1)) as usize;
        let texel = |column: usize, row: usize| {
            let at = (row * self.width as usize + column) * 4;
            let pixel = &self.bytes[at..at + 4];
            pixel.iter().map(|byte| f32::from(*byte) / 255.0)
        };
        let (x0, x1, y0, y1) = (column(left), column(left + 1.0), row(top), row(top + 1.0));
        let mut colour = [0.0; 4];
        let weights = [
            ((x0, y0), (1.0 - across) * (1.0 - down)),
            ((x1, y0), across * (1.0 - down)),
            ((x0, y1), (1.0 - across) * down),
            ((x1, y1), across * down),
        ];
        for ((column, row), weight) in weights {
            for (channel, value) in colour.iter_mut().zip(texel(column, row)) {
                *channel += value * weight;
            }
        }
        colour
    }
}

/// What a placed layer draws: a surface's pixels at an opacity, or a solid colour, premultiplied.
pub(crate) enum Paint<'a> {
    Pixels(Texels<'a>, f32),
    Colour([f32; 4]),
}

impl Paint<'_> {
    /// A solid's paint: its colour under its tint, premultiplied.
    pub(crate) fn solid(colour: Color) -> Self {
        let alpha = colour.a.clamp(0.0, 1.0);
        Self::Colour([
            colour.r.clamp(0.0, 1.0) * alpha,
            colour.g.clamp(0.0, 1.0) * alpha,
            colour.b.clamp(0.0, 1.0) * alpha,
            alpha,
        ])
    }

    fn at(&self, local: [f32; 2]) -> [f32; 4] {
        match self {
            Self::Pixels(texels, opacity) => texels.sample(local).map(|channel| channel * opacity),
            Self::Colour(colour) => *colour,
        }
    }
}

/// The output's pixels the 3D pass draws on, with the depth of each, which starts at the far plane.
pub(crate) struct Target<'a> {
    pub(crate) patch: &'a mut Patch,
    /// One depth a pixel of the patch, row by row: 1 is the far plane.
    pub(crate) depth: &'a mut [f32],
    pub(crate) scale: Scale,
}

/// Draws `layer`, whose place in the pass is `placed`, with `paint` into `target`.
pub(crate) fn draw(target: &mut Target<'_>, layer: &Layer, placed: Placed, paint: &Paint<'_>) {
    let (Some(model), Some(dst)) = (model_of(layer), dst_of(layer)) else {
        return;
    };
    let (corner, silhouette) = match layer {
        Layer::Solid(solid) => (solid.corner_radius, solid.silhouette),
        Layer::Surface(surface) => (surface.corner_radius, surface.silhouette),
        Layer::Overlay(_) => return,
    };
    let Some(plane) = Plane::new(&model.matrix.m, target.scale) else {
        return;
    };
    let (width, height) = (f64::from(dst.width), f64::from(dst.height));
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    // The rounded rectangle the layer is cut to, on its own plane from its corner, in physical pixels: its silhouette
    // when it is one part of a larger frame, else its own rectangle.
    let factor = target.scale.as_f64();
    let radius = (f64::from(corner.max(0.0)) * factor).min(f64::from(MAX_RADIUS)) as f32;
    let shape = silhouette.map_or([0.0, 0.0, width, height], |frame| {
        [
            f64::from(frame.x - dst.x),
            f64::from(frame.y - dst.y),
            f64::from(frame.width),
            f64::from(frame.height),
        ]
    });
    let shape = shape.map(|value| (value * factor) as f32);

    let area = target.patch.rect;
    let (columns, rows) = plane.span([width, height], area);
    for y in rows {
        for x in columns.clone() {
            let Some((u, v)) = plane.locate(f64::from(x) + 0.5, f64::from(y) + 0.5) else {
                continue;
            };
            if !(u >= 0.0 && u < width && v >= 0.0 && v < height) {
                continue;
            }
            let Some(depth) = plane.depth(u, v) else {
                continue;
            };
            let at = (y - area.loc.y) as usize * area.size.w as usize + (x - area.loc.x) as usize;
            if depth >= target.depth[at] {
                continue;
            }
            let mut colour = paint.at([(u / width) as f32, (v / height) as f32]);
            if radius > 0.0 {
                let coverage = raster::point_coverage(
                    (u * factor) as f32 - shape[0],
                    (v * factor) as f32 - shape[1],
                    shape[2],
                    shape[3],
                    radius,
                );
                colour = colour.map(|channel| channel * coverage);
            }
            target.patch.over(x, y, colour);
            if placed.opaque {
                target.depth[at] = depth;
            }
        }
    }
}

/// A layer's plane mapped to the output's physical pixels, both ways.
struct Plane {
    /// The layer's matrix: a point `(u, v)` of its plane is `(X, Y, Z, W) = matrix · (u, v, 0, 1)` in the output's
    /// logical space before the divide.
    matrix: [[f64; 4]; 4],
    /// The plane-to-pixel homography: `(x, y, w) = forward · (u, v, 1)` and the pixel is `(x, y) / w`.
    forward: [[f64; 3]; 3],
    /// Its inverse: `(u, v, 1) ∝ inverse · (x, y, 1)`.
    inverse: [[f64; 3]; 3],
}

impl Plane {
    /// The map of a layer placed by `matrix` on an output of `scale`, or `None` when the plane is seen edge on or the
    /// matrix is not finite.
    fn new(matrix: &[[f64; 4]; 4], scale: Scale) -> Option<Self> {
        if !matrix.iter().flatten().all(|value| value.is_finite()) {
            return None;
        }
        let factor = scale.as_f64();
        // The plane's z is zero, so the homography's columns are the matrix's u, v and constant columns.
        let row = |row: usize, by: f64| [0, 1, 3].map(|column| matrix[row][column] * by);
        let forward = [row(0, factor), row(1, factor), row(3, 1.0)];
        let inverse = crate::view::invert3(&forward)?;
        Some(Self {
            matrix: *matrix,
            forward,
            inverse,
        })
    }

    /// The plane point under the physical pixel point `(x, y)`, or `None` when that pixel's ray runs along the plane.
    fn locate(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let dot = |row: &[f64; 3]| row[0] * x + row[1] * y + row[2];
        let w = dot(&self.inverse[2]);
        let (u, v) = (dot(&self.inverse[0]) / w, dot(&self.inverse[1]) / w);
        (u.is_finite() && v.is_finite()).then_some((u, v))
    }

    /// The depth of the plane point `(u, v)`, 0 at the near plane and 1 at the far one, or `None` when the point is
    /// behind the camera or outside the near and far planes: the clip volume `-W <= Z <= W`, `W > 0`.
    fn depth(&self, u: f64, v: f64) -> Option<f32> {
        let at = |row: usize| self.matrix[row][0] * u + self.matrix[row][1] * v + self.matrix[row][3];
        let (z, w) = (at(2), at(3));
        (w > 0.0 && z.abs() <= w).then(|| ((z / w + 1.0) / 2.0) as f32)
    }

    /// The columns and rows of `area` that can hold a pixel centre of the plane's rectangle of `size`, as half-open
    /// ranges: the bounding box of its four corners on the output, a pixel wider on each side, when all four are in
    /// front of the camera; the whole area when one is not, as the rectangle then reaches the horizon.
    fn span(&self, size: [f64; 2], area: raster::Area) -> (std::ops::Range<i32>, std::ops::Range<i32>) {
        let (left, top) = (area.loc.x, area.loc.y);
        let (right, bottom) = (left + area.size.w, top + area.size.h);
        let whole = (left..right, top..bottom);
        let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for (u, v) in [(0.0, 0.0), (size[0], 0.0), (0.0, size[1]), (size[0], size[1])] {
            let at = |row: &[f64; 3]| row[0] * u + row[1] * v + row[2];
            let w = at(&self.forward[2]);
            let (x, y) = (at(&self.forward[0]) / w, at(&self.forward[1]) / w);
            if !(w > 0.0 && x.is_finite() && y.is_finite()) {
                return whole;
            }
            low = [low[0].min(x), low[1].min(y)];
            high = [high[0].max(x), high[1].max(y)];
        }
        let clamp = |value: f64, from: i32, to: i32| value.clamp(f64::from(from), f64::from(to)) as i32;
        (
            clamp(low[0].floor() - 1.0, left, right)..clamp(high[0].ceil() + 1.0, left, right),
            clamp(low[1].floor() - 1.0, top, bottom)..clamp(high[1].ceil() + 1.0, top, bottom),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use gnoblin_render::Mat4;
    use gnoblin_render_frame::frame::Solid;
    use smithay::utils::Rectangle;

    const RED: Color = Color::new(1.0, 0.0, 0.0, 1.0);

    fn placed(matrix: Mat4, opaque: bool) -> Layer {
        let mut solid = Solid::new(Rect::new(0, 0, 10, 10), RED);
        solid.model = Some(Model { matrix, opaque });
        Layer::Solid(solid)
    }

    #[test]
    fn opaque_layers_come_first_nearest_first_and_transparent_ones_after_farthest_first() {
        let at = |z: f64| Mat4::translation(0.0, 0.0, z);
        let layers = vec![
            placed(at(0.5), false),
            placed(at(0.2), true),
            placed(at(-0.3), false),
            Layer::Solid(Solid::new(Rect::new(0, 0, 4, 4), RED)),
            placed(at(-0.6), true),
        ];
        let mut drawn = Vec::new();
        order(&layers, &mut drawn);
        let indices: Vec<usize> = drawn.iter().map(|placed| placed.index).collect();
        assert_eq!(indices, vec![4, 1, 0, 2], "a flat layer is not in the pass");
    }

    #[test]
    fn a_nearer_opaque_layer_hides_a_farther_one_whatever_the_order() {
        let red = placed(Mat4::translation(0.0, 0.0, -0.5), true);
        let blue = {
            let mut solid = Solid::new(Rect::new(0, 0, 10, 10), Color::new(0.0, 0.0, 1.0, 1.0));
            solid.model = Some(Model {
                matrix: Mat4::translation(2.0, 2.0, 0.5),
                opaque: true,
            });
            Layer::Solid(solid)
        };
        for layers in [vec![red.clone(), blue.clone()], vec![blue, red]] {
            let mut patch = Patch {
                rect: Rectangle::from_size((12, 12).into()),
                bytes: vec![0; 12 * 12 * 4],
            };
            let mut depth = vec![1.0; 12 * 12];
            let mut target = Target {
                patch: &mut patch,
                depth: &mut depth,
                scale: Scale::IDENTITY,
            };
            for layer in &layers {
                let at = Placed {
                    index: 0,
                    depth: 0.0,
                    opaque: true,
                };
                let paint = match layer {
                    Layer::Solid(solid) => Paint::solid(solid.colour),
                    _ => unreachable!(),
                };
                draw(&mut target, layer, at, &paint);
            }
            let pixel = |x: usize, y: usize| patch.bytes[(y * 12 + x) * 4..(y * 12 + x) * 4 + 4].to_vec();
            assert_eq!(
                pixel(5, 5),
                vec![255, 0, 0, 255],
                "the nearer layer shows where both lie"
            );
            assert_eq!(
                pixel(11, 11),
                vec![0, 0, 255, 255],
                "the farther one shows where it alone lies"
            );
        }
    }
}
