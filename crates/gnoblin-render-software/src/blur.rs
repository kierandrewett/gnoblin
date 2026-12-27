//! A filter's blur, on the CPU.
//!
//! The blur is the program every blur in Gnoblin draws (`gnoblin_blur`), run over a filter's picture as its content. The GPU
//! renderers run its WGSL; this is the same arithmetic written out, pass for pass: each halving of the picture is the
//! program's 13-tap tent, each sweep its folded 15-tap Gaussian along one axis, and the resolve reads the reduced picture back
//! through a cubic B-spline. A tap that reads between texels is a linear blend with its fraction kept to 1/256, as a GPU keeps
//! it, the edge is clamped as the shader's `CLAMP_TO_EDGE` sampler does, and every pass stores its picture in eight bits, as the
//! GPU's targets do, so the result matches the GPU's to the rounding of that store.
//!
//! The passes are told apart by their source: the program is `gnoblin_blur`'s own, so each pass is one of its three kinds, and
//! a pass of any other kind is not drawn.
//! Nothing is graded here: the composition grades the picture as a whole, and a filter's blur has no tint or grain.

use gnoblin_blur::{REDUCE, SWEEP};
use gnoblin_render::{PassInput, Program};

use crate::log;
use crate::raster::Patch;

/// The three kinds of pass the blur program is made of.
enum Kind {
    Reduce,
    Sweep,
    /// The write at full resolution; `reduced` when it reads a picture smaller than the output.
    Resolve {
        reduced: bool,
    },
}

impl Kind {
    /// The kind of the pass whose source is `source`, or `None` for a source that is not the blur program's.
    fn of(source: &str) -> Option<Self> {
        if source == REDUCE {
            Some(Self::Reduce)
        } else if source == SWEEP {
            Some(Self::Sweep)
        } else if source.starts_with("const REDUCTION: f32 = ") {
            Some(Self::Resolve {
                reduced: !source.starts_with("const REDUCTION: f32 = 1.0;"),
            })
        } else {
            None
        }
    }
}

/// A picture of four float channels, premultiplied, in the range of a byte.
struct Picture {
    width: usize,
    height: usize,
    /// The pixels row by row: red, green, blue and alpha of each.
    pixels: Vec<[f32; 4]>,
}

impl Picture {
    fn of(patch: &Patch) -> Self {
        Self {
            width: patch.rect.size.w.max(0) as usize,
            height: patch.rect.size.h.max(0) as usize,
            pixels: patch
                .bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|pixel| pixel.map(f32::from))
                .collect(),
        }
    }

    fn empty(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![[0.0; 4]; width * height],
        }
    }

    /// The pixels of row `y`.
    fn row(&self, y: usize) -> &[[f32; 4]] {
        &self.pixels[y * self.width..(y + 1) * self.width]
    }

    fn row_mut(&mut self, y: usize) -> &mut [[f32; 4]] {
        &mut self.pixels[y * self.width..(y + 1) * self.width]
    }

    /// The texel at (`x`, `y`), the edge clamped.
    fn texel(&self, x: i64, y: i64) -> [f32; 4] {
        let x = x.clamp(0, self.width as i64 - 1) as usize;
        let y = y.clamp(0, self.height as i64 - 1) as usize;
        self.pixels[y * self.width + x]
    }

    /// Stores every value as the GPU's eight-bit target would.
    fn store(&mut self) {
        for value in self.pixels.iter_mut().flatten() {
            *value = (*value + 0.5).floor().clamp(0.0, 255.0);
        }
    }
}

