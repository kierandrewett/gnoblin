//! The picture of one output: the colour, with the image over it as the mode says, at the output's size in pixels. Pure, so every
//! mode is a unit test.

use image::imageops::{self, FilterType};
use image::{GenericImageView, Rgba};

use crate::config::{Mode, Rgb};

/// The longest side of a `buffer` picture the tree takes (`BUFFER_MAX_SIDE` of `gnoblin-core-abi`).
const MAX_SIDE: u32 = 8192;

/// The most bytes of a `buffer` picture the tree takes (`BUFFER_MAX_BYTES` of `gnoblin-core-abi`).
const MAX_BYTES: u64 = 32 * 1024 * 1024;

/// The size in pixels of the picture for an output of `width` x `height` logical pixels at `scale`: the output's own pixels,
/// shrunk evenly when they pass the tree's limits on a picture (the compositor stretches it over the output then).
pub(crate) fn pixel_size(width: f64, height: f64, scale: f64) -> (u32, u32) {
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let side = |logical: f64| (logical * scale).ceil().clamp(1.0, f64::from(u32::MAX));
    let (mut w, mut h) = (side(width), side(height));
    let over_bytes = (w * h * 4.0 / MAX_BYTES as f64).sqrt();
    let shrink = over_bytes
        .max(w / f64::from(MAX_SIDE))
        .max(h / f64::from(MAX_SIDE))
        .max(1.0);
    if shrink > 1.0 {
        w = (w / shrink).floor().max(1.0);
        h = (h / shrink).floor().max(1.0);
    }
    (w as u32, h as u32)
}

/// The premultiplied RGBA8 rows of a `width` x `height` picture: `colour`, with `image` (if any) over it as `mode` says. The
/// result is opaque.
pub(crate) fn compose<I: GenericImageView<Pixel = Rgba<u8>>>(
    image: Option<&I>,
    mode: Mode,
    colour: Rgb,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let mut rows = Vec::with_capacity(width as usize * height as usize * 4);
    for _ in 0..u64::from(width) * u64::from(height) {
        rows.extend_from_slice(&[colour[0], colour[1], colour[2], 255]);
    }
    let Some(image) = image.filter(|image| image.width() > 0 && image.height() > 0) else {
        return rows;
    };
    let (iw, ih) = (f64::from(image.width()), f64::from(image.height()));
    let (w, h) = (f64::from(width), f64::from(height));
    match mode {
        Mode::Fill => {
            let scale = (w / iw).max(h / ih);
            let (sw, sh) = (
                ((iw * scale).round() as u32).max(width),
                ((ih * scale).round() as u32).max(height),
            );
            let scaled = imageops::resize(image, sw, sh, FilterType::Triangle);
            blit(
                &mut rows,
                width,
                height,
                &scaled,
                -i64::from((sw - width) / 2),
                -i64::from((sh - height) / 2),
            );
        }
        Mode::Fit => {
            let scale = (w / iw).min(h / ih);
            let (sw, sh) = (
                ((iw * scale).round() as u32).clamp(1, width),
                ((ih * scale).round() as u32).clamp(1, height),
            );
            let scaled = imageops::resize(image, sw, sh, FilterType::Triangle);
            blit(
                &mut rows,
                width,
                height,
                &scaled,
                i64::from((width - sw) / 2),
                i64::from((height - sh) / 2),
            );
        }
        Mode::Centre => {
            let x = (i64::from(width) - i64::from(image.width())) / 2;
            let y = (i64::from(height) - i64::from(image.height())) / 2;
            blit(&mut rows, width, height, image, x, y);
        }
        Mode::Tile => {
            for y in (0..height).step_by(image.height() as usize) {
                for x in (0..width).step_by(image.width() as usize) {
                    blit(&mut rows, width, height, image, i64::from(x), i64::from(y));
                }
            }
        }
    }
    rows
}

