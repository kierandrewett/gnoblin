//! The Vulkan half of the scan-out path: what one output owns when `compositor.renderer = vulkan`.
//!
//! The output composes into the renderer's persistent target and the kernel scans out a GBM buffer, so every flip
//! writes the target over the buffer it is about to show. On a device that writes dmabufs as images (every GPU with
//! `VK_EXT_image_drm_format_modifier`) the buffers are allocated in a modifier the device writes, tiled where the plane
//! takes one, and imported once as images; a flip blits what the slot missed from the target into its buffer on the GPU
//! ([`VulkanScan::write_slot_on_gpu`], [`gnoblin_render_vulkan::Vulkan::write_scanout`]) and hands the kernel the write's
//! `sync_file` as the plane's `IN_FENCE_FD`, so nothing is read back to the CPU and the CPU does not wait. A supersampled
//! or turned output's picture is averaged down and turned on the GPU first, by the same pass the GLES output uses.
//!
//! A device that cannot (lavapipe 22, which has no modifier import) writes a LINEAR buffer through a mapping instead
//! ([`VulkanScan::write_slot`], [`AnyRenderer::copy_image_into_dmabuf`]): the picture is read back and its rows copied,
//! and the copy has finished when it returns, so that flip carries no fence.
//!
//! The target is persistent and the buffers alternate, so each slot is written with what it missed
//! ([`SlotDamage`], shared with the GLES output); the write covers that union and the same rectangles go to the plane as
//! `FB_DAMAGE_CLIPS`.
//!
//! # Failure modes first
//!
//! 1. **A slot is shown stale, or a buffer nobody wrote is shown.** See [`crate::slot_damage`]; a rebuilt renderer and
//!    a resized target make every slot miss everything.
//! 2. **A lost device is drawn on again.** Once a call returns [`RenderError::Lost`] the output is lost and draws
//!    nothing until it is rebuilt ([`VulkanScan::rebuild`]); the GBM buffers survive, so the screen keeps the last
//!    frame (`gnoblin_backend::render::recovery::RebuildPacing` paces the rebuilds).
//! 3. **A capture shows a secure window, or leaves the output showing the redaction.** The frame last drawn is kept
//!    when it has a secure layer; a capture draws it redacted, reads, and draws it whole again
//!    ([`VulkanScan::with_redaction`], through `gnoblin_backend`'s `capture_redacted`, which every backend uses).
//! 4. **The kernel scans out a buffer the GPU is still writing.** A GPU write returns its `sync_file`, which the flip
//!    hands the plane as `IN_FENCE_FD`; a plane without that property, a legacy surface and a modeset's first frame wait
//!    for it on the CPU before the commit (`gpu.rs`). Real GPU: `tests::a_gbm_buffer_is_written_on_the_gpu_with_what_its_slot_missed`.

use std::os::fd::OwnedFd;

use gnoblin_backend::DmabufCopy;
use gnoblin_backend::render::renderer::{AnyRenderer, CaptureRequest, GpuShare, RendererKind, capture_redacted};
use gnoblin_render_frame::error::RenderError;
use gnoblin_render_frame::frame::{OutputFrame, SecureTreatment};
use gnoblin_render_frame::image::Image;
use gnoblin_render_vulkan::ScanoutBuffer;
use gnoblin_types::{Orientation, Point, Rect, Scale, Size};
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::{Fourcc, Modifier};

use crate::log;
use crate::slot_damage::SlotDamage;

/// An output's Vulkan renderer, and what the scan-out copy needs to know about its target.
pub(crate) struct VulkanScan {
    renderer: AnyRenderer,
    damage: SlotDamage,
    /// The frame last drawn, kept only when it has a secure layer, which a capture draws redacted.
    display: Option<OutputFrame>,
    /// Whether a call returned [`RenderError::Lost`]: nothing is drawn until the renderer is rebuilt.
    lost: bool,
}

impl VulkanScan {
    /// A renderer with a target of `composed` pixels on the device `share` holds, feeding `slots` buffers of `shown`
    /// pixels.
    ///
    /// # Errors
    ///
    /// [`RenderError::Unavailable`] when the machine has no Vulkan device or the renderer cannot be made on it.
    pub(crate) fn new(share: &mut GpuShare, composed: Size, shown: Size, slots: usize) -> Result<Self, RenderError> {
        let mut renderer = AnyRenderer::new_sharing(RendererKind::Vulkan, composed, share)?;
        if let Some(vulkan) = renderer.vulkan_mut() {
            let device = vulkan.device();
            log::info!(area = "render", device = %device.name, kind = ?device.kind, "the Vulkan renderer is ready");
        }
        Ok(Self {
            renderer,
            damage: SlotDamage::new(slots, shown),
            display: None,
            lost: false,
        })
    }