/// Blurs a filter's picture of premultiplied pixels with `program` (`gnoblin_render_frame::effect::filter_program`), whose
/// first pass reads the picture, on an output of `factor` physical pixels to a logical one. The picture is made with a margin of
/// the program's `pad` around what it paints, so its clamped edge is transparent.
pub(crate) fn blur_picture(picture: &mut Patch, program: &Program, factor: f32) {
    let content = Picture::of(picture);
    if content.width == 0 || content.height == 0 {
        return;
    }
    let (width, height) = (content.width, content.height);
    let mut pictures: Vec<Picture> = Vec::with_capacity(program.passes().len());
    for pass in program.passes() {
        let first = match pass.first() {
            PassInput::Pass(earlier) => match pictures.get(usize::from(earlier)) {
                Some(earlier) => earlier,
                None => return,
            },
            _ => &content,
        };
        let divisor = pass.downscale().max(1) as usize;
        let size = (width.div_ceil(divisor).max(1), height.div_ceil(divisor).max(1));
        let mut made = match Kind::of(pass.source()) {
            Some(Kind::Reduce) => reduce(first, size),
            Some(Kind::Sweep) if (first.width, first.height) != size => {
                log::warn!(
                    area = "render",
                    "a sweep of a filter's blur reads a picture of another size than it draws; the layer is drawn unblurred"
                );
                return;
            }
            Some(Kind::Sweep) => sweep(first, size, pass.params(), factor, (width, height)),
            Some(Kind::Resolve { reduced }) => resolve(first, size, reduced),
            None => {
                log::warn!(
                    area = "render",
                    "a pass of a filter's blur is none of the blur program's three kinds; the layer is drawn unblurred"
                );
                return;
            }
        };
        made.store();
        pictures.push(made);
    }
    if let Some(last) = pictures.last() {
        for (byte, value) in picture.bytes.iter_mut().zip(last.pixels.iter().flatten()) {
            *byte = *value as u8;
        }
    }
}

/// The offsets, in texels of the picture being reduced, of the five rows and columns the 13 taps of a halving lie on.
const REDUCE_OFFSETS: [f32; 5] = [-2.0, -1.0, 0.0, 1.0, 2.0];

/// The 13 taps of a halving, in the order `REDUCE` adds them: the column and the row of [`REDUCE_OFFSETS`], and the weight.
const REDUCE_TAPS: [(usize, usize, f32); 13] = [
    (2, 2, 0.125),
    (0, 0, 0.031_25),
    (4, 0, 0.031_25),
    (0, 4, 0.031_25),
    (4, 4, 0.031_25),
    (2, 0, 0.062_5),
    (0, 2, 0.062_5),
    (4, 2, 0.062_5),
    (2, 4, 0.062_5),
    (1, 1, 0.125),
    (3, 1, 0.125),
    (1, 3, 0.125),
    (3, 3, 0.125),
];

/// A linear read along one axis, as a GPU's sampler makes it: the texel before the point, the texel after it (the edge clamped),
/// and how far from the first to the second the point is, kept to 1/256.
#[derive(Clone, Copy)]
struct Read {
    near: usize,
    far: usize,
    fraction: f32,
}

/// The five reads a halving makes along one axis from each of `count` positions of the reduced picture, whose centres lie
/// `scale` texels apart on a picture of `length` texels. The reads of a position are the same for every pixel in its column
/// (or row), so they are worked out once for the whole picture.
fn reduce_reads(count: usize, scale: f32, length: usize) -> Vec<[Read; 5]> {
    let last = length as i64 - 1;
    (0..count)
        .map(|position| {
            let centre = (position as f32 + 0.5) * scale - 0.5;
            REDUCE_OFFSETS.map(|offset| {
                let at = centre + offset;
                let left = at.floor();
                let fraction = ((at - left) * 256.0).round() / 256.0;
                let left = left as i64;
                Read {
                    near: left.clamp(0, last) as usize,
                    far: (left + 1).clamp(0, last) as usize,
                    fraction,
                }
            })
        })
        .collect()
}

/// One halving: each pixel is 13 linear reads of `first` weighted as a tent, at whole texel offsets from the point of `first`
/// its centre lies over, which `REDUCE` in `gnoblin_blur` spells out.
fn reduce(first: &Picture, size: (usize, usize)) -> Picture {
    let mut out = Picture::empty(size.0, size.1);
    let scale = (first.width as f32 / size.0 as f32, first.height as f32 / size.1 as f32);
    let columns = reduce_reads(size.0, scale.0, first.width);
    let rows = reduce_reads(size.1, scale.1, first.height);
    for (y, row_reads) in rows.iter().enumerate() {
        // The pairs of rows the five vertical offsets read between, with the blend of each.
        let lines = row_reads.map(|read| (first.row(read.near), first.row(read.far), read.fraction));
        for (pixel, column_reads) in out.row_mut(y).iter_mut().zip(&columns) {
            let mut total = [0.0_f32; 4];
            for (column, row, weight) in REDUCE_TAPS {
                let (upper_row, lower_row, vertical) = lines[row];
                let read = column_reads[column];
                let (a, b) = (upper_row[read.near], upper_row[read.far]);
                let (c, d) = (lower_row[read.near], lower_row[read.far]);
                for channel in 0..4 {
                    let upper = a[channel] + (b[channel] - a[channel]) * read.fraction;
                    let lower = c[channel] + (d[channel] - c[channel]) * read.fraction;
                    total[channel] += (upper + (lower - upper) * vertical) * weight;
                }
            }
            *pixel = total;
        }
    }
    out
}

