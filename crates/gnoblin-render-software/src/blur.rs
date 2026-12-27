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
    pixels: Vec<f32>,
}

impl Picture {
    fn of(patch: &Patch) -> Self {
        Self {
            width: patch.rect.size.w.max(0) as usize,
            height: patch.rect.size.h.max(0) as usize,
            pixels: patch.bytes.iter().map(|byte| f32::from(*byte)).collect(),
        }
    }

    fn empty(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![0.0; width * height * 4],
        }
    }

    /// The texel at (`x`, `y`), the edge clamped.
    fn texel(&self, x: i64, y: i64) -> [f32; 4] {
        let x = x.clamp(0, self.width as i64 - 1) as usize;
        let y = y.clamp(0, self.height as i64 - 1) as usize;
        let at = (y * self.width + x) * 4;
        [
            self.pixels[at],
            self.pixels[at + 1],
            self.pixels[at + 2],
            self.pixels[at + 3],
        ]
    }

    /// A linear read at (`x`, `y`) in texel units where a texel's centre is a whole number, as a GPU's sampler reads: the
    /// fractions are kept to 1/256.
    fn linear(&self, x: f32, y: f32) -> [f32; 4] {
        let (left, top) = (x.floor(), y.floor());
        let fx = ((x - left) * 256.0).round() / 256.0;
        let fy = ((y - top) * 256.0).round() / 256.0;
        let (left, top) = (left as i64, top as i64);
        let (a, b) = (self.texel(left, top), self.texel(left + 1, top));
        let (c, d) = (self.texel(left, top + 1), self.texel(left + 1, top + 1));
        let mut out = [0.0; 4];
        for channel in 0..4 {
            let upper = a[channel] + (b[channel] - a[channel]) * fx;
            let lower = c[channel] + (d[channel] - c[channel]) * fx;
            out[channel] = upper + (lower - upper) * fy;
        }
        out
    }

    /// Stores every value as the GPU's eight-bit target would.
    fn store(&mut self) {
        for value in &mut self.pixels {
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
        for (byte, value) in picture.bytes.iter_mut().zip(&last.pixels) {
            *byte = *value as u8;
        }
    }
}

/// One halving: each pixel is 13 linear reads of `first` weighted as a tent, at whole texel offsets from the point of `first`
/// its centre lies over, which `REDUCE` in `gnoblin_blur` spells out.
fn reduce(first: &Picture, size: (usize, usize)) -> Picture {
    let mut out = Picture::empty(size.0, size.1);
    let scale = (first.width as f32 / size.0 as f32, first.height as f32 / size.1 as f32);
    let taps: [(f32, f32, f32); 13] = [
        (0.0, 0.0, 0.125),
        (-2.0, -2.0, 0.031_25),
        (2.0, -2.0, 0.031_25),
        (-2.0, 2.0, 0.031_25),
        (2.0, 2.0, 0.031_25),
        (0.0, -2.0, 0.062_5),
        (-2.0, 0.0, 0.062_5),
        (2.0, 0.0, 0.062_5),
        (0.0, 2.0, 0.062_5),
        (-1.0, -1.0, 0.125),
        (1.0, -1.0, 0.125),
        (-1.0, 1.0, 0.125),
        (1.0, 1.0, 0.125),
    ];
    for y in 0..size.1 {
        for x in 0..size.0 {
            let (cx, cy) = ((x as f32 + 0.5) * scale.0 - 0.5, (y as f32 + 0.5) * scale.1 - 0.5);
            let mut total = [0.0_f32; 4];
            for (dx, dy, weight) in taps {
                let read = first.linear(cx + dx, cy + dy);
                for channel in 0..4 {
                    total[channel] += read[channel] * weight;
                }
            }
            let at = (y * size.0 + x) * 4;
            out.pixels[at..at + 4].copy_from_slice(&total);
        }
    }
    out
}

