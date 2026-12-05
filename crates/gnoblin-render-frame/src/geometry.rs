//! The one rule every renderer converts a frame's logical rectangles to pixels with, and the one rule it maps a layer
//! onto its texture with.

use smithay::utils::{Physical, Rectangle, Transform};

use gnoblin_types::{Rect, Scale};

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
}