/// A sweep's tap: the whole texel and the fraction (kept to 1/256) of the read ahead along the axis and of the one behind, and
/// the weight of the pair.
type Tap = ((isize, f32), (isize, f32), f32);

/// One sweep of the Gaussian along an axis, as `SWEEP` in `gnoblin_blur` draws it: its sigma is `params[0]` logical pixels less
/// the variance `params[1]` the filters around the sweeps spend, in pixels of the reduced picture, and each pair of neighbouring
/// taps is one linear read. `first` is a picture of `size`.
fn sweep(first: &Picture, size: (usize, usize), params: &[f32], factor: f32, full: (usize, usize)) -> Picture {
    let horizontal = params[2] > 0.5;
    let (along, whole) = if horizontal { (size.0, full.0) } else { (size.1, full.1) };
    let reduction = params[4];
    let physical = factor * along as f32 / whole as f32 * reduction;
    let variance = (params[0] * params[0] * physical * physical - params[1]).max(0.0);
    let sigma = (variance.sqrt() / reduction).max(0.05);
    let spacing = (sigma / 4.0).max(1.0);
    let gauss = |at: f32| (-0.5 * at * at / (sigma * sigma)).exp();
    let mut offsets: Vec<(f32, f32)> = Vec::with_capacity(7);
    let mut weight = 1.0_f32;
    for i in 1..=7 {
        let near = (2 * i - 1) as f32 * spacing;
        let far = near + spacing;
        let (near_weight, far_weight) = (gauss(near), gauss(far));
        let both = near_weight + far_weight;
        offsets.push((near + far_weight / both.max(1e-20) * spacing, both));
        weight += 2.0 * both;
    }
    // Every pixel reads the same offsets from its own place, so a tap's whole texel and its fraction (kept to 1/256, as
    // a linear read keeps it) are the same for all of them, and a read along the axis blends two texels.
    let split = |offset: f32| {
        let left = offset.floor();
        (left as isize, ((offset - left) * 256.0).round() / 256.0)
    };
    let taps: Vec<Tap> = offsets
        .iter()
        .map(|(offset, both)| (split(*offset), split(-*offset), *both))
        .collect();
    let mut out = Picture::empty(size.0, size.1);
    if horizontal {
        sweep_along_rows(first, &mut out, &taps, weight);
    } else {
        sweep_along_columns(first, &mut out, &taps, weight);
    }
    out
}

/// A linear blend of two pixels.
fn blend(a: [f32; 4], b: [f32; 4], fraction: f32) -> [f32; 4] {
    [
        a[0] + (b[0] - a[0]) * fraction,
        a[1] + (b[1] - a[1]) * fraction,
        a[2] + (b[2] - a[2]) * fraction,
        a[3] + (b[3] - a[3]) * fraction,
    ]
}

/// A horizontal sweep, a row at a time. The pixels whose taps all lie inside the row read it with no clamping; the few at
/// its two ends clamp each read.
fn sweep_along_rows(first: &Picture, out: &mut Picture, taps: &[Tap], weight: f32) {
    let width = out.width;
    let behind = taps
        .iter()
        .map(|(ahead, behind, _)| ahead.0.min(behind.0))
        .min()
        .unwrap_or(0);
    let ahead = taps
        .iter()
        .map(|(ahead, behind, _)| ahead.0.max(behind.0) + 1)
        .max()
        .unwrap_or(0);
    let start = ((-behind).max(0) as usize).min(width);
    let end = (width as isize - ahead).clamp(start as isize, width as isize) as usize;
    let read = |x: usize, y: usize, (step, fraction): (isize, f32)| {
        let at = x as i64 + step as i64;
        blend(first.texel(at, y as i64), first.texel(at + 1, y as i64), fraction)
    };
    for y in 0..out.height {
        let source = first.row(y);
        let line = out.row_mut(y);
        for (x, pixel) in line.iter_mut().enumerate() {
            let mut total = source[x];
            if (start..end).contains(&x) {
                for (front, back, both) in taps {
                    let (a, b) = (
                        blend(
                            source[x.wrapping_add_signed(front.0)],
                            source[x.wrapping_add_signed(front.0 + 1)],
                            front.1,
                        ),
                        blend(
                            source[x.wrapping_add_signed(back.0)],
                            source[x.wrapping_add_signed(back.0 + 1)],
                            back.1,
                        ),
                    );
                    for channel in 0..4 {
                        total[channel] += (a[channel] + b[channel]) * both;
                    }
                }
            } else {
                for (front, back, both) in taps {
                    let (a, b) = (read(x, y, *front), read(x, y, *back));
                    for channel in 0..4 {
                        total[channel] += (a[channel] + b[channel]) * both;
                    }
                }
            }
            *pixel = total.map(|sum| sum / weight);
        }
    }
}

