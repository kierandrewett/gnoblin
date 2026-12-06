//! Copies between the renderer and a client's dmabuf: the frame into a buffer a capture client gave (or a nested session's
//! buffer for its host), an image into one, and a buffer out as an image.
//!
//! The frame goes into a buffer on the GPU when the device writes its format and modifier ([`Vulkan::writes_on_gpu`]):
//! a blit from the target, and for a copy without the cursor a second blit of the pixels it covers (saved before it was
//! drawn) over it, handed on with a fence (`scanout.rs`). Everything else is the linear path of `dmabuf.rs`: the
//! buffer is mapped, bracketed with the kernel's sync ioctl and its rows are copied in the byte order of its format. A
//! buffer that is neither is refused with [`RenderError::Unsupported`] before anything is read or written, so a capture
//! client is told, and the compositor falls back to shared memory. Capture is offered [`Vulkan::capture_formats`] for
//! that reason; clients' buffers to draw may be more ([`Vulkan::dmabuf_formats`]): a device that imports dmabufs as
//! images takes any tiling it samples, and NV12 and P010.
//!
//! # Failure modes
//!
//! 1. **A frame is copied before it is drawn.** [`Vulkan::capture`] waits for every frame submitted before it, so the copy is
//!    of what the output shows: `tests::a_frame_copied_into_a_dmabuf_reads_back_equal`.
//! 2. **A refused buffer is half written.** The buffer is checked first and written only when the whole frame fits.

use gnoblin_render_frame::error::RenderError;
use gnoblin_render_frame::image::Image;
use gnoblin_types::{Point, Rect};
use smithay::backend::allocator::Buffer as _;
use smithay::backend::allocator::Format;
use smithay::backend::allocator::dmabuf::Dmabuf;

use super::Vulkan;
use super::dmabuf::{DmabufError, read_image, write_image, write_region};
use super::formats::linear_formats;
use crate::log;

/// The error a refused or unmappable dmabuf becomes for the caller, and the reason in the log.
fn refused(error: &DmabufError) -> RenderError {
    log::warn!(area = "render", %error, "a dmabuf could not be used by the Vulkan renderer");
    match error {
        DmabufError::Map(_) | DmabufError::Plane(_) => RenderError::Failed,
        _ => RenderError::Unsupported,
    }
}

impl Vulkan {
    /// The format and modifier pairs a client's buffer may have to be drawn ([`crate::VulkanDevice::dmabuf_formats`]).
    #[must_use]
    pub fn dmabuf_formats(&self) -> Vec<Format> {
        self.device.dmabuf_formats()
    }

    /// The format and modifier pairs a capture may be written to: the linear packed ones, on every device.
    #[must_use]
    pub fn capture_formats(&self) -> Vec<Format> {
        linear_formats()
    }

    /// The format and modifier pairs the frame, cursor included, can be copied into
    /// ([`Vulkan::copy_frame_region_into_dmabuf`] with the cursor): those the device writes on the GPU, then the linear
    /// packed ones it writes through a mapping. A nested session allocates its host's buffers in these.
    #[must_use]
    pub fn frame_copy_formats(&self) -> Vec<Format> {
        let mut formats: Vec<Format> = self
            .device
            .importer
            .borrow()
            .as_ref()
            .map_or_else(Vec::new, |importer| importer.written_formats());
        for format in linear_formats() {
            if !formats.contains(&format) {
                formats.push(format);
            }
        }
        formats
    }

    /// Whether the frame is copied into `dmabuf` on the GPU rather than through a mapping: the device writes its format and
    /// modifier, and the output is SDR (an HDR target is in the working space, which only a scan-out's signal is encoded
    /// from). A copy without the cursor goes on the GPU too: the pixels under it are blitted back from what was saved.
    fn writes_on_gpu(&self, dmabuf: &Dmabuf) -> bool {
        self.hdr.is_none()
            && self
                .device
                .importer
                .borrow()
                .as_ref()
                .is_some_and(|importer| importer.writes(dmabuf.format()))
    }

