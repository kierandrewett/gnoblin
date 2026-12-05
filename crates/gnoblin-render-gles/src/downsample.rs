//! The whole-output scan-out pass: the virtual surface of a supersampled output averaged down to the mode the display
//! shows, and the frame of a turned output drawn into the panel's buffer the way the panel shows it.
//!
//! The pass has its own uniform block of 48 bytes, laid out as `GnoblinDownsample` in `wgsl/downsample.wgsl`: three
//! `vec4`s, so std140 and WGSL agree on the offsets without padding. It is never the 112-byte layer block, so a layer
//! pass cannot reach it and this pass cannot change what a layer pass reads.
//!
//! Whether the pass is an exact box average or a bilinear sample is decided by [`Image::box_ratio`] of the frame and
//! the target turned back upright, the same rule the CPU path ([`Image::downsample`]) follows, so a GPU frame and a
//! software frame of the same picture agree. Where each target pixel lands in the frame is
//! [`TextureMap::scanout`], the one mapping of a turned output both GPU renderers use.

use gnoblin_render_frame::geometry::TextureMap;
use gnoblin_render_frame::image::Image;
use gnoblin_types::{Orientation, Size};

/// The bytes of the downsample block: three `vec4`s.
pub(crate) const DOWNSAMPLE_BYTES: usize = 48;

/// The uniform block of the downsample pass, packed as the shader reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DownsampleUniforms {
    /// The target's width and height, then the source's.
    sizes: [f32; 4],
    /// The source pixels per target pixel across and down, both zero for a bilinear sample, then the top-down flag
    /// (always 0: a GL source is bottom-up) and the quarter-turn flag.
    taps: [f32; 4],
    /// Where the target maps onto the upright frame: origin and scale, in fractions of the frame.
    map: [f32; 4],
}

impl DownsampleUniforms {
    /// The block for drawing a `source` frame, composed upright, into a target of `shown` pixels on a panel turned by
    /// `orientation`.
    pub(crate) fn new(source: Size, shown: Size, orientation: Orientation) -> Self {
        let upright = if orientation.swaps_axes() {
            shown.swapped()
        } else {
            shown
        };
        let map = TextureMap::scanout([0.0, 0.0, 1.0, 1.0], orientation);
        let swap = if map.swap { 1.0 } else { 0.0 };
        let taps = Image::box_ratio(source, upright).map_or([0.0, 0.0, 0.0, swap], |(across, down)| {
            [across as f32, down as f32, 0.0, swap]
        });
        Self {
            sizes: [
                shown.width as f32,
                shown.height as f32,
                source.width as f32,
                source.height as f32,
            ],
            taps,
            map: map.src,
        }
    }

    /// The block's bytes, in the order the shader reads them.
    pub(crate) fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(DOWNSAMPLE_BYTES);
        for vector in [self.sizes, self.taps, self.map] {
            for value in vector {
                out.extend_from_slice(&value.to_ne_bytes());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn floats(bytes: &[u8]) -> Vec<f32> {
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| f32::from_ne_bytes(*chunk))
            .collect()
    }

    #[test]
    fn a_whole_ratio_packs_its_taps_and_the_block_is_the_declared_size() {
        let bytes = DownsampleUniforms::new(Size::new(3840, 2160), Size::new(1920, 1080), Orientation::Normal).bytes();
        assert_eq!(bytes.len(), DOWNSAMPLE_BYTES);
        assert_eq!(
            floats(&bytes),
            [1920.0, 1080.0, 3840.0, 2160.0, 2.0, 2.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0],
            "target size, source size, two taps each way, then the whole frame upright"
        );
    }

    #[test]
    fn a_ratio_that_is_not_whole_has_no_taps_so_the_shader_samples_bilinearly() {
        let bytes = DownsampleUniforms::new(Size::new(2880, 1620), Size::new(1920, 1080), Orientation::Normal).bytes();
        assert_eq!(floats(&bytes)[4..8], [0.0; 4]);
        let uneven = DownsampleUniforms::new(Size::new(2880, 1621), Size::new(1920, 1080), Orientation::Normal).bytes();
        assert_eq!(floats(&uneven)[4..8], [0.0; 4], "one uneven axis is enough");
    }

    #[test]
    fn a_quarter_turn_takes_its_ratio_from_the_upright_frame_and_exchanges_the_axes() {
        // A 1920x1080 panel turned on its side composes a 1080x1920 frame, here supersampled twice.
        let block = DownsampleUniforms::new(Size::new(2160, 3840), Size::new(1920, 1080), Orientation::Rotate90);
        let values = floats(&block.bytes());
        assert_eq!(
            values[4..8],
            [2.0, 2.0, 0.0, 1.0],
            "2x2 blocks of the frame, axes exchanged"
        );
        let map = TextureMap::scanout([0.0, 0.0, 1.0, 1.0], Orientation::Rotate90);
        assert_eq!(values[8..], map.src, "the scan-out mapping of the turn");
        let half = DownsampleUniforms::new(Size::new(2160, 3840), Size::new(1920, 1080), Orientation::Rotate180);
        assert_eq!(
            floats(&half.bytes())[4..8],
            [0.0; 4],
            "a half turn does not exchange the axes, so 2160x3840 over 1920x1080 is no whole ratio"
        );
    }
}
