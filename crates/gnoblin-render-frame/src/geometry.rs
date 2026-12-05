//! The one rule every renderer converts a frame's logical rectangles to pixels with, and the one rule it maps a layer
//! onto its texture with.

use smithay::utils::{Physical, Rectangle, Transform};

use gnoblin_types::{Orientation, Rect, Scale, Size};

/// The Smithay transform of an output turned by `orientation`: the `wl_output` transform, whose values are listed in
/// the order of [`Orientation::ALL`].
#[must_use]
pub const fn output_transform(orientation: Orientation) -> Transform {
    match orientation {
        Orientation::Normal => Transform::Normal,
        Orientation::Rotate90 => Transform::_90,
        Orientation::Rotate180 => Transform::_180,
        Orientation::Rotate270 => Transform::_270,
        Orientation::Flipped => Transform::Flipped,
        Orientation::Flipped90 => Transform::Flipped90,
        Orientation::Flipped180 => Transform::Flipped180,
        Orientation::Flipped270 => Transform::Flipped270,
    }
}

/// The transform that undoes `transform` under `Transform::transform_point_in`: a quarter turn the other way, and every
/// other transform itself (a half turn and the four reflections are their own inverses). Smithay's
/// `Transform::invert` does not give this for `Flipped90` and `Flipped270`.
const fn undoing(transform: Transform) -> Transform {
    match transform {
        Transform::_90 => Transform::_270,
        Transform::_270 => Transform::_90,
        other => other,
    }
}

/// Where a point of a turned output's panel shows in the frame the output composes upright.
///
/// The panel holds the frame as a buffer with the output's transform holds its surface (`wl_output.transform`: a
/// client that draws its buffer with that transform needs no conversion), so this is Smithay's
/// `Transform::transform_point_in`. `point` is a fraction of the panel (0 to 1 across the mode, as a touchscreen or a
/// tablet mapped to the output reports it) and the answer is the same fraction of the composed frame.
#[must_use]
pub fn panel_to_frame(orientation: Orientation, point: [f64; 2]) -> [f64; 2] {
    let area = smithay::utils::Size::<f64, smithay::utils::Buffer>::from((1.0, 1.0));
    let shown = output_transform(orientation).transform_point_in(
        smithay::utils::Point::<f64, smithay::utils::Buffer>::from((point[0], point[1])),
        &area,
    );
    [shown.x, shown.y]
}

/// The pixels of a turned output's panel that show `rect`, a rectangle of the frame composed upright at `frame`
/// pixels: the inverse of [`panel_to_frame`], for damage. The panel is `frame` with its axes exchanged under a quarter
/// turn.
#[must_use]
pub fn frame_rect_on_panel(orientation: Orientation, rect: Rect, frame: Size) -> Rect {
    if orientation == Orientation::Normal {
        return rect;
    }
    let area = smithay::utils::Size::<i32, Physical>::from((
        i32::try_from(frame.width).unwrap_or(i32::MAX),
        i32::try_from(frame.height).unwrap_or(i32::MAX),
    ));
    let width = i32::try_from(rect.width).unwrap_or(i32::MAX);
    let height = i32::try_from(rect.height).unwrap_or(i32::MAX);
    // `transform_rect_in` with Smithay's own `invert` lands on the panel pixels that show the rectangle; the test holds
    // it pixel by pixel against `panel_to_frame` for all eight transforms.
    let turned = output_transform(orientation).invert().transform_rect_in(
        Rectangle::<i32, Physical>::new((rect.x, rect.y).into(), (width, height).into()),
        &area,
    );
    Rect::new(
        turned.loc.x,
        turned.loc.y,
        turned.size.w.unsigned_abs(),
        turned.size.h.unsigned_abs(),
    )
}

/// How a layer's quad maps onto its texture: a point `local` of the quad (0 to 1 from its top-left corner) samples
/// `src.xy + (swap ? local.yx : local) * src.zw`, which is `gnoblin_uv` in the shared preamble.
///
/// The scale is negative along an axis the texture is read backwards on (a flipped or rotated buffer, a target whose
/// rows start at the bottom), with the origin moved to that axis's far edge. `swap` exchanges the quad's axes before the
/// mapping, which is what a quarter turn is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextureMap {
    /// Origin x, origin y, scale x, scale y, in texture coordinates.
    pub src: [f32; 4],
    /// Whether the quad's x runs along the texture's y and the other way round.
    pub swap: bool,
}

impl TextureMap {
    /// The whole texture, upright.
    pub const WHOLE: Self = Self::upright([0.0, 0.0, 1.0, 1.0]);

