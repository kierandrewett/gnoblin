//! A filter's blur, on the CPU.
//!
//! It is the GLES filter blur written out: `wgsl/blur.wgsl` is nine taps of a Gaussian of sigma 1.5 taps, spaced
//! `radius / 3` pixels apart and read through linear filtering, run horizontally and then vertically. The shader reads
//! between texels, so every tap is a weighted pair of texels; because a tap's fractional offset is the same for every
//! pixel, the nine taps fold into one finite filter over whole-pixel offsets, and the sweep is a plain convolution with a
//! clamped edge, which is what the shader's `CLAMP_TO_EDGE` sampler does too. That is the same arithmetic as the GPU's up
//! to the rounding of its 8-bit buffer, which this code imitates by rounding after every sweep.
//!
//! # Cost
//!
//! A sweep is a handful of multiply-adds a channel a pixel, written as loops over whole rows so the compiler can
//! vectorise them.

use std::collections::BTreeMap;

use crate::raster::Patch;

/// The taps of one sweep: how many of them there are either side of the centre.
const HALF_TAPS: i32 = 4;

/// The shader's tap weight, `exp(-0.5 * i * i / 2.25) / 3.7514`: a Gaussian of sigma 1.5 taps, normalised.
fn weight(index: i32) -> f32 {
    (-0.5 * (index * index) as f32 / 2.25).exp() / 3.7514
}

/// The finite filter of one sweep: pairs of a whole-pixel offset and the weight read there.
///
/// A tap at `index * step` pixels reads the two texels either side of it, weighted by how near each is. A GPU keeps
/// that fraction in eight bits, so it is rounded to 1/256 here.
fn kernel(step: f32) -> Vec<(i32, f32)> {
    let mut taps: BTreeMap<i32, f32> = BTreeMap::new();
    for index in -HALF_TAPS..=HALF_TAPS {
        let distance = index as f32 * step;
        let floor = distance.floor();
        let fraction = ((distance - floor) * 256.0).round() / 256.0;
        let at = floor as i32;
        *taps.entry(at).or_default() += weight(index) * (1.0 - fraction);
        *taps.entry(at + 1).or_default() += weight(index) * fraction;
    }
    taps.into_iter().filter(|(_, weight)| *weight > 0.0).collect()
}

/// Blurs a filter's picture of premultiplied pixels with one horizontal and one vertical sweep, as the GLES filter
/// does (`effects.rs`, `picture_into`): the tap step is `radius / 3`, at least half a pixel, the edge is clamped, and
/// nothing is graded here (the composition grades the picture as a whole). The picture is made with a margin of the
/// sweep's reach around what it paints, so its clamped edge is transparent.
pub(crate) fn sweep_picture(picture: &mut Patch, radius: f32) {
    let size = (picture.rect.size.w as usize, picture.rect.size.h as usize);
    if size.0 == 0 || size.1 == 0 {
        return;
    }
    let taps = kernel((radius / 3.0).max(0.5));
    let pad = taps
        .iter()
        .map(|(offset, _)| offset.unsigned_abs() as usize)
        .max()
        .unwrap_or(0);
    let mut current: Vec<f32> = picture.bytes.iter().map(|byte| f32::from(*byte)).collect();
    let mut next = vec![0.0_f32; current.len()];
    let mut padded = vec![0.0_f32; (size.0 + 2 * pad) * 4];
    horizontal(&current, &mut next, size, &taps, &mut padded, true);
    vertical(&next, &mut current, size, &taps, true);
    for (byte, value) in picture.bytes.iter_mut().zip(&current) {
        *byte = value.clamp(0.0, 255.0) as u8;
    }
}

/// The most taps a sweep's filter has: nine taps, each reading two whole-pixel offsets.
const MAX_TAPS: usize = 2 * (2 * HALF_TAPS as usize + 1);

/// How many floats `accumulate` keeps in registers at a time.
const LANES: usize = 16;

/// `out = sum of weight * tap` over the taps, where each tap is a slice at least as long as `out`.
///
/// The sum is made `LANES` floats at a time, held in an array the compiler keeps in registers, so every tap is read
/// once and `out` is written once, rather than `out` being read and written back by every tap.
fn accumulate(out: &mut [f32], taps: &[&[f32]], weights: &[f32]) {
    let (chunks, rest) = out.as_chunks_mut::<LANES>();
    let mut from = 0;
    for chunk in chunks {
        let mut sum = [0.0_f32; LANES];
        for (tap, weight) in taps.iter().zip(weights) {
            for (total, value) in sum.iter_mut().zip(&tap[from..from + LANES]) {
                *total += weight * value;
            }
        }
        *chunk = sum;
        from += LANES;
    }
    for (index, total) in rest.iter_mut().enumerate() {
        *total = taps
            .iter()
            .zip(weights)
            .map(|(tap, weight)| weight * tap[from + index])
            .sum();
    }
}