    /// Whether the device was lost, so the output draws nothing until [`VulkanScan::rebuild`].
    pub(crate) fn is_lost(&self) -> bool {
        self.lost
    }

    /// The renderer, for what a client asks of the GPU.
    pub(crate) fn renderer(&mut self) -> &mut AnyRenderer {
        &mut self.renderer
    }

    /// The bytes the renderer holds for this output.
    pub(crate) fn footprint(&self) -> gnoblin_render_frame::footprint::Footprint {
        self.renderer.footprint()
    }

    /// What the renderer draws with, as its driver names it.
    pub(crate) fn identity(&self) -> &gnoblin_render_frame::identity::RendererIdentity {
        self.renderer.identity()
    }

    /// Notes the renderer's answer: a lost device is permanent for this renderer.
    fn note<T>(&mut self, answer: Result<T, RenderError>) -> Result<T, RenderError> {
        if answer.as_ref().is_err_and(|error| *error == RenderError::Lost) {
            self.lost = true;
        }
        answer
    }

    /// Replaces the renderer with one on a new device after a loss, and every slot misses everything: the new target
    /// holds no pixels, and the host draws the output whole.
    ///
    /// # Errors
    ///
    /// As [`VulkanScan::new`]; the lost renderer is kept.
    pub(crate) fn rebuild(&mut self, share: &mut GpuShare, composed: Size) -> Result<(), RenderError> {
        self.renderer = AnyRenderer::new_sharing(RendererKind::Vulkan, composed, share)?;
        self.damage.add_everything();
        self.display = None;
        self.lost = false;
        Ok(())
    }

    /// Gives the output a target of `composed` pixels, which holds no pixels until the host draws the output whole.
    ///
    /// # Errors
    ///
    /// The renderer's [`RenderError`]; the target it had is kept.
    pub(crate) fn resize(&mut self, composed: Size) -> Result<(), RenderError> {
        let resized = self.renderer.resize(composed);
        self.note(resized)?;
        self.damage.add_everything();
        Ok(())
    }

    /// Composes `frame` into the target and notes the damage every slot of a panel turned by `orientation` now
    /// misses.
    ///
    /// # Errors
    ///
    /// The renderer's [`RenderError`].
    pub(crate) fn compose(
        &mut self,
        frame: &OutputFrame,
        scale: Scale,
        composed: Size,
        orientation: Orientation,
    ) -> Result<(), RenderError> {
        if self.lost {
            return Err(RenderError::Lost);
        }
        let drawn = self.renderer.draw(frame, scale);
        self.note(drawn)?;
        self.damage.add_frame(frame, scale, composed, orientation);
        self.display = frame.has_secure().then(|| frame.clone());
        Ok(())
    }

    /// Writes into `dmabuf`, the buffer of `slot`, every pixel the slot missed, and returns them for the plane.
    ///
    /// `shown` is the buffer's size; an output composed on a larger target is averaged down to it first, and a turned
    /// one turned by `orientation`, both on the GPU.
    ///
    /// # Errors
    ///
    /// The renderer's [`RenderError`], or [`RenderError::Unsupported`] for a buffer it cannot write. Nothing is marked
    /// written, so the next call writes the same rectangles.
    pub(crate) fn write_slot(
        &mut self,
        slot: usize,
        dmabuf: &Dmabuf,
        composed: Size,
        shown: Size,
        orientation: Orientation,
    ) -> Result<Vec<Rect>, RenderError> {
        let missed = self.damage.missed(slot);
        if missed.is_empty() {
            return Ok(missed);
        }
        let image = if composed == shown && orientation == Orientation::Normal {
            self.renderer.capture(true)
        } else {
            self.renderer.downsampled(shown, orientation)
        };
        let image = self.note(image)?;
        for rect in &missed {
            let copy = DmabufCopy {
                region: *rect,
                from: Point::new(0, 0),
            };
            self.renderer.copy_image_into_dmabuf(dmabuf, &image, copy)?;
        }
        self.damage.written(slot);
        Ok(missed)
    }