    /// `src` read as it is stored, without a quarter turn.
    #[must_use]
    pub const fn upright(src: [f32; 4]) -> Self {
        Self { src, swap: false }
    }

    /// The mapping of a crop drawn under a buffer's `wl_surface.set_buffer_transform`.
    ///
    /// `crop` maps the quad onto the crop as the buffer stores it (origin and scale in texture coordinates, already
    /// flipped for a buffer stored bottom row first). `transform` is how the surface's content was turned to make the
    /// buffer, with Smithay's meaning (`Transform::transform_point_in` takes a point of the buffer to the surface), so
    /// the quad shows the buffer turned back. The software renderer draws the same transform through Pixman, and the
    /// `transform` golden holds the three renderers to one picture.
    #[must_use]
    pub fn oriented(crop: [f32; 4], transform: Transform) -> Self {
        // For each transform: whether the quad's axes are exchanged, then whether the crop is read backwards along its
        // own x and y. `Transform::matrix` and the translation Smithay's GLES renderer adds to it give the same table.
        let (swap, backwards_x, backwards_y) = match transform {
            Transform::Normal => (false, false, false),
            Transform::_90 => (true, false, true),
            Transform::_180 => (false, true, true),
            Transform::_270 => (true, true, false),
            Transform::Flipped => (false, true, false),
            Transform::Flipped90 => (true, false, false),
            Transform::Flipped180 => (false, false, true),
            Transform::Flipped270 => (true, true, true),
        };
        let [mut u, mut v, mut width, mut height] = crop;
        if backwards_x {
            u += width;
            width = -width;
        }
        if backwards_y {
            v += height;
            height = -height;
        }
        Self {
            src: [u, v, width, height],
            swap,
        }
    }

    /// The mapping a turned output's scan-out pass reads its composed frame with: the quad is the panel's buffer and
    /// the texture the frame composed upright, so a point of the panel samples [`panel_to_frame`] of it. That is the
    /// buffer-transform mapping of the inverse turn. `frame` is the frame's own mapping (the whole texture, or the
    /// whole texture read bottom row first).
    #[must_use]
    pub fn scanout(frame: [f32; 4], orientation: Orientation) -> Self {
        Self::oriented(frame, undoing(output_transform(orientation)))
    }

    /// The texture coordinate `local` samples, as the preamble computes it.
    #[must_use]
    pub fn sample(&self, local: [f32; 2]) -> [f32; 2] {
        let [x, y] = if self.swap { [local[1], local[0]] } else { local };
        [self.src[0] + x * self.src[2], self.src[1] + y * self.src[3]]
    }
}

impl From<[f32; 4]> for TextureMap {
    fn from(src: [f32; 4]) -> Self {
        Self::upright(src)
    }
}