/// A vertical sweep, a row at a time: each tap adds one blend of two whole rows to the row being made.
fn sweep_along_columns(first: &Picture, out: &mut Picture, taps: &[Tap], weight: f32) {
    let last = out.height as isize - 1;
    for y in 0..out.height {
        let row = |step: isize| first.row((y as isize + step).clamp(0, last) as usize);
        let line = out.row_mut(y);
        line.copy_from_slice(first.row(y));
        for (front, back, both) in taps {
            let (a0, a1) = (row(front.0), row(front.0 + 1));
            let (b0, b1) = (row(back.0), row(back.0 + 1));
            for (x, pixel) in line.iter_mut().enumerate() {
                let a = blend(a0[x], a1[x], front.1);
                let b = blend(b0[x], b1[x], back.1);
                for channel in 0..4 {
                    pixel[channel] += (a[channel] + b[channel]) * both;
                }
            }
        }
        for pixel in line {
            *pixel = pixel.map(|sum| sum / weight);
        }
    }
}

/// The four texels a cubic B-spline read at each of `count` positions of a picture `scale` texels apart, on `length`
/// texels, takes, and their weights.
fn spline_reads(count: usize, scale: f32, length: usize) -> Vec<([usize; 4], [f32; 4])> {
    let last = length as i64 - 1;
    (0..count)
        .map(|position| {
            let at = (position as f32 + 0.5) * scale - 0.5;
            let base = at.floor();
            let first = base as i64;
            (
                [0, 1, 2, 3].map(|k| (first + k - 1).clamp(0, last) as usize),
                spline(at - base),
            )
        })
        .collect()
}

/// The write at full resolution: the picture as it is, or, when `reduced`, read back through a cubic B-spline. The spline is
/// separable, so it is made in two sweeps (each row of the reduced picture widened to the output, then the rows blended
/// down the picture) rather than as sixteen reads of each pixel.
fn resolve(first: &Picture, size: (usize, usize), reduced: bool) -> Picture {
    let mut out = Picture::empty(size.0, size.1);
    if !reduced {
        for y in 0..size.1 {
            for (x, pixel) in out.row_mut(y).iter_mut().enumerate() {
                *pixel = first.texel(x as i64, y as i64);
            }
        }
        return out;
    }
    let scale = (first.width as f32 / size.0 as f32, first.height as f32 / size.1 as f32);
    let columns = spline_reads(size.0, scale.0, first.width);
    let rows = spline_reads(size.1, scale.1, first.height);
    let mut across = Picture::empty(size.0, first.height);
    for y in 0..first.height {
        let source = first.row(y);
        for (pixel, (at, weights)) in across.row_mut(y).iter_mut().zip(&columns) {
            let mut total = [0.0_f32; 4];
            for (index, weight) in at.iter().zip(weights) {
                let read = source[*index];
                for channel in 0..4 {
                    total[channel] += read[channel] * weight;
                }
            }
            *pixel = total;
        }
    }
    for (y, (at, weights)) in rows.iter().enumerate() {
        let line = out.row_mut(y);
        for (index, weight) in at.iter().zip(weights) {
            for (pixel, read) in line.iter_mut().zip(across.row(*index)) {
                for channel in 0..4 {
                    pixel[channel] += read[channel] * weight;
                }
            }
        }
    }
    out
}