    /// The modifiers a scan-out buffer of `fourcc` may have to be written on the GPU; empty on a device that writes
    /// only LINEAR buffers through a mapping.
    pub(crate) fn scanout_modifiers(&mut self, fourcc: Fourcc) -> Vec<Modifier> {
        self.renderer
            .vulkan_mut()
            .map_or_else(Vec::new, |vulkan| vulkan.scanout_modifiers(fourcc))
    }

    /// `dmabuf`, a scan-out buffer in one of [`VulkanScan::scanout_modifiers`], as an image the renderer writes.
    ///
    /// # Errors
    ///
    /// [`RenderError::Unsupported`] for a buffer the device does not write.
    pub(crate) fn import_scanout(&mut self, dmabuf: &Dmabuf) -> Result<ScanoutBuffer, RenderError> {
        self.renderer
            .vulkan_mut()
            .ok_or(RenderError::Unsupported)?
            .import_scanout(dmabuf)
    }

    /// Writes into `buffer`, the imported buffer of `slot`, every pixel the slot missed, on the GPU, and returns them for
    /// the plane with the `sync_file` the flip waits on (`None` when the write has finished already or nothing was
    /// missed). The picture is averaged down to the buffer and turned by `orientation` first when it must be.
    ///
    /// # Errors
    ///
    /// The renderer's [`RenderError`]. Nothing is marked written, so the next call writes the same rectangles.
    pub(crate) fn write_slot_on_gpu(
        &mut self,
        slot: usize,
        buffer: &ScanoutBuffer,
        orientation: Orientation,
    ) -> Result<(Vec<Rect>, Option<OwnedFd>), RenderError> {
        let missed = self.damage.missed(slot);
        if missed.is_empty() {
            return Ok((missed, None));
        }
        let written = match self.renderer.vulkan_mut() {
            Some(vulkan) => vulkan.write_scanout(buffer, &missed, orientation),
            None => Err(RenderError::Unsupported),
        };
        let fence = self.note(written)?;
        self.damage.written(slot);
        Ok((missed, fence))
    }

    /// The target read back, with the cursor composed in when `with_cursor`, and each secure layer of the frame last
    /// drawn replaced as `treatment` says.
    ///
    /// # Errors
    ///
    /// The renderer's [`RenderError`].
    pub(crate) fn capture(
        &mut self,
        with_cursor: bool,
        bounds: Rect,
        scale: Scale,
        treatment: SecureTreatment,
    ) -> Result<Image, RenderError> {
        self.with_redaction(bounds, scale, treatment, with_cursor, |renderer, cursor| {
            renderer.capture(cursor)
        })
    }

    /// The frame last drawn, as the display shows it at `shown` pixels, with each secure layer replaced.
    ///
    /// # Errors
    ///
    /// The renderer's [`RenderError`].
    pub(crate) fn copy_frame_into_dmabuf(
        &mut self,
        dmabuf: &Dmabuf,
        copy: DmabufCopy,
        with_cursor: bool,
        bounds: Rect,
        scale: Scale,
        treatment: SecureTreatment,
    ) -> Result<(), RenderError> {
        self.with_redaction(bounds, scale, treatment, with_cursor, |renderer, cursor| {
            renderer.copy_frame_into_dmabuf(dmabuf, copy, cursor)
        })
    }

