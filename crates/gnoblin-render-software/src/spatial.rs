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

    /// The one colour every texel has, or `None` when they differ: a `buffer` node of one colour (a picture of one
    /// pixel stretched over the node) is drawn as that colour, with no sampling.
    fn uniform(&self) -> Option<[u8; 4]> {
        let (first, rest) = self.bytes.split_first_chunk::<4>()?;
        rest.as_chunks::<4>()
            .0
            .iter()
            .all(|texel| texel == first)
            .then_some(*first)
    }

    /// The premultiplied colour at texel coordinates `(x, y)`, where texel centres are whole numbers: the four texels
    /// round it blended by their distance, an edge texel standing in for every texel beyond the edge. The weights have
    /// eight bits of fraction, as a GPU's filter has.
    fn filtered(&self, x: f32, y: f32) -> [u8; 4] {
        // The floor of a coordinate above -1 without a call to `floorf`, which costs as much as the rest of the sample.
        let floor = |value: f32| (value.max(-1.0) + 1.0) as i32 - 1;
        let (left, top) = (floor(x), floor(y));
        let across = ((x - left as f32) * 256.0).clamp(0.0, 256.0) as u32;
        let down = ((y - top as f32) * 256.0).clamp(0.0, 256.0) as u32;
        let last = (self.width as i32 - 1, self.height as i32 - 1);
        let (x0, x1) = (left.clamp(0, last.0) as usize, (left + 1).clamp(0, last.0) as usize);
        let (y0, y1) = (top.clamp(0, last.1) as usize, (top + 1).clamp(0, last.1) as usize);
        let stride = self.width as usize * 4;
        let pair = |row: usize| {
            let line = &self.bytes[row * stride..(row + 1) * stride];
            let texel = |column: usize| -> [u32; 4] {
                let pixel: &[u8; 4] = line[column * 4..column * 4 + 4].try_into().unwrap_or(&[0; 4]);
                pixel.map(u32::from)
            };
            (texel(x0), texel(x1))
        };
        let ((a, b), (c, d)) = (pair(y0), pair(y1));
        std::array::from_fn(|channel| {
            let upper = a[channel] * (256 - across) + b[channel] * across;
            let lower = c[channel] * (256 - across) + d[channel] * across;
            ((upper * (256 - down) + lower * down + (1 << 15)) >> 16) as u8
        })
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
}

/// `colour` scaled by `share` out of 255, rounded.
fn scaled(colour: [u8; 4], share: u32) -> [u8; 4] {
    colour.map(|channel| ((u32::from(channel) * share + 127) / 255) as u8)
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

    // A layer of one colour is drawn without sampling; a surface's opacity is applied to each sample.
    let (one_colour, opacity) = match paint {
        Paint::Colour(colour) => (Some(colour.map(raster::to_byte)), 255),
        Paint::Pixels(texels, opacity) => {
            let opacity = u32::from(raster::to_byte(*opacity));
            (texels.uniform().map(|texel| scaled(texel, opacity)), opacity)
        }
    };
    let area = target.patch.rect;
    let stride = area.size.w as usize;
    let (columns, rows) = plane.span([width, height], area);
    let inverse = plane.inverse;
    let depth_plane = plane.depth_plane();
    // From the plane to texel coordinates, when the layer is sampled: one multiply and one add an axis.
    let (texel_scale, texel_origin, swap) = match paint {
        Paint::Pixels(texels, _) => {
            let [origin_x, origin_y, span_x, span_y] = texels.map.src;
            let (w, h) = (texels.width as f32, texels.height as f32);
            let (across, down) = (1.0 / width as f32, 1.0 / height as f32);
            (
                [
                    span_x * w * if texels.map.swap { down } else { across },
                    span_y * h * if texels.map.swap { across } else { down },
                ],
                [origin_x * w - 0.5, origin_y * h - 0.5],
                texels.map.swap,
            )
        }
        Paint::Colour(_) => ([0.0; 2], [0.0; 2], false),
    };
    for y in rows {
        let row = (y - area.loc.y) as usize * stride;
        // The plane point under each pixel centre of the row: the inverse homography of the first, then one column of it
        // added for each step to the right.
        let (first, centre) = (f64::from(columns.start) + 0.5, f64::from(y) + 0.5);
        let mut point = inverse.map(|line| line[0] * first + line[1] * centre + line[2]);
        let mut clip_z = depth_plane[0] * first + depth_plane[1] * centre + depth_plane[2];
        for x in columns.clone() {
            let [across, down, scale] = point;
            let z = clip_z;
            point = std::array::from_fn(|axis| point[axis] + inverse[axis][0]);
            clip_z += depth_plane[0];
            // `scale` is `1 / W`: a point behind the camera has a negative one.
            if !(scale > 0.0 && z.abs() <= 1.0) {
                continue;
            }
            let reciprocal = 1.0 / scale;
            let (u, v) = (across * reciprocal, down * reciprocal);
            if !(u >= 0.0 && u < width && v >= 0.0 && v < height) {
                continue;
            }
            let depth = ((z + 1.0) / 2.0) as f32;
            let at = row + (x - area.loc.x) as usize;
            if depth >= target.depth[at] {
                continue;
            }
            let mut colour = match (one_colour, paint) {
                (Some(colour), _) => colour,
                (None, Paint::Pixels(texels, _)) => {
                    let (a, b) = if swap {
                        (v as f32, u as f32)
                    } else {
                        (u as f32, v as f32)
                    };
                    let sample = texels.filtered(
                        texel_origin[0] + a * texel_scale[0],
                        texel_origin[1] + b * texel_scale[1],
                    );
                    if opacity < 255 { scaled(sample, opacity) } else { sample }
                }
                (None, Paint::Colour(_)) => continue,
            };
            if radius > 0.0 {
                let coverage = raster::point_coverage(
                    (u * factor) as f32 - shape[0],
                    (v * factor) as f32 - shape[1],
                    shape[2],
                    shape[3],
                    radius,
                );
                if coverage < 1.0 {
                    colour = scaled(colour, u32::from(raster::to_byte(coverage)));
                }
            }
            target.patch.over_bytes(at, colour);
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

    /// `Z / W` of the plane point under a pixel, as `[a, b, c]` with `Z / W = a * x + b * y + c` at the pixel point
    /// `(x, y)`. The homography's last row is the matrix's `W` row, so `W` row times the inverse is `(0, 0, 1)` and
    /// `Z / W` is the matrix's `Z` row times the inverse: affine on the output, as a GPU interpolates it. A point is in
    /// the clip volume (`-W <= Z <= W`, `W > 0`) when this is between -1 and 1 and the inverse's last row, `1 / W`, is
    /// positive.
    fn depth_plane(&self) -> [f64; 3] {
        let z = [self.matrix[2][0], self.matrix[2][1], self.matrix[2][3]];
        std::array::from_fn(|column| (0..3).map(|k| z[k] * self.inverse[k][column]).sum())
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