/// The cubic B-spline's weights for the four texels around a point `f` of the way from the second to the third.
fn spline(f: f32) -> [f32; 4] {
    let (f2, f3) = (f * f, f * f * f);
    [
        (1.0 - f).powi(3) / 6.0,
        (3.0 * f3 - 6.0 * f2 + 4.0) / 6.0,
        (-3.0 * f3 + 3.0 * f2 + 3.0 * f + 1.0) / 6.0,
        f3 / 6.0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::Area;
    use gnoblin_render::FilterParams;
    use gnoblin_render_frame::effect::filter_program;
    use smithay::utils::Rectangle;

    fn area(x: i32, y: i32, w: i32, h: i32) -> Area {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    fn patch(rect: Area, pixel: impl Fn(i32, i32) -> [u8; 4]) -> Patch {
        let mut bytes = Vec::new();
        for y in 0..rect.size.h {
            for x in 0..rect.size.w {
                bytes.extend_from_slice(&pixel(x, y));
            }
        }
        Patch { rect, bytes }
    }

    fn red(patch: &Patch, x: i32, y: i32) -> u8 {
        patch.bytes[((y * patch.rect.size.w + x) * 4) as usize]
    }

    fn blurred(picture: &mut Patch, radius: f32, factor: f32) {
        let filter = FilterParams {
            blur: radius,
            ..FilterParams::IDENTITY
        };
        blur_picture(picture, &filter_program(&filter).expect("a blur"), factor);
    }

    #[test]
    fn the_spline_weights_sum_to_one() {
        for f in [0.0, 0.25, 0.5, 0.999] {
            let sum: f32 = spline(f).iter().sum();
            assert!((sum - 1.0).abs() < 1e-6, "{f}: {sum}");
        }
    }

    #[test]
    fn a_flat_picture_stays_flat() {
        let rect = area(0, 0, 60, 40);
        let mut flat = patch(rect, |_, _| [90, 140, 200, 255]);
        blurred(&mut flat, 8.0, 1.0);
        assert!(
            flat.bytes.chunks(4).all(|pixel| pixel
                .iter()
                .zip([90, 140, 200, 255])
                .all(|(got, want)| got.abs_diff(want) <= 1)),
            "{:?}",
            &flat.bytes[..8]
        );
    }

    #[test]
    fn an_edge_is_softened_symmetric_and_a_gaussian_of_half_the_radius() {
        let rect = area(0, 0, 128, 8);
        let mut edge = patch(rect, |x, _| if x < 64 { [0, 0, 0, 255] } else { [240, 240, 240, 255] });
        blurred(&mut edge, 16.0, 1.0);
        let row: Vec<u8> = (0..128).map(|x| red(&edge, x, 4)).collect();
        assert!(
            row.windows(2).all(|pair| pair[0] <= pair[1] + 1),
            "monotonic across the edge: {row:?}"
        );
        assert!(
            row[63].abs_diff(240 - row[64]) <= 3,
            "symmetric about it: {} {}",
            row[63],
            row[64]
        );
        // A Gaussian of sigma 8: one sigma from the edge the step is at 84 % of its height, two at 98 %.
        let cdf = |sigmas: f64| 240.0 * 0.5 * (1.0 + erf(sigmas / std::f64::consts::SQRT_2));
        for (at, sigmas) in [(63 + 8, 1.0), (63 + 16, 2.0), (64 - 8, -1.0)] {
            let want = cdf(sigmas);
            assert!(
                (f64::from(row[at]) - want).abs() < 8.0,
                "{sigmas} sigma from the edge: {} against {want:.1}",
                row[at]
            );
        }
        assert_eq!(row[0], 0);
        assert_eq!(row[127], 240);
    }

    /// The error function, by the Abramowitz and Stegun polynomial (error under 1.5e-7).
    fn erf(x: f64) -> f64 {
        let t = 1.0 / (1.0 + 0.327_591_1 * x.abs());
        let poly =
            t * (0.254_829_592 + t * (-0.284_496_736 + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))));
        let y = 1.0 - poly * (-x * x).exp();
        if x >= 0.0 { y } else { -y }
    }

    #[test]
    fn the_blur_does_not_change_with_the_scale_it_is_drawn_at() {
        // The same layer at twice the size: a blur of radius 8 logical pixels at scale 2 is a Gaussian twice as wide in pixels.
        let mut small = patch(area(0, 0, 100, 8), |x, _| {
            if x < 50 { [0, 0, 0, 255] } else { [200, 200, 200, 255] }
        });
        let mut large = patch(area(0, 0, 200, 16), |x, _| {
            if x < 100 { [0, 0, 0, 255] } else { [200, 200, 200, 255] }
        });
        blurred(&mut small, 8.0, 1.0);
        blurred(&mut large, 8.0, 2.0);
        for x in [40, 46, 50, 54, 60] {
            let (a, b) = (red(&small, x, 4), red(&large, 2 * x, 8));
            assert!(a.abs_diff(b) <= 6, "x {x}: {a} against {b}");
        }
    }
}