/// A logical rectangle in physical pixels.
///
/// Both edges are converted and rounded rather than the origin and the extent, so
/// two rectangles that share an edge still share it after scaling: rounding the
/// extent on its own would leave a one-pixel gap that nothing ever repaints. Every
/// renderer uses it, so a frame's damage lands on the same pixels whichever one is
/// installed.
pub fn physical_rect(rect: Rect, scale: Scale) -> Rectangle<i32, Physical> {
    if scale.is_identity() {
        return Rectangle::new((rect.x, rect.y).into(), (rect.width as i32, rect.height as i32).into());
    }
    let ratio = scale.as_f64();
    let left = (f64::from(rect.x) * ratio).round() as i32;
    let top = (f64::from(rect.y) * ratio).round() as i32;
    let right = (rect.right() as f64 * ratio).round() as i32;
    let bottom = (rect.bottom() as f64 * ratio).round() as i32;
    Rectangle::new(
        (left, top).into(),
        ((right - left).max(0), (bottom - top).max(0)).into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::utils::{Buffer, Point, Size};

    const TRANSFORMS: [Transform; 8] = [
        Transform::Normal,
        Transform::_90,
        Transform::_180,
        Transform::_270,
        Transform::Flipped,
        Transform::Flipped90,
        Transform::Flipped180,
        Transform::Flipped270,
    ];

    #[test]
    fn each_corner_of_the_buffer_shows_where_smithay_puts_it() {
        // `transform_point_in` takes a corner of the (unit) buffer to the corner of the surface it shows at; the quad's
        // corner there must sample that buffer corner.
        let area = Size::<f64, Buffer>::from((1.0, 1.0));
        for transform in TRANSFORMS {
            let map = TextureMap::oriented([0.0, 0.0, 1.0, 1.0], transform);
            for (x, y) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
                let shown = transform.transform_point_in(Point::<f64, Buffer>::from((x, y)), &area);
                assert_eq!(
                    map.sample([shown.x as f32, shown.y as f32]),
                    [x as f32, y as f32],
                    "{transform:?}: the buffer's corner ({x}, {y}) shows at ({}, {})",
                    shown.x,
                    shown.y
                );
            }
        }
    }

    #[test]
    fn a_crop_is_kept_under_a_turn_and_an_upright_map_is_the_plain_one() {
        let crop = [0.25, 0.5, 0.5, 0.25];
        assert_eq!(TextureMap::oriented(crop, Transform::Normal), TextureMap::upright(crop));
        let turned = TextureMap::oriented(crop, Transform::_90);
        assert!(turned.swap);
        assert_eq!(
            turned.sample([0.0, 0.0]),
            [0.25, 0.75],
            "the top-left shows the crop's bottom-left"
        );
        assert_eq!(
            turned.sample([1.0, 1.0]),
            [0.75, 0.5],
            "and the bottom-right its top-right"
        );
    }

    #[test]
    fn the_output_transform_is_the_wl_output_value_of_the_orientation() {
        for (index, orientation) in Orientation::ALL.into_iter().enumerate() {
            assert_eq!(
                output_transform(orientation),
                TRANSFORMS[index],
                "{orientation} is wl_output transform {index}"
            );
        }
    }

    #[test]
    fn a_quarter_turn_shows_the_frames_top_right_at_the_panels_top_left() {
        // wl_output 90 turns the content a quarter counter-clockwise onto the panel: the frame is composed upright and
        // the panel holds it as a buffer with transform 90 holds its surface, so the panel's top-left pixel shows the
        // frame's top-right and the panel's top-right the frame's bottom-right.
        assert_eq!(panel_to_frame(Orientation::Rotate90, [0.0, 0.0]), [1.0, 0.0]);
        assert_eq!(panel_to_frame(Orientation::Rotate90, [1.0, 0.0]), [1.0, 1.0]);
        assert_eq!(panel_to_frame(Orientation::Normal, [0.25, 0.75]), [0.25, 0.75]);
        assert_eq!(panel_to_frame(Orientation::Flipped, [0.25, 0.75]), [0.75, 0.75]);
    }

    #[test]
    fn the_scanout_pass_samples_the_frame_point_each_panel_point_shows() {
        for orientation in Orientation::ALL {
            let map = TextureMap::scanout([0.0, 0.0, 1.0, 1.0], orientation);
            for (x, y) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0), (0.25, 0.5)] {
                let [fx, fy] = panel_to_frame(orientation, [x, y]);
                assert_eq!(
                    map.sample([x as f32, y as f32]),
                    [fx as f32, fy as f32],
                    "{orientation}: the panel's ({x}, {y})"
                );
            }
        }
    }

    #[test]
    fn a_frame_rectangle_lands_on_the_panel_pixels_that_show_it() {
        // A 6x4 frame on a turned panel; each pixel of a rectangle of the frame must be shown by a panel pixel inside
        // the turned rectangle, and the turned rectangle must hold no more pixels than the frame's.
        let frame = gnoblin_types::Size::new(6, 4);
        let rect = Rect::new(1, 0, 3, 2);
        for orientation in Orientation::ALL {
            let panel = if orientation.swaps_axes() {
                gnoblin_types::Size::new(frame.height, frame.width)
            } else {
                frame
            };
            let on_panel = frame_rect_on_panel(orientation, rect, frame);
            assert_eq!(
                u64::from(on_panel.width) * u64::from(on_panel.height),
                u64::from(rect.width) * u64::from(rect.height),
                "{orientation}: {on_panel:?}"
            );
            for py in on_panel.y..on_panel.y + on_panel.height as i32 {
                for px in on_panel.x..on_panel.x + on_panel.width as i32 {
                    // The centre of the panel pixel, as a fraction, shows the centre of one frame pixel.
                    let centre = [
                        (f64::from(px) + 0.5) / f64::from(panel.width),
                        (f64::from(py) + 0.5) / f64::from(panel.height),
                    ];
                    let [fx, fy] = panel_to_frame(orientation, centre);
                    let (fx, fy) = (
                        (fx * f64::from(frame.width)).floor() as i64,
                        (fy * f64::from(frame.height)).floor() as i64,
                    );
                    assert!(
                        (i64::from(rect.x)..rect.right()).contains(&fx)
                            && (i64::from(rect.y)..rect.bottom()).contains(&fy),
                        "{orientation}: panel ({px}, {py}) shows frame ({fx}, {fy}), outside {rect:?}"
                    );
                }
            }
        }
    }
}
