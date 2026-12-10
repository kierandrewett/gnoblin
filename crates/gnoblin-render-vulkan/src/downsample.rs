#![allow(unsafe_code)]
//! The whole-output pass of a supersampled or turned output: the virtual surface, averaged down to the mode the
//! display shows and turned the way the panel shows it.
//!
//! An output composed at `mode * s` is drawn into a target of that size by [`Vulkan::draw`] as any other.
//! [`Vulkan::downsampled`] then averages the target down into an image of the mode, turned by the output's transform,
//! and reads that back, which is the picture the display shows. The pass has its own uniform block of 48 bytes, laid
//! out as `GnoblinDownsample` in `wgsl/downsample.wgsl`: three `vec4`s. It is never the 112-byte layer block, so a
//! layer pass cannot reach it. `gnoblin-render-gles`'s `downsample.rs` packs the same layout; this one sets `taps.z`,
//! which says the source is top-down.
//!
//! Whether the pass is an exact box average or a bilinear sample is decided by [`Image::box_ratio`] of the frame and
//! the target turned back upright, the same rule the CPU path ([`Image::downsample`]) follows, so a Vulkan frame and
//! a software frame of the same picture agree. Where each target pixel lands in the frame is [`TextureMap::scanout`].
//! The averaged image is kept between calls and made again when the shown size changes.

use ash::vk;
use gnoblin_render_frame::error::RenderError;
use gnoblin_render_frame::geometry::TextureMap;
use gnoblin_render_frame::image::Image;
use gnoblin_types::{Orientation, Rect, Size};

use super::Vulkan;
use super::frame::{RenderTarget, Resting};
use super::plan::DrawBatch;
use super::spatial::Replace;
use super::view::push_block;

/// The bytes of the downsample block: three `vec4`s.
pub(super) const DOWNSAMPLE_BYTES: usize = 48;

/// The uniform block of the downsample pass, packed as the shader reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct DownsampleBlock {
    /// The target's width and height, then the source's.
    sizes: [f32; 4],
    /// The source pixels per target pixel across and down, both zero for a bilinear sample, then `1` for a top-down
    /// source and the quarter-turn flag.
    taps: [f32; 4],
    /// Where the target maps onto the upright frame: origin and scale, in fractions of the frame.
    map: [f32; 4],
}