/// One sweep of the Gaussian along an axis, as `SWEEP` in `gnoblin_blur` draws it: its sigma is `params[0]` logical pixels less
/// the variance `params[1]` the filters around the sweeps spend, in pixels of the reduced picture, and each pair of neighbouring
/// taps is one linear read.
fn sweep(first: &Picture, size: (usize, usize), params: &[f32], factor: f32, full: (usize, usize)) -> Picture {
    let horizontal = params[2] > 0.5;
    let (along, whole) = if horizontal { (size.0, full.0) } else { (size.1, full.1) };
    let reduction = params[4];
    let physical = factor * along as f32 / whole as f32 * reduction;
    let variance = (params[0] * params[0] * physical * physical - params[1]).max(0.0);
    let sigma = (variance.sqrt() / reduction).max(0.05);
    let spacing = (sigma / 4.0).max(1.0);
    let gauss = |at: f32| (-0.5 * at * at / (sigma * sigma)).exp();
    let mut taps: Vec<(f32, f32)> = Vec::with_capacity(7);
    let mut weight = 1.0_f32;
    for i in 1..=7 {
        let near = (2 * i - 1) as f32 * spacing;
        let far = near + spacing;
        let (near_weight, far_weight) = (gauss(near), gauss(far));
        let both = near_weight + far_weight;
        taps.push((near + far_weight / both.max(1e-20) * spacing, both));
        weight += 2.0 * both;
    }
    // Every pixel reads the same offsets from its own place, so a tap's whole texel and its fraction (kept to 1/256, as
    // `Picture::linear` keeps it) are the same for all of them, and a read along the axis blends two texels.
    let split = |offset: f32| {
        let left = offset.floor();
        (left as i64, ((offset - left) * 256.0).round() / 256.0)
    };
    let taps: Vec<((i64, f32), (i64, f32), f32)> = taps
        .iter()
        .map(|(offset, both)| (split(*offset), split(-*offset), *both))
        .collect();
    let along_axis = |x: i64, y: i64, (step, fraction): (i64, f32)| {
        let (a, b) = if horizontal {
            (first.texel(x + step, y), first.texel(x + step + 1, y))
        } else {
            (first.texel(x, y + step), first.texel(x, y + step + 1))
        };
        let mut out = [0.0; 4];
        for channel in 0..4 {
            out[channel] = a[channel] + (b[channel] - a[channel]) * fraction;
        }
        out
    };
    let mut out = Picture::empty(size.0, size.1);
    for y in 0..size.1 {
        for x in 0..size.0 {
            let mut total = first.texel(x as i64, y as i64);
            for (ahead, behind, both) in &taps {
                let (ahead, behind) = (
                    along_axis(x as i64, y as i64, *ahead),
                    along_axis(x as i64, y as i64, *behind),
                );
                for channel in 0..4 {
                    total[channel] += (ahead[channel] + behind[channel]) * both;
                }
            }
            let at = (y * size.0 + x) * 4;
            for (slot, sum) in out.pixels[at..at + 4].iter_mut().zip(total) {
                *slot = sum / weight;
            }
        }
    }
    out
}

/// The write at full resolution: the picture as it is, or, when `reduced`, read back through a cubic B-spline.
fn resolve(first: &Picture, size: (usize, usize), reduced: bool) -> Picture {
    let mut out = Picture::empty(size.0, size.1);
    let scale = (first.width as f32 / size.0 as f32, first.height as f32 / size.1 as f32);
    for y in 0..size.1 {
        for x in 0..size.0 {
            let at = (y * size.0 + x) * 4;
            if !reduced {
                out.pixels[at..at + 4].copy_from_slice(&first.texel(x as i64, y as i64));
                continue;
            }
            let (px, py) = ((x as f32 + 0.5) * scale.0 - 0.5, (y as f32 + 0.5) * scale.1 - 0.5);
            let (bx, by) = (px.floor(), py.floor());
            let (wx, wy) = (spline(px - bx), spline(py - by));
            let mut total = [0.0_f32; 4];
            for (j, row) in wy.iter().enumerate() {
                for (i, column) in wx.iter().enumerate() {
                    let read = first.texel(bx as i64 + i as i64 - 1, by as i64 + j as i64 - 1);
                    for channel in 0..4 {
                        total[channel] += read[channel] * column * row;
                    }
                }
            }
            out.pixels[at..at + 4].copy_from_slice(&total);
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