    /// Whether a client's `dmabuf` can be drawn: imported as images by a device that imports its format and modifier, or
    /// a single linear plane in an offered format. Nothing is read; a refused buffer is reported here so the client's
    /// `create` fails and no layer of it is ever skipped silently.
    ///
    /// # Errors
    ///
    /// [`RenderError::Unsupported`] for a buffer the renderer does not offer or the driver does not import.
    pub fn import_dmabuf(&self, dmabuf: &Dmabuf) -> Result<(), RenderError> {
        let importer = self.device.importer.borrow();
        if let Some(importer) = importer.as_ref()
            && importer.takes(dmabuf)
        {
            match importer.check(dmabuf) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    log::warn!(area = "render", %error, format = ?dmabuf.format(), "a dmabuf could not be imported by the Vulkan renderer");
                    // A linear packed buffer the driver refuses is left to the linear path, which is asked below.
                    if importer.takes(dmabuf) {
                        return Err(RenderError::Unsupported);
                    }
                }
            }
        }
        super::dmabuf::linear(dmabuf)
            .map(|_| ())
            .map_err(|error| refused(&error))
    }

    /// The `dev_t` of the DRM render node of the device this output draws on, when it has one.
    #[must_use]
    pub fn render_node(&self) -> Option<u64> {
        self.device.render_node()
    }

    /// Draws what the output shows, with the cursor when `with_cursor`, into `dmabuf`. A buffer written on the GPU
    /// ([`Vulkan::writes_on_gpu`]) carries the write's fence when the call returns, which its reader waits for; a linear
    /// one has been written.
    ///
    /// # Errors
    ///
    /// [`RenderError::Unsupported`] for a buffer the device neither writes nor is linear, single-plane and in an offered
    /// format, and the errors of [`Vulkan::capture`].
    pub fn copy_frame_into_dmabuf(&mut self, dmabuf: &Dmabuf, with_cursor: bool) -> Result<(), RenderError> {
        if self.writes_on_gpu(dmabuf) {
            let size = dmabuf.size();
            let whole = Rect::new(0, 0, size.w.max(0).unsigned_abs(), size.h.max(0).unsigned_abs());
            return self.copy_frame_on_gpu(dmabuf, whole, Point::ZERO, with_cursor);
        }
        super::dmabuf::linear(dmabuf).map_err(|error| refused(&error))?;
        let image = self.capture(with_cursor)?;
        write_image(dmabuf, &image).map_err(|error| refused(&error))
    }

    /// Writes `image` into `dmabuf`, which `with_device` renderers share.
    ///
    /// # Errors
    ///
    /// [`RenderError::Unsupported`] for a buffer the renderer does not offer.
    pub fn copy_image_into_dmabuf(&self, image: &Image, dmabuf: &Dmabuf) -> Result<(), RenderError> {
        write_image(dmabuf, image).map_err(|error| refused(&error))
    }

    /// [`Vulkan::copy_frame_into_dmabuf`] for the `region` of the buffer that is read from the output at `from`: buffer pixel
    /// `(x, y)` is output pixel `(from.x + x, from.y + y)`, and what does not fit either is not written.
    ///
    /// # Errors
    ///
    /// As [`Vulkan::copy_frame_into_dmabuf`].
    pub fn copy_frame_region_into_dmabuf(
        &mut self,
        dmabuf: &Dmabuf,
        region: Rect,
        from: Point,
        with_cursor: bool,
    ) -> Result<(), RenderError> {
        if self.writes_on_gpu(dmabuf) {
            return self.copy_frame_on_gpu(dmabuf, region, from, with_cursor);
        }
        super::dmabuf::linear(dmabuf).map_err(|error| refused(&error))?;
        let image = self.capture(with_cursor)?;
        write_region(dmabuf, &image, region, from).map_err(|error| refused(&error))
    }

    /// [`Vulkan::copy_image_into_dmabuf`] for the `region` of the buffer, read from `image` at `from`.
    ///
    /// # Errors
    ///
    /// As [`Vulkan::copy_image_into_dmabuf`].
    pub fn copy_image_region_into_dmabuf(
        &self,
        image: &Image,
        dmabuf: &Dmabuf,
        region: Rect,
        from: Point,
    ) -> Result<(), RenderError> {
        write_region(dmabuf, image, region, from).map_err(|error| refused(&error))
    }

    /// Reads a client's `dmabuf` as an [`Image`], waiting for whoever is writing it.
    ///
    /// # Errors
    ///
    /// [`RenderError::Unsupported`] for a buffer the renderer does not offer.
    pub fn read_dmabuf(&self, dmabuf: &Dmabuf) -> Result<Image, RenderError> {
        read_image(dmabuf).map_err(|error| refused(&error))
    }
}
