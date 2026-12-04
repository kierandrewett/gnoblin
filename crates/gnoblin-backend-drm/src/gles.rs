//! The GLES half of the scan-out path: what one output owns when `compositor.renderer = gles`.
//!
//! The output composes into the renderer's persistent target and the kernel scans out a GBM buffer imported as a GL
//! framebuffer, so every flip copies the target over the buffer it is about to show ([`Gles::scan_out`], or the
//! average of a supersampled target, [`Gles::scan_out_downsampled`]). The copy is a GPU blit, ordered before the flip by
//! the buffer's implicit fence.
//!
//! The target is the composed frame before the copy, so it can be read back: a screenshot or a screen cast of the
//! output reads the target, exactly as it does on a Vulkan output and on the headless and nested backends.
//!
//! # Failure modes first
//!
//! 1. **A capture shows a secure window, or leaves the output showing the redaction.** The frame last drawn is kept
//!    when it has a secure layer; a capture draws it redacted, reads, and draws it whole again
//!    (`gnoblin_backend`'s `capture_redacted`, shared by every backend):
//!    `a_gles_output_reads_its_frame_back_and_a_capture_redacts_a_secure_layer`.
//! 2. **A capture reads a target nobody has painted.** A new target is painted whole by its first frame
//!    ([`Gles::draw_for_scanout`]), and a capture before any frame reads the cleared target, never another output's.

use gnoblin_backend::DmabufCopy;
use gnoblin_backend::render::renderer::{CaptureRequest, capture_redacted};
use gnoblin_render_frame::error::RenderError;
use gnoblin_render_frame::frame::{OutputFrame, SecureTreatment};
use gnoblin_render_frame::image::Image;
use gnoblin_render_gles::{Gles, ScanBuffer};
use gnoblin_types::{Rect, Scale, Size};
use smithay::backend::allocator::dmabuf::Dmabuf;

/// An output's GLES renderer, and the frame it last drew when that frame has a secure layer.
pub(crate) struct GlesScan {
    gles: Gles,
    /// The frame last drawn, kept only when it has a secure layer, which a capture draws redacted.
    display: Option<OutputFrame>,
}

impl GlesScan {
    /// An output renderer drawing with `gles`.
    pub(crate) fn new(gles: Gles) -> Self {
        Self { gles, display: None }
    }

    /// The renderer, for what a client asks of the GPU and for importing the scan-out buffers.
    pub(crate) fn gles(&mut self) -> &mut Gles {
        &mut self.gles
    }

    /// The renderer, read only.
    pub(crate) fn gles_ref(&self) -> &Gles {
        &self.gles
    }

    /// Gives the output a target of `composed` pixels, which holds no pixels until the next frame paints it whole.
    ///
    /// # Errors
    ///
    /// The renderer's [`RenderError`]; the target it had is kept.
    pub(crate) fn resize(&mut self, composed: Size) -> Result<(), RenderError> {
        self.gles.resize(composed)
    }

    /// Composes `frame` into the target and copies the target over `buffer`, averaged down to the buffer's size when
    /// `averaged`.
    ///
    /// # Errors
    ///
    /// The renderer's [`RenderError`].
    pub(crate) fn draw(
        &mut self,
        buffer: &mut ScanBuffer,
        frame: &OutputFrame,
        scale: Scale,
        shown: Size,
        averaged: bool,
    ) -> Result<(), RenderError> {
        self.compose(frame, scale)?;
        let whole = [Rect::new(0, 0, shown.width, shown.height)];
        if averaged {
            self.gles.scan_out_downsampled(buffer, &whole)
        } else {
            self.gles.scan_out(buffer, &whole)
        }
    }

    /// Composes `frame` into the target and keeps it when a capture must redact it.
    fn compose(&mut self, frame: &OutputFrame, scale: Scale) -> Result<(), RenderError> {
        self.gles.draw_for_scanout(frame, scale)?;
        self.display = frame.has_secure().then(|| frame.clone());
        Ok(())
    }

    /// The target read back, with the cursor composed in when `with_cursor`, and each secure layer of the frame last
    /// drawn replaced as `treatment` says. `bounds` is the output's extent in logical pixels.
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
        let request = CaptureRequest {
            display: self.display.as_ref(),
            bounds,
            scale,
            with_cursor,
            treatment,
        };
        capture_redacted(&mut self.gles, request, Gles::draw, |gles, cursor| gles.capture(cursor))
    }

    /// Writes the frame last drawn into a client's buffer, with the cursor composed in when `with_cursor` and each
    /// secure layer replaced as `treatment` says.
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
        let request = CaptureRequest {
            display: self.display.as_ref(),
            bounds,
            scale,
            with_cursor,
            treatment,
        };
        capture_redacted(&mut self.gles, request, Gles::draw, |gles, cursor| {
            gles.copy_frame_into_dmabuf(dmabuf, copy.region, copy.from, cursor)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gnoblin_render_frame::frame::{Layer, Solid};
    use gnoblin_types::{Color, Point};

    /// A renderer for a `edge` x `edge` output, or `None` on a machine with no GLES context, which skips loudly.
    fn scan(edge: u32) -> Option<GlesScan> {
        match Gles::new(Size::new(edge, edge)) {
            Ok(gles) => Some(GlesScan::new(gles)),
            Err(error) => {
                eprintln!("SKIPPED: no GLES context on this machine: {error}");
                None
            }
        }
    }

    #[test]
    fn a_gles_output_reads_its_frame_back_and_a_capture_redacts_a_secure_layer() {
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
        scan.compose(&frame, Scale::integral(1)).expect("a frame composes");

        let bounds = Rect::new(0, 0, 16, 16);
        let shown = scan
            .capture(false, bounds, Scale::integral(1), SecureTreatment::Omit)
            .expect("the frame reads back");
        assert_eq!(shown.size(), Size::new(16, 16));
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
        let real = scan.gles().capture(true).expect("the target reads back");
        assert_eq!(
            real.pixel(Point::new(9, 9)),
            Some([0, 255, 0, 255]),
            "the output is drawn whole again after a capture, so the next flip shows the real layer"
        );
    }

    #[test]
    fn a_frame_with_no_secure_layer_is_read_as_drawn_and_not_drawn_again() {
        let Some(mut scan) = scan(8) else { return };
        let mut frame = OutputFrame::new();
        frame.push_damage(Rect::new(0, 0, 8, 8));
        frame.push_layer(Layer::Solid(Solid::new(
            Rect::new(0, 0, 8, 8),
            Color::from_rgba8(0, 0, 255, 255),
        )));
        scan.compose(&frame, Scale::integral(1)).expect("a frame composes");
        let draws = scan.gles_ref().draws();
        let shown = scan
            .capture(true, Rect::new(0, 0, 8, 8), Scale::integral(1), SecureTreatment::Omit)
            .expect("the frame reads back");
        assert_eq!(shown.pixel(Point::new(4, 4)), Some([0, 0, 255, 255]));
        assert_eq!(scan.gles_ref().draws(), draws, "a plain capture draws nothing");
    }
}