/// Draws `image` over `rows` (a `width` x `height` opaque picture) with its top-left corner at `x`, `y`, which may be outside it:
/// what falls outside is cut off.
fn blit<I: GenericImageView<Pixel = Rgba<u8>>>(rows: &mut [u8], width: u32, height: u32, image: &I, x: i64, y: i64) {
    let (iw, ih) = (i64::from(image.width()), i64::from(image.height()));
    let (left, top) = (x.max(0), y.max(0));
    let (right, bottom) = ((x + iw).min(i64::from(width)), (y + ih).min(i64::from(height)));
    for row in top..bottom {
        for column in left..right {
            let source = image.get_pixel((column - x) as u32, (row - y) as u32).0;
            let at = ((row * i64::from(width) + column) * 4) as usize;
            let alpha = u32::from(source[3]);
            for channel in 0..3 {
                let over = u32::from(source[channel]) * alpha + u32::from(rows[at + channel]) * (255 - alpha);
                rows[at + channel] = ((over + 127) / 255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use image::{Rgba, RgbaImage};

    use super::*;

    const GREY: Rgb = [10, 20, 30];

    fn pixel(rows: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * width + x) * 4) as usize;
        [rows[at], rows[at + 1], rows[at + 2], rows[at + 3]]
    }

    /// A picture of `width` x `height` whose left half is red and right half blue.
    fn halves(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, _| {
            if x < width / 2 {
                Rgba([255, 0, 0, 255])
            } else {
                Rgba([0, 0, 255, 255])
            }
        })
    }

    #[test]
    fn no_image_is_the_colour_everywhere_and_opaque() {
        let rows = compose::<RgbaImage>(None, Mode::Fill, GREY, 4, 3);
        assert_eq!(rows.len(), 4 * 3 * 4);
        assert!(rows.chunks(4).all(|pixel| pixel == [10, 20, 30, 255]));
    }

    #[test]
    fn fill_covers_the_output_and_cuts_off_what_does_not_fit() {
        // A 2:1 picture on a square output: scaled to the height, its middle shows, red on the left and blue on the right.
        let rows = compose(Some(&halves(20, 10)), Mode::Fill, GREY, 10, 10);
        assert_eq!(pixel(&rows, 10, 0, 5), [255, 0, 0, 255]);
        assert_eq!(pixel(&rows, 10, 9, 5), [0, 0, 255, 255]);
        assert!(
            rows.chunks(4).all(|pixel| pixel != [10, 20, 30, 255]),
            "no colour shows"
        );
    }

    #[test]
    fn fit_shows_the_whole_picture_with_the_colour_round_it() {
        let rows = compose(Some(&halves(20, 10)), Mode::Fit, GREY, 10, 10);
        assert_eq!(
            pixel(&rows, 10, 5, 0),
            [10, 20, 30, 255],
            "above the picture: the colour"
        );
        assert_eq!(pixel(&rows, 10, 0, 5), [255, 0, 0, 255]);
        assert_eq!(pixel(&rows, 10, 9, 5), [0, 0, 255, 255]);
        assert_eq!(
            pixel(&rows, 10, 5, 9),
            [10, 20, 30, 255],
            "below the picture: the colour"
        );
    }

    #[test]
    fn centre_keeps_the_size_and_cuts_off_a_larger_picture() {
        let small = RgbaImage::from_pixel(2, 2, Rgba([0, 255, 0, 255]));
        let rows = compose(Some(&small), Mode::Centre, GREY, 6, 6);
        assert_eq!(pixel(&rows, 6, 2, 2), [0, 255, 0, 255]);
        assert_eq!(pixel(&rows, 6, 3, 3), [0, 255, 0, 255]);
        assert_eq!(pixel(&rows, 6, 1, 1), [10, 20, 30, 255]);
        assert_eq!(pixel(&rows, 6, 4, 4), [10, 20, 30, 255]);
        let rows = compose(Some(&halves(8, 2)), Mode::Centre, GREY, 4, 2);
        assert_eq!(pixel(&rows, 4, 1, 0), [255, 0, 0, 255]);
        assert_eq!(pixel(&rows, 4, 2, 0), [0, 0, 255, 255]);
    }

    #[test]
    fn tile_repeats_from_the_top_left() {
        let rows = compose(Some(&halves(2, 1)), Mode::Tile, GREY, 5, 2);
        for y in 0..2 {
            assert_eq!(pixel(&rows, 5, 0, y), [255, 0, 0, 255]);
            assert_eq!(pixel(&rows, 5, 1, y), [0, 0, 255, 255]);
            assert_eq!(pixel(&rows, 5, 2, y), [255, 0, 0, 255]);
            assert_eq!(pixel(&rows, 5, 4, y), [255, 0, 0, 255]);
        }
    }

    #[test]
    fn a_translucent_picture_is_mixed_with_the_colour() {
        let half = RgbaImage::from_pixel(1, 1, Rgba([255, 255, 255, 128]));
        let rows = compose(Some(&half), Mode::Centre, [0, 0, 0], 1, 1);
        assert_eq!(pixel(&rows, 1, 0, 0), [128, 128, 128, 255]);
    }

    #[test]
    fn the_pixel_size_is_the_outputs_and_stays_inside_the_trees_limits() {
        assert_eq!(pixel_size(1280.0, 800.0, 1.5), (1920, 1200));
        assert_eq!(pixel_size(1920.0, 1080.0, 2.0), (3840, 2160));
        let (w, h) = pixel_size(2560.0, 1440.0, 2.0);
        assert!(u64::from(w) * u64::from(h) * 4 <= MAX_BYTES, "{w}x{h}");
        assert!(w > 3800 && h > 2100, "shrunk evenly and no more than needed: {w}x{h}");
        let (w, h) = pixel_size(20000.0, 100.0, 1.0);
        assert!(w <= MAX_SIDE && h >= 1, "{w}x{h}");
        assert_eq!(pixel_size(100.0, 50.0, f64::NAN), (100, 50));
    }
}