    /// Reads the target through `read` with the secure layers of the frame last drawn replaced by `treatment`, and
    /// draws that frame whole again afterwards, so the next flip shows the real layers even when the read failed.
    /// The scan-out slots are not touched: the target is what the real frame left it after the second draw.
    fn with_redaction<T>(
        &mut self,
        bounds: Rect,
        scale: Scale,
        treatment: SecureTreatment,
        with_cursor: bool,
        read: impl FnOnce(&mut AnyRenderer, bool) -> Result<T, RenderError>,
    ) -> Result<T, RenderError> {
        if self.lost {
            return Err(RenderError::Lost);
        }
        let request = CaptureRequest {
            display: self.display.as_ref(),
            bounds,
            scale,
            with_cursor,
            treatment,
        };
        let taken = capture_redacted(&mut self.renderer, request, AnyRenderer::draw, read);
        self.note(taken)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(width: u32, height: u32) -> Size {
        Size::new(width, height)
    }

    /// A renderer for a `edge` x `edge` output, or `None` on a machine with no Vulkan device, which skips loudly.
    fn scan(edge: u32) -> Option<VulkanScan> {
        let size = size(edge, edge);
        match VulkanScan::new(&mut GpuShare::default(), size, size, 2) {
            Ok(scan) => Some(scan),
            Err(RenderError::Unavailable) => {
                eprintln!("SKIPPED: no Vulkan device on this machine");
                None
            }
            Err(error) => panic!("the Vulkan renderer failed to start: {error}"),
        }
    }

    #[test]
    fn a_vulkan_output_reads_its_frame_back_and_a_capture_redacts_a_secure_layer() {
        use gnoblin_render_frame::frame::{Layer, Solid};
        use gnoblin_types::Color;
        let Some(mut scan) = scan(16) else { return };
        let mut frame = OutputFrame::new();
        frame.push_damage(Rect::new(0, 0, 16, 16));
        frame.push_layer(Layer::Solid(Solid::new(
            Rect::new(0, 0, 4, 4),
            Color::from_rgba8(255, 0, 0, 255),
        )));
        let mut secret = Solid::new(Rect::new(8, 8, 4, 4), Color::from_rgba8(0, 255, 0, 255));
        secret.secure = true;
        frame.push_layer(Layer::Solid(secret));
        scan.compose(&frame, Scale::integral(1), size(16, 16), Orientation::Normal)
            .expect("a frame composes");
        assert_eq!(
            scan.damage.missed(0),
            [Rect::new(0, 0, 16, 16)],
            "a slot nobody wrote misses the whole frame"
        );

        let bounds = Rect::new(0, 0, 16, 16);
        let shown = scan
            .capture(false, bounds, Scale::integral(1), SecureTreatment::Omit)
            .expect("the frame reads back");
        assert_eq!(shown.size(), size(16, 16));
        assert_eq!(
            shown.pixel(Point::new(1, 1)),
            Some([255, 0, 0, 255]),
            "the red square is in the capture"
        );
        assert_ne!(
            shown.pixel(Point::new(9, 9)),
            Some([0, 255, 0, 255]),
            "a secure layer is not in a capture"
        );
        let real = scan.renderer().capture(true).expect("the target reads back");
        assert_eq!(
            real.pixel(Point::new(9, 9)),
            Some([0, 255, 0, 255]),
            "the output is drawn whole again after a capture, so the next flip shows the real layer"
        );
    }

    #[test]
    fn a_gbm_buffer_is_written_on_the_gpu_with_what_its_slot_missed() {
        use crate::gles::tests::{render_node, scene};
        use smithay::backend::allocator::Allocator as _;
        use smithay::backend::allocator::dmabuf::AsDmabuf as _;
        use smithay::backend::allocator::gbm::{GbmAllocator, GbmBuffer, GbmBufferFlags, GbmDevice};

        let Some((node, rdev)) = render_node() else {
            eprintln!("SKIPPED: no DRM render node on this machine");
            return;
        };
        let edge = size(16, 16);
        let mut scan = match VulkanScan::new(&mut GpuShare::on_node(Some(rdev)), edge, edge, 2) {
            Ok(scan) => scan,
            Err(error) => {
                eprintln!("SKIPPED: no Vulkan device on the render node: {error}");
                return;
            }
        };
        let modifiers = scan.scanout_modifiers(Fourcc::Xrgb8888);
        if modifiers.is_empty() {
            eprintln!("SKIPPED: the Vulkan device writes no XRGB8888 buffer as an image");
            return;
        }
        // Buffers as the DRM backend makes them: in a modifier the device writes, GBM's choice among them.
        let gbm = GbmDevice::new(node).expect("a GBM device on the render node");
        let mut allocator = GbmAllocator::new(gbm, GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT);
        let mut slots: Vec<(GbmBuffer, ScanoutBuffer)> = Vec::new();
        for _ in 0..2 {
            let buffer = allocator
                .create_buffer(16, 16, Fourcc::Xrgb8888, &modifiers)
                .expect("a GBM buffer in a modifier the device writes");
            let dmabuf = buffer.export().expect("the buffer as a dmabuf");
            let image = scan.import_scanout(&dmabuf).expect("the buffer imported as an image");
            slots.push((buffer, image));
        }
        let one = Scale::integral(1);
        let whole = Rect::new(0, 0, 16, 16);
        // Composes `frame`, writes slot `slot` on the GPU, waits for the write's fence as the kernel would, and reads
        // the buffer back through GBM's mapping (which detiles): red, green, blue per pixel, row by row.
        let draw = |scan: &mut VulkanScan, slot: usize, frame: OutputFrame| {
            scan.compose(&frame, one, edge, Orientation::Normal).expect("composed");
            let (written, fence) = scan
                .write_slot_on_gpu(slot, &slots[slot].1, Orientation::Normal)
                .expect("written on the GPU");
            let fence = fence.expect("a GPU write hands the flip a sync_file instead of waiting on the CPU");
            crate::gpu::wait_for_fence(&fence).expect("the write signals its sync_file");
            let picture: Vec<[u8; 3]> = slots[slot]
                .0
                .map(0, 0, 16, 16, |mapping| {
                    let stride = mapping.stride() as usize;
                    let memory = mapping.buffer();
                    (0..16)
                        .flat_map(|y| (0..16).map(move |x| y * stride + x * 4))
                        // XRGB8888 is blue, green, red, padding in memory.
                        .map(|at| [memory[at + 2], memory[at + 1], memory[at]])
                        .collect()
                })
                .expect("the buffer mapped for reading");
            (written, picture)
        };
        let at = |picture: &[[u8; 3]], x: usize, y: usize| picture[y * 16 + x];
        let (written, picture) = draw(&mut scan, 0, scene(whole, false, false));
        assert_eq!(written, [whole], "a buffer nobody wrote is written whole");
        assert_eq!(at(&picture, 3, 3), [0, 0, 255]);
        let (written, picture) = draw(&mut scan, 1, scene(Rect::new(2, 2, 4, 4), true, false));
        assert_eq!(written, [whole], "and so is the second slot, the first time");
        assert_eq!(at(&picture, 3, 3), [255, 0, 0]);
        assert_eq!(at(&picture, 12, 12), [0, 0, 255]);
        let (mut written, picture) = draw(&mut scan, 0, scene(Rect::new(10, 10, 3, 3), true, true));
        written.sort_by_key(|rect| (rect.y, rect.x));
        assert_eq!(
            written,
            [Rect::new(2, 2, 4, 4), Rect::new(10, 10, 3, 3)],
            "the first slot is written with the frame it sat out and this one, and nothing else"
        );
        assert_eq!(
            at(&picture, 3, 3),
            [255, 0, 0],
            "what the other slot drew reaches this one"
        );
        assert_eq!(at(&picture, 11, 11), [0, 255, 0]);
        assert_eq!(
            at(&picture, 0, 15),
            [0, 0, 255],
            "what no frame damaged keeps its pixels"
        );
    }

    #[test]
    fn an_hdr_frame_reaches_a_ten_bit_gbm_buffer_as_its_hdr10_signal_on_the_gpu() {
        use crate::gles::tests::{assert_hdr_scene, hdr_scene, render_node};
        use smithay::backend::allocator::Allocator as _;
        use smithay::backend::allocator::dmabuf::AsDmabuf as _;
        use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};

        let Some((node, rdev)) = render_node() else {
            eprintln!("SKIPPED: no DRM render node on this machine");
            return;
        };
        let gbm = GbmDevice::new(node).expect("a GBM device on the render node");
        let mut allocator = GbmAllocator::new(gbm, GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT);
        let shown = size(16, 16);
        // Upright at the mode (the frame's own signal is blitted), then supersampled twice (the shown image is averaged
        // in the working space and encoded after).
        for factor in [1, 2] {
            let composed = size(16 * factor, 16 * factor);
            let mut scan = match VulkanScan::new(&mut GpuShare::on_node(Some(rdev)), composed, shown, 2) {
                Ok(scan) => scan,
                Err(error) => {
                    eprintln!("SKIPPED: no Vulkan device on the render node: {error}");
                    return;
                }
            };
            let modifiers = scan.scanout_modifiers(Fourcc::Xrgb2101010);
            if modifiers.is_empty() {
                eprintln!("SKIPPED: the Vulkan device writes no XRGB2101010 buffer as an image");
                return;
            }
            let buffer = allocator
                .create_buffer(16, 16, Fourcc::Xrgb2101010, &modifiers)
                .expect("a ten-bit GBM buffer in a modifier the device writes");
            let dmabuf = buffer.export().expect("the buffer as a dmabuf");
            let image = scan
                .import_scanout(&dmabuf)
                .expect("the ten-bit buffer imported as an image");
            scan.compose(&hdr_scene(), Scale::integral(factor), composed, Orientation::Normal)
                .expect("an HDR frame composed");
            let (_, fence) = scan
                .write_slot_on_gpu(0, &image, Orientation::Normal)
                .expect("the signal written on the GPU");
            if let Some(fence) = fence {
                crate::gpu::wait_for_fence(&fence).expect("the write signals its sync_file");
            }
            assert_hdr_scene(&buffer, &format!("supersampled {factor}x"));
        }
    }
}