/// Rounds every value to a whole number, as the GPU's 8-bit buffer would store it. The values are never negative, so
/// adding a half and truncating rounds; `f32::round` is a library call on a baseline x86-64 build.
fn store(out: &mut [f32]) {
    for value in out {
        *value = (*value + 0.5) as i32 as f32;
    }
}

/// One horizontal sweep of `source` into `target`, both `size` pixels of four channels.
///
/// A row is padded by its first and last pixel, which is the clamped edge, so every tap reads inside the padded row and
/// the sum over a row has no branch in it.
fn horizontal(
    source: &[f32],
    target: &mut [f32],
    size: (usize, usize),
    taps: &[(i32, f32)],
    padded: &mut [f32],
    round: bool,
) {
    let (width, height) = size;
    let pad = taps
        .iter()
        .map(|(offset, _)| offset.unsigned_abs() as usize)
        .max()
        .unwrap_or(0);
    let weights: Vec<f32> = taps.iter().map(|(_, weight)| *weight).collect();
    for y in 0..height {
        let row = &source[y * width * 4..(y + 1) * width * 4];
        let out = &mut target[y * width * 4..(y + 1) * width * 4];
        for chunk in padded[..pad * 4].as_chunks_mut::<4>().0.iter_mut() {
            chunk.copy_from_slice(&row[..4]);
        }
        padded[pad * 4..(pad + width) * 4].copy_from_slice(row);
        for chunk in padded[(pad + width) * 4..(2 * pad + width) * 4]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
        {
            chunk.copy_from_slice(&row[(width - 1) * 4..]);
        }
        let mut reads: [&[f32]; MAX_TAPS] = [&[]; MAX_TAPS];
        for (read, (offset, _)) in reads.iter_mut().zip(taps) {
            let start = ((pad as i32 + offset) as usize) * 4;
            *read = &padded[start..start + width * 4];
        }
        accumulate(out, &reads[..taps.len()], &weights);
        if round {
            store(out);
        }
    }
}

/// One vertical sweep of `source` into `target`: a row of the result is the weighted sum of the rows the taps reach,
/// the rows past the top and bottom being the first and the last.
fn vertical(source: &[f32], target: &mut [f32], size: (usize, usize), taps: &[(i32, f32)], round: bool) {
    let (width, height) = size;
    let stride = width * 4;
    let weights: Vec<f32> = taps.iter().map(|(_, weight)| *weight).collect();
    for y in 0..height {
        let out = &mut target[y * stride..(y + 1) * stride];
        let mut reads: [&[f32]; MAX_TAPS] = [&[]; MAX_TAPS];
        for (read, (offset, _)) in reads.iter_mut().zip(taps) {
            let at = (y as i32 + offset).clamp(0, height as i32 - 1) as usize;
            *read = &source[at * stride..(at + 1) * stride];
        }
        accumulate(out, &reads[..taps.len()], &weights);
        if round {
            store(out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::Area;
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

    #[test]
    fn the_kernel_weights_sum_to_the_shaders_normalisation() {
        for step in [0.5, 1.0, 1.333, 2.0, 5.5] {
            let sum: f32 = kernel(step).iter().map(|(_, weight)| weight).sum();
            assert!((sum - 1.0).abs() < 1e-3, "step {step} sums to {sum}");
        }
    }

    #[test]
    fn a_whole_pixel_step_reads_whole_texels() {
        let taps = kernel(2.0);
        assert_eq!(taps.len(), 9, "nine taps on nine texels");
        assert!(taps.iter().all(|(offset, _)| offset % 2 == 0));
    }

    #[test]
    fn a_flat_picture_stays_flat() {
        let rect = area(0, 0, 20, 12);
        let mut flat = patch(rect, |_, _| [90, 140, 200, 255]);
        sweep_picture(&mut flat, 6.0);
        assert!(flat.bytes.chunks(4).all(|pixel| pixel == [90, 140, 200, 255]));
    }

    #[test]
    fn an_edge_is_softened_and_symmetric() {
        let rect = area(0, 0, 48, 8);
        let mut edge = patch(rect, |x, _| if x < 24 { [0, 0, 0, 255] } else { [240, 240, 240, 255] });
        sweep_picture(&mut edge, 8.0);
        let row: Vec<u8> = (0..48).map(|x| red(&edge, x, 4)).collect();
        assert!(
            row.windows(2).all(|pair| pair[0] <= pair[1]),
            "monotonic across the edge: {row:?}"
        );
        assert!(
            row[23] > 20 && row[24] < 220,
            "the edge is blurred: {} {}",
            row[23],
            row[24]
        );
        assert!(row[23].abs_diff(240 - row[24]) <= 2, "and symmetric about it");
        assert_eq!(row[0], 0);
        assert_eq!(row[47], 240);
    }
}