impl DownsampleBlock {
    /// The block for drawing a `source` frame, composed upright, into a target of `shown` pixels on a panel turned by
    /// `orientation`.
    pub(super) fn new(source: Size, shown: Size, orientation: Orientation) -> Self {
        let upright = if orientation.swaps_axes() {
            shown.swapped()
        } else {
            shown
        };
        let map = TextureMap::scanout([0.0, 0.0, 1.0, 1.0], orientation);
        let swap = if map.swap { 1.0 } else { 0.0 };
        let taps = Image::box_ratio(source, upright).map_or([0.0, 0.0, 1.0, swap], |(across, down)| {
            [across as f32, down as f32, 1.0, swap]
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
    pub(super) fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(DOWNSAMPLE_BYTES);
        for vector in [self.sizes, self.taps, self.map] {
            for value in vector {
                out.extend_from_slice(&value.to_ne_bytes());
            }
        }
        out
    }
}

impl Vulkan {
    /// The target as a display turned by `orientation` shows it at `shown` pixels: [`Vulkan::capture`] averaged down
    /// and turned on the GPU, with the cursor, which is part of the picture a display shows.
    ///
    /// # Errors
    ///
    /// [`RenderError::Degenerate`] for a size with no pixels, [`RenderError::Lost`] when the device is gone, and
    /// [`RenderError::Failed`] when the device refuses the pass or the read.
    pub fn downsampled(&mut self, shown: Size, orientation: Orientation) -> Result<Image, RenderError> {
        if shown.is_empty() {
            return Err(RenderError::Degenerate {
                width: shown.width,
                height: shown.height,
            });
        }
        if self.is_lost() {
            return Err(RenderError::Lost);
        }
        let averaged = self.average_into_shown(shown, orientation);
        self.collect();
        let image = averaged.map_err(|result| self.fail(result))?;
        // An HDR output's average is in its working space; the picture is its SDR one, as a capture's is.
        let format = self.drawing.passes.format;
        let bytes = self
            .read_back(image, shown, Resting::attachment(), super::colour::texel_bytes(format))
            .map_err(|result| self.fail(result))?;
        self.trim();
        Image::new(shown, shown.width as usize * 4, super::colour::sdr_bytes(bytes, format)).ok_or(RenderError::Failed)
    }

    /// Runs the pass: the target is read whole and written over all of the averaged image, which is returned.
    pub(super) fn average_into_shown(
        &mut self,
        shown: Size,
        orientation: Orientation,
    ) -> Result<vk::Image, vk::Result> {
        let device = std::rc::Rc::clone(&self.device);
        let drawing = std::rc::Rc::clone(&self.drawing);
        let Some(extras) = drawing.extras.as_ref() else {
            return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT);
        };
        let pipeline = extras
            .replacing(&device.pipelines, Replace::Downsample)
            .map_err(|_| vk::Result::ERROR_INITIALIZATION_FAILED)?;
        if self.shown.as_ref().is_none_or(|held| {
            Size::new(held.image.width(), held.image.height()) != shown || held.image.format() != drawing.passes.format
        }) {
            let made = RenderTarget::new(&device.context, &drawing.passes, shown)?;
            if let Some(old) = self.shown.replace(made) {
                // A frame in flight cannot be using it: it is only ever drawn and read inside one call. The queue may
                // not have finished the read, though.
                device
                    .retire
                    .borrow_mut()
                    .push(device.context.timeline.submitted(), old);
            }
        }
        let mut batch = DrawBatch::default();
        let pass = push_block(
            &mut batch,
            &DownsampleBlock::new(self.physical, shown, orientation).bytes(),
            shown,
        );
        self.active = self.ring.acquire();
        self.ring.slot_mut(self.active).begin()?;
        self.upload_batch(&batch)?;
        let uniform_set = self.uniform_set()?;
        // A whole-ratio average reads texels one by one, so the sampler only matters to the bilinear case.
        let source = self.texture_set(self.target.image.view(), device.pipelines.linear)?;
        let (shown_image, shown_framebuffer) = match &self.shown {
            Some(held) => (held.image.raw(), held.framebuffer),
            None => return Err(vk::Result::ERROR_UNKNOWN),
        };
        let target = self.target.image.raw();
        self.to_sampled(target);
        self.to_drawn(shown_image);
        let whole = Rect::new(0, 0, shown.width, shown.height);
        self.whole_pass(
            (shown_framebuffer, shown),
            pipeline,
            (uniform_set, source),
            pass,
            &[whole],
        );
        self.to_attached(target);
        self.ring.slot_mut(self.active).submit()?;
        Ok(shown_image)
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
        let bytes = DownsampleBlock::new(Size::new(3840, 2160), Size::new(1920, 1080), Orientation::Normal).bytes();
        assert_eq!(bytes.len(), DOWNSAMPLE_BYTES);
        assert_eq!(
            floats(&bytes),
            [1920.0, 1080.0, 3840.0, 2160.0, 2.0, 2.0, 1.0, 0.0, 0.0, 0.0, 1.0, 1.0],
            "target size, source size, two taps each way, the top-down flag, then the whole frame upright"
        );
    }

    #[test]
    fn a_ratio_that_is_not_whole_has_no_taps_so_the_shader_samples_bilinearly() {
        let bytes = DownsampleBlock::new(Size::new(2880, 1620), Size::new(1920, 1080), Orientation::Normal).bytes();
        assert_eq!(floats(&bytes)[4..8], [0.0, 0.0, 1.0, 0.0]);
    }

    #[test]
    fn a_quarter_turn_takes_its_ratio_from_the_upright_frame_and_exchanges_the_axes() {
        let bytes = DownsampleBlock::new(Size::new(2160, 3840), Size::new(1920, 1080), Orientation::Rotate270).bytes();
        let values = floats(&bytes);
        assert_eq!(values[4..8], [2.0, 2.0, 1.0, 1.0]);
        assert_eq!(
            values[8..],
            TextureMap::scanout([0.0, 0.0, 1.0, 1.0], Orientation::Rotate270).src
        );
    }
}
