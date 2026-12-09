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

/// Where a point of a surface is stored in its buffer under `wl_surface.set_buffer_transform(transform)`.
///
/// This is the protocol's definition: the client has already applied `transform` to the surface's content to make the
/// buffer (`wl_output.transform`: a turn is counter-clockwise, and a flipped value flips about the vertical axis
/// before it turns), and the compositor applies the inverse when it uses the buffer. `surface` is the surface's size
/// and the answer is in the buffer, whose axes are exchanged under a quarter turn. Weston's
/// `weston_matrix_init_transform`, Mutter's `mtk_monitor_transform_transform_point` and the texture matrix of
/// Smithay's GLES renderer (`build_texture_mat`) each compute exactly this; a test holds the table to Weston's and
/// Mutter's formulas and `smithay_transform_tests` in `gnoblin-render-gles` holds it to Smithay's drawn pixels.
///
/// Smithay's geometry helpers turn the other way under a quarter turn (`Point::to_buffer` is
/// `Transform::transform_point_in`, which takes a surface point under `_90` to `(h - y, x)`, and `to_logical` uses its
/// inverse), so a buffer transform is never converted with them here.
#[must_use]
pub fn surface_to_buffer(transform: Transform, point: [f64; 2], surface: [f64; 2]) -> [f64; 2] {
    let [x, y] = point;
    let [width, height] = surface;
    match transform {
        Transform::Normal => [x, y],
        Transform::_90 => [y, width - x],
        Transform::_180 => [width - x, height - y],
        Transform::_270 => [height - y, x],
        Transform::Flipped => [width - x, y],
        Transform::Flipped90 => [y, x],
        Transform::Flipped180 => [x, height - y],
        Transform::Flipped270 => [height - y, width - x],
    }
}

/// The rectangle of the buffer that holds `rect`, a rectangle of a surface of size `surface`, under
/// `wl_surface.set_buffer_transform(transform)` ([`surface_to_buffer`] of its corners). A `wp_viewport` source
/// rectangle is stated on the surface after the buffer transform, and this is the part of the buffer it crops.
/// `[x, y, width, height]` in and out.
#[must_use]
pub fn surface_rect_in_buffer(transform: Transform, rect: [f64; 4], surface: [f64; 2]) -> [f64; 4] {
    let [x, y, width, height] = rect;
    let [ax, ay] = surface_to_buffer(transform, [x, y], surface);
    let [bx, by] = surface_to_buffer(transform, [x + width, y + height], surface);
    [ax.min(bx), ay.min(by), (ax - bx).abs(), (ay - by).abs()]
}

/// Whether `transform` turns a quarter, so a buffer's width is its surface's height.
#[must_use]
pub const fn quarter_turn(transform: Transform) -> bool {
    matches!(
        transform,
        Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270
    )
}

/// The rectangle of a surface of size `surface` whose pixels a buffer `rect` holds under
/// `wl_surface.set_buffer_transform(transform)`: the inverse of [`surface_rect_in_buffer`], for a client's damage, which it
/// states in its buffer. `[x, y, width, height]` in and out.
#[must_use]
pub fn buffer_rect_in_surface(transform: Transform, rect: [f64; 4], surface: [f64; 2]) -> [f64; 4] {
    let buffer = if quarter_turn(transform) {
        [surface[1], surface[0]]
    } else {
        surface
    };
    surface_rect_in_buffer(undoing(transform), rect, buffer)
}

/// The transform that undoes `transform`: a quarter turn the other way, and every other transform itself (a half turn
/// and the four reflections are their own inverses under [`surface_to_buffer`]). Smithay's `Transform::invert`
/// exchanges `Flipped90` and `Flipped270`, which is not this.
const fn undoing(transform: Transform) -> Transform {
    match transform {
        Transform::_90 => Transform::_270,
        Transform::_270 => Transform::_90,
        other => other,
    }
}

/// The `wl_surface.set_buffer_transform` that has a compositor show a frame composed upright the way a panel turned by
/// `orientation` shows it: the buffer is the frame and the surface the panel, so a point of the surface is stored at
/// [`panel_to_frame`] of it. The nested backend attaches its frame with it, and the scan-out pass samples with the
/// same transform ([`TextureMap::scanout`]).
#[must_use]
pub const fn frame_buffer_transform(orientation: Orientation) -> Transform {
    undoing(output_transform(orientation))
}

/// Where a point of a turned output's panel shows in the frame the output composes upright.
///
/// The panel holds the frame as a client's buffer with the output's `wl_output.transform` holds its surface (a client
/// that draws for that output needs no conversion), so a frame point is stored on the panel at
/// [`surface_to_buffer`] of it, and this is the inverse: [`surface_to_buffer`] with [`frame_buffer_transform`]. `point`
/// is a fraction of the panel (0 to 1 across the mode, as a touchscreen or a tablet mapped to the output reports it)
/// and the answer is the same fraction of the composed frame.
#[must_use]
pub fn panel_to_frame(orientation: Orientation, point: [f64; 2]) -> [f64; 2] {
    surface_to_buffer(frame_buffer_transform(orientation), point, [1.0, 1.0])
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
    /// flipped for a buffer stored bottom row first). `transform` is the buffer's `wl_surface.set_buffer_transform`:
    /// the quad is the surface, and a point of it samples [`surface_to_buffer`] of it, so the quad shows the buffer
    /// turned back. The software renderer draws the same transform through Pixman, and the `transform` golden holds
    /// the three renderers to one picture.
    #[must_use]
    pub fn oriented(crop: [f32; 4], transform: Transform) -> Self {
        // For each transform: whether the quad's axes are exchanged, then whether the crop is read backwards along its
        // own x and y: [`surface_to_buffer`] on the unit square.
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
        Self::oriented(frame, frame_buffer_transform(orientation))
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
    use smithay::utils::{Logical, Point, Size};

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

    /// Weston's `weston_matrix_init_transform` (libweston, `shared/matrix.c`), step for step: a flipped value scales x
    /// by -1 and moves it back by the width, then the turn is `weston_matrix_rotate_xy(cos, sin)` and a translation.
    /// Mutter's `mtk_monitor_transform_transform_point` lists the same table as [`surface_to_buffer`] case by case.
    fn weston(transform: Transform, point: [f64; 2], surface: [f64; 2]) -> [f64; 2] {
        let [mut x, y] = point;
        let [width, height] = surface;
        if transform.flipped() {
            x = width - x;
        }
        let rotate = |cos: f64, sin: f64, (dx, dy): (f64, f64)| [cos * x - sin * y + dx, sin * x + cos * y + dy];
        match transform {
            Transform::Normal | Transform::Flipped => [x, y],
            Transform::_90 | Transform::Flipped90 => rotate(0.0, -1.0, (0.0, width)),
            Transform::_180 | Transform::Flipped180 => rotate(-1.0, 0.0, (width, height)),
            Transform::_270 | Transform::Flipped270 => rotate(0.0, 1.0, (height, 0.0)),
        }
    }

    #[test]
    fn a_surface_point_is_stored_where_weston_stores_it() {
        let surface = [6.0, 4.0];
        for transform in TRANSFORMS {
            for point in [[0.0, 0.0], [6.0, 0.0], [0.0, 4.0], [6.0, 4.0], [1.5, 2.5]] {
                assert_eq!(
                    surface_to_buffer(transform, point, surface),
                    weston(transform, point, surface),
                    "{transform:?} at {point:?}"
                );
            }
        }
        // wl_output 90 is a quarter turn counter-clockwise: the surface's top-right corner is the buffer's top-left,
        // and its top-left the buffer's bottom-left (the buffer is 4 wide and 6 tall).
        assert_eq!(surface_to_buffer(Transform::_90, [6.0, 0.0], surface), [0.0, 0.0]);
        assert_eq!(surface_to_buffer(Transform::_90, [0.0, 0.0], surface), [0.0, 6.0]);
    }

    #[test]
    fn smithays_point_helper_turns_a_quarter_turn_the_other_way() {
        // Why `surface_to_buffer` exists: `Point::to_buffer` (`transform_point_in`) stores the surface's top-left
        // under `_90` at the buffer's top-right, where Weston, Mutter and Smithay's own GLES renderer read the
        // surface's bottom-left.
        let area = Size::<f64, Logical>::from((6.0, 4.0));
        let helper = Transform::_90.transform_point_in(Point::<f64, Logical>::from((0.0, 0.0)), &area);
        assert_eq!([helper.x, helper.y], [4.0, 0.0]);
        assert_ne!(
            [helper.x, helper.y],
            surface_to_buffer(Transform::_90, [0.0, 0.0], [6.0, 4.0])
        );
    }

    #[test]
    fn each_point_of_the_quad_samples_where_the_protocol_stores_it() {
        for transform in TRANSFORMS {
            let map = TextureMap::oriented([0.0, 0.0, 1.0, 1.0], transform);
            for point in [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0], [0.25, 0.5]] {
                let [u, v] = surface_to_buffer(transform, point, [1.0, 1.0]);
                assert_eq!(
                    map.sample([point[0] as f32, point[1] as f32]),
                    [u as f32, v as f32],
                    "{transform:?}: the surface's {point:?}"
                );
            }
        }
    }

    #[test]
    fn a_viewport_crop_is_the_buffer_rectangle_that_holds_it() {
        // A 40x80 surface from an 80x40 buffer under `_90`: the surface's bottom-left 20x40 is the buffer's
        // bottom-right 40x20 (Smithay's `Rectangle::to_buffer` would name the top-left).
        assert_eq!(
            surface_rect_in_buffer(Transform::_90, [0.0, 40.0, 20.0, 40.0], [40.0, 80.0]),
            [40.0, 20.0, 40.0, 20.0]
        );
        for transform in TRANSFORMS {
            let rect = [1.0, 0.5, 2.0, 3.0];
            let [x, y, width, height] = surface_rect_in_buffer(transform, rect, [6.0, 4.0]);
            // Every corner of the crop is stored at a corner of the answer.
            for corner in [[1.0, 0.5], [3.0, 0.5], [1.0, 3.5], [3.0, 3.5]] {
                let [bx, by] = surface_to_buffer(transform, corner, [6.0, 4.0]);
                assert!(
                    (bx == x || bx == x + width) && (by == y || by == y + height),
                    "{transform:?}: {corner:?} at ({bx}, {by}) in {x} {y} {width} {height}"
                );
            }
        }
    }

    #[test]
    fn a_buffer_rectangle_is_shown_where_the_surface_rectangle_it_holds_lies() {
        for transform in TRANSFORMS {
            let rect = [1.0, 0.5, 2.0, 3.0];
            let stored = surface_rect_in_buffer(transform, rect, [6.0, 4.0]);
            assert_eq!(
                buffer_rect_in_surface(transform, stored, [6.0, 4.0]),
                rect,
                "{transform:?}"
            );
        }
    }

    #[test]
    fn a_nested_frame_attached_with_its_transform_shows_as_the_panel_does() {
        // The nested backend's buffer is the frame and the parent's surface is the panel: each panel point must be
        // stored at the frame point the panel shows there, and a frame point must be stored on the panel where a
        // client's buffer for that output would store it.
        for orientation in Orientation::ALL {
            for panel in [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [0.25, 0.5]] {
                assert_eq!(
                    surface_to_buffer(frame_buffer_transform(orientation), panel, [1.0, 1.0]),
                    panel_to_frame(orientation, panel),
                    "{orientation}"
                );
                let frame = panel_to_frame(orientation, panel);
                assert_eq!(
                    surface_to_buffer(output_transform(orientation), frame, [1.0, 1.0]),
                    panel,
                    "{orientation}: the frame's {frame:?}"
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
