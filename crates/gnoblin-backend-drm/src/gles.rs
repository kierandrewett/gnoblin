//! The GLES half of the scan-out path: what one output owns when `compositor.renderer = gles`.
//!
//! The output composes into the renderer's persistent target and the kernel scans out a GBM buffer imported as a GL
//! framebuffer, so every flip copies the target over the buffer it is about to show ([`Gles::scan_out`], or, for a
//! supersampled or a turned output, the target averaged down and turned the way the panel shows it on the GPU,
//! [`Gles::scan_out_downsampled`]). The copy is a GPU blit, ordered before the flip by the buffer's implicit fence.
//! Only what the slot missed is copied ([`SlotDamage`], shared with the Vulkan output), and the same rectangles go to
//! the plane as `FB_DAMAGE_CLIPS`.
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
//! 3. **A slot is shown stale, or a buffer nobody wrote is shown.** Each slot is written with every pixel a frame
//!    since its own last write repainted; a new slot and a resized target miss everything
//!    (`each_slot_is_written_with_what_it_missed`, and the rules in [`crate::slot_damage`]).

use gnoblin_backend::DmabufCopy;
use gnoblin_backend::render::renderer::{CaptureRequest, capture_redacted};
use gnoblin_render_frame::error::RenderError;
use gnoblin_render_frame::frame::{OutputFrame, SecureTreatment};
use gnoblin_render_frame::image::Image;
use gnoblin_render_gles::{Gles, ScanBuffer};
use gnoblin_types::{Orientation, Rect, Scale, Size};
use smithay::backend::allocator::dmabuf::Dmabuf;

use crate::slot_damage::SlotDamage;

/// An output's GLES renderer, what each scan-out slot missed, and the frame it last drew when that frame has a secure
/// layer.
pub(crate) struct GlesScan {
    gles: Gles,
    damage: SlotDamage,
    /// The frame last drawn, kept only when it has a secure layer, which a capture draws redacted.
    display: Option<OutputFrame>,
}

impl GlesScan {
    /// An output renderer drawing with `gles`, feeding `slots` buffers of `shown` pixels.
    pub(crate) fn new(gles: Gles, shown: Size, slots: usize) -> Self {
        Self {
            gles,
            damage: SlotDamage::new(slots, shown),
            display: None,
        }
    }

    /// The renderer, for what a client asks of the GPU and for importing the scan-out buffers.
    pub(crate) fn gles(&mut self) -> &mut Gles {
        &mut self.gles
    }

    /// The renderer, read only.
    pub(crate) fn gles_ref(&self) -> &Gles {
        &self.gles
    }

    /// Whether a GPU reset lost the renderer's context, so the output draws nothing until [`GlesScan::rebuild`].
    pub(crate) fn is_lost(&self) -> bool {
        self.gles.is_lost()
    }

    /// Replaces the renderer with `gles`, made on a new context after a GPU reset, and every slot misses everything:
    /// the new target holds no pixels, and the host draws the output whole. The caller has imported the scan-out
    /// buffers into `gles` already.
    pub(crate) fn replace(&mut self, gles: Gles) {
        self.gles = gles;
        self.damage.add_everything();
        self.display = None;
    }

    /// Gives the output a target of `composed` pixels, which holds no pixels until the next frame paints it whole.
    ///
    /// # Errors
    ///
    /// The renderer's [`RenderError`]; the target it had is kept.
    pub(crate) fn resize(&mut self, composed: Size) -> Result<(), RenderError> {
        self.gles.resize(composed)?;
        self.damage.add_everything();
        Ok(())
    }

    /// Composes `frame` into the target and writes into `buffer`, the buffer of `slot`, every pixel the slot missed,
    /// averaged down to the buffer's size when the target is `composed` pixels and the buffer `shown`, and turned the
    /// way a panel turned by `orientation` shows it. Returns the rectangles written, for the plane.
    ///
    /// # Errors
    ///
    /// The renderer's [`RenderError`]. Nothing is marked written, so the next call writes the same rectangles.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw(
        &mut self,
        slot: usize,
        buffer: &mut ScanBuffer,
        frame: &OutputFrame,
        scale: Scale,
        composed: Size,
        shown: Size,
        orientation: Orientation,
    ) -> Result<Vec<Rect>, RenderError> {
        self.compose(frame, scale, composed, orientation)?;
        let missed = self.damage.missed(slot);
        if missed.is_empty() {
            return Ok(missed);
        }
        if composed == shown && orientation == Orientation::Normal {
            self.gles.scan_out(buffer, &missed)?;
        } else {
            self.gles.scan_out_downsampled(buffer, &missed, orientation)?;
        }
        self.damage.written(slot);
        Ok(missed)
    }

    /// Composes `frame` into the target, notes the damage every slot now misses, and keeps the frame when a capture
    /// must redact it.
    fn compose(
        &mut self,
        frame: &OutputFrame,
        scale: Scale,
        composed: Size,
        orientation: Orientation,
    ) -> Result<(), RenderError> {
        self.gles.draw_for_scanout(frame, scale)?;
        self.damage.add_frame(frame, scale, composed, orientation);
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
pub(crate) mod tests {
    use super::*;
    use gnoblin_render_frame::frame::{Layer, Solid};
    use gnoblin_render_frame::geometry::frame_rect_on_panel;
    use gnoblin_types::{Color, Point};

    /// A renderer for a `edge` x `edge` output with two slots, or `None` on a machine with no GLES context, which
    /// skips loudly.
    fn scan(edge: u32) -> Option<GlesScan> {
        let size = Size::new(edge, edge);
        match Gles::new(size) {
            Ok(gles) => Some(GlesScan::new(gles, size, 2)),
            Err(error) => {
                eprintln!("SKIPPED: no GLES context on this machine: {error}");
                None
            }
        }
    }

    fn damaged(rect: Rect) -> OutputFrame {
        let mut frame = OutputFrame::new();
        frame.push_damage(rect);
        frame.push_layer(Layer::Solid(Solid::new(rect, Color::from_rgba8(0, 0, 255, 255))));
        frame
    }

    #[test]
    fn each_slot_is_written_with_what_it_missed() {
        let Some(mut scan) = scan(16) else { return };
        let one = Scale::integral(1);
        let size = Size::new(16, 16);
        scan.compose(&damaged(Rect::new(0, 0, 4, 4)), one, size, Orientation::Normal)
            .expect("composed");
        assert_eq!(
            scan.damage.missed(0),
            [Rect::new(0, 0, 16, 16)],
            "a slot nobody wrote misses everything"
        );
        scan.damage.written(0);
        scan.compose(&damaged(Rect::new(8, 8, 2, 2)), one, size, Orientation::Normal)
            .expect("composed");
        assert_eq!(
            scan.damage.missed(0),
            [Rect::new(8, 8, 2, 2)],
            "a written slot misses only the new damage"
        );
        scan.resize(Size::new(8, 8)).expect("resized");
        assert_eq!(
            scan.damage.missed(0),
            [Rect::new(0, 0, 16, 16)],
            "a new target makes every slot miss everything"
        );
    }

    /// The first DRM render node of this machine, opened, and its `dev_t`, or `None` where there is none (the box has no
    /// `/dev/dri`). A render node is never a KMS node, so a test on it cannot take DRM master or touch what the screen
    /// shows.
    pub(crate) fn render_node() -> Option<(smithay::backend::drm::DrmDeviceFd, u64)> {
        use std::os::unix::fs::MetadataExt as _;
        let mut nodes: Vec<std::path::PathBuf> = std::fs::read_dir("/dev/dri")
            .ok()?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("renderD"))
            })
            .collect();
        nodes.sort();
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(nodes.first()?)
            .ok()?;
        let rdev = file.metadata().ok()?.rdev();
        Some((
            smithay::backend::drm::DrmDeviceFd::new(smithay::utils::DeviceFd::from(std::os::fd::OwnedFd::from(file))),
            rdev,
        ))
    }

    /// The scene the GPU test draws: a blue background, with a red square once `red` and a green one once `green`, and
    /// `damage` named.
    pub(crate) fn scene(damage: Rect, red: bool, green: bool) -> OutputFrame {
        let mut frame = OutputFrame::new();
        frame.set_background(Color::from_rgba8(0, 0, 255, 255));
        frame.push_damage(damage);
        if red {
            frame.push_layer(Layer::Solid(Solid::new(
                Rect::new(2, 2, 4, 4),
                Color::from_rgba8(255, 0, 0, 255),
            )));
        }
        if green {
            frame.push_layer(Layer::Solid(Solid::new(
                Rect::new(10, 10, 3, 3),
                Color::from_rgba8(0, 255, 0, 255),
            )));
        }
        frame
    }

    #[test]
    fn a_gbm_buffer_on_a_gpu_is_written_with_what_its_slot_missed() {
        use smithay::backend::allocator::dmabuf::AsDmabuf as _;
        use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
        use smithay::backend::allocator::{Allocator as _, Fourcc, Modifier};

        let Some((node, _)) = render_node() else {
            eprintln!("SKIPPED: no DRM render node on this machine");
            return;
        };
        let gbm = GbmDevice::new(node).expect("a GBM device on the render node");
        let display = match gnoblin_render_gles::egl::gbm_display(&gbm) {
            Ok(display) => display,
            Err(error) => {
                eprintln!("SKIPPED: no EGL display on the GBM device: {error}");
                return;
            }
        };
        let size = Size::new(16, 16);
        let mut scan = GlesScan::new(
            Gles::on_display(&display, size).expect("a GLES context on the GPU"),
            size,
            2,
        );
        // Buffers as the DRM backend makes them: GBM's own layout for the driver (tiled on a real GPU).
        let mut allocator = GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT);
        let mut slots = Vec::new();
        for _ in 0..2 {
            let buffer = allocator
                .create_buffer(16, 16, Fourcc::Xrgb8888, &[Modifier::Invalid])
                .expect("a GBM buffer");
            let dmabuf = buffer.export().expect("the buffer as a dmabuf");
            let target = scan.gles.import_scanout(&dmabuf).expect("the buffer imported");
            slots.push((buffer, dmabuf, target));
        }
        let one = Scale::integral(1);
        let whole = Rect::new(0, 0, 16, 16);
        let mut draw = |scan: &mut GlesScan, slot: usize, frame: OutputFrame| {
            let written = scan
                .draw(slot, &mut slots[slot].2, &frame, one, size, size, Orientation::Normal)
                .expect("drawn");
            let picture = scan.gles.read_dmabuf(&slots[slot].1).expect("the buffer read back");
            (written, picture)
        };
        let rgb = |picture: &Image, x: i32, y: i32| {
            let [r, g, b, _] = picture.colour_at(x, y).expect("a pixel");
            [r, g, b]
        };
        let (written, picture) = draw(&mut scan, 0, scene(whole, false, false));
        assert_eq!(written, [whole], "a buffer nobody wrote is written whole");
        assert_eq!(rgb(&picture, 3, 3), [0, 0, 255]);
        let (written, picture) = draw(&mut scan, 1, scene(Rect::new(2, 2, 4, 4), true, false));
        assert_eq!(written, [whole], "and so is the second slot, the first time");
        assert_eq!(rgb(&picture, 3, 3), [255, 0, 0]);
        assert_eq!(rgb(&picture, 12, 12), [0, 0, 255]);
        let (mut written, picture) = draw(&mut scan, 0, scene(Rect::new(10, 10, 3, 3), true, true));
        written.sort_by_key(|rect| (rect.y, rect.x));
        assert_eq!(
            written,
            [Rect::new(2, 2, 4, 4), Rect::new(10, 10, 3, 3)],
            "the first slot is written with the frame it sat out and this one, and nothing else"
        );
        assert_eq!(
            rgb(&picture, 3, 3),
            [255, 0, 0],
            "what the other slot drew reaches this one"
        );
        assert_eq!(rgb(&picture, 11, 11), [0, 255, 0]);
        assert_eq!(rgb(&picture, 0, 15), [0, 0, 255]);
    }

    /// The levels the ten-bit scan-out tests drive their output at.
    pub(crate) const HDR: gnoblin_render_frame::colour::HdrLevels = gnoblin_render_frame::colour::HdrLevels {
        sdr_white: 203,
        min: 500,
        peak: 1000,
    };

    /// The ten-bit code PQ gives `nits`, which an HDR10 buffer holds for a pixel that bright.
    pub(crate) fn pq_code(nits: f64) -> u16 {
        use gnoblin_render_frame::colour::{PQ_PEAK, TransferFunction};
        (TransferFunction::St2084Pq.encode(nits / PQ_PEAK) * 1023.0).round() as u16
    }

    /// Red, green and blue of pixel `(x, y)` of a ten-bit (`XRGB2101010` or `ARGB2101010`) GBM buffer of `width` pixels
    /// across, read through GBM's mapping (which detiles): each little-endian word is blue in bits 0-9, green in 10-19
    /// and red in 20-29.
    pub(crate) fn ten_bit_at(
        buffer: &smithay::backend::allocator::gbm::GbmBuffer,
        width: u32,
        height: u32,
        (x, y): (usize, usize),
    ) -> [u16; 3] {
        buffer
            .map(0, 0, width, height, |mapping| {
                let at = y * mapping.stride() as usize + x * 4;
                let memory = mapping.buffer();
                let word = u32::from_le_bytes([memory[at], memory[at + 1], memory[at + 2], memory[at + 3]]);
                [(word >> 20) & 0x3FF, (word >> 10) & 0x3FF, word & 0x3FF].map(|code| code as u16)
            })
            .expect("the ten-bit buffer mapped for reading")
    }

    /// Asserts that every channel of `got` is within 2 of `want`.
    pub(crate) fn assert_codes(got: [u16; 3], want: [u16; 3], what: &str) {
        assert!(
            got.iter().zip(want).all(|(got, want)| got.abs_diff(want) <= 2),
            "{what}: got {got:?}, want {want:?}"
        );
    }

    /// An HDR frame of a 16x16 output: SDR white, with a black square at the bottom right.
    pub(crate) fn hdr_scene() -> OutputFrame {
        let mut frame = OutputFrame::new();
        frame.set_background(Color::WHITE);
        frame.push_damage(Rect::new(0, 0, 16, 16));
        frame.push_layer(Layer::Solid(Solid::new(
            Rect::new(8, 8, 8, 8),
            Color::from_rgba8(0, 0, 0, 255),
        )));
        frame.set_hdr(Some(HDR));
        frame
    }

    /// Asserts that `buffer` (16x16, ten bits) holds [`hdr_scene`]'s HDR10 signal: SDR white at PQ's code for 203
    /// cd/m², the square near PQ's black.
    pub(crate) fn assert_hdr_scene(buffer: &smithay::backend::allocator::gbm::GbmBuffer, what: &str) {
        assert_codes(
            ten_bit_at(buffer, 16, 16, (2, 2)),
            [pq_code(203.0); 3],
            &format!("SDR white at 203 cd/m², {what}"),
        );
        let black = ten_bit_at(buffer, 16, 16, (12, 12));
        assert!(
            black.iter().all(|code| *code < 100),
            "black stays black, {what}: {black:?}"
        );
    }

    #[test]
    fn an_hdr_frame_reaches_a_ten_bit_gbm_buffer_as_its_hdr10_signal() {
        use smithay::backend::allocator::dmabuf::AsDmabuf as _;
        use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
        use smithay::backend::allocator::{Allocator as _, Fourcc, Modifier};

        let Some((node, _)) = render_node() else {
            eprintln!("SKIPPED: no DRM render node on this machine");
            return;
        };
        let gbm = GbmDevice::new(node).expect("a GBM device on the render node");
        let display = match gnoblin_render_gles::egl::gbm_display(&gbm) {
            Ok(display) => display,
            Err(error) => {
                eprintln!("SKIPPED: no EGL display on the GBM device: {error}");
                return;
            }
        };
        let shown = Size::new(16, 16);
        // An ARGB2101010 buffer, what a GLES output scans out in HDR10, in a modifier EGL renders to: a buffer of an
        // implicit one (`Invalid`) is imported as an external texture, which no framebuffer takes. A plane lists explicit
        // modifiers, as these are.
        let modifiers: Vec<Modifier> = display
            .dmabuf_render_formats()
            .iter()
            .filter(|format| format.code == Fourcc::Argb2101010 && format.modifier != Modifier::Invalid)
            .map(|format| format.modifier)
            .collect();
        if modifiers.is_empty() {
            eprintln!("SKIPPED: EGL renders to no ARGB2101010 buffer of an explicit modifier");
            return;
        }
        let mut allocator = GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT);
        // Upright at the mode, then supersampled twice, which averages the working space before it is encoded.
        for factor in [1, 2] {
            let composed = Size::new(16 * factor, 16 * factor);
            let mut scan = GlesScan::new(
                Gles::on_display(&display, composed).expect("a GLES context on the GPU"),
                shown,
                2,
            );
            let buffer = allocator
                .create_buffer(16, 16, Fourcc::Argb2101010, &modifiers)
                .expect("a ten-bit GBM buffer");
            let dmabuf = buffer.export().expect("the buffer as a dmabuf");
            let mut target = scan.gles.import_scanout(&dmabuf).expect("the ten-bit buffer imported");
            scan.draw(
                0,
                &mut target,
                &hdr_scene(),
                Scale::integral(factor),
                composed,
                shown,
                Orientation::Normal,
            )
            .expect("an HDR frame drawn into the ten-bit buffer");
            assert_hdr_scene(&buffer, &format!("supersampled {factor}x"));
        }
    }

    #[test]
    fn a_reset_marks_the_output_lost_until_its_renderer_is_replaced() {
        let Some(mut scan) = scan(16) else { return };
        let one = Scale::integral(1);
        let size = Size::new(16, 16);
        scan.compose(&damaged(Rect::new(0, 0, 4, 4)), one, size, Orientation::Normal)
            .expect("composed");
        assert!(!scan.is_lost());
        scan.gles.pretend_reset();
        assert_eq!(
            scan.compose(&damaged(Rect::new(8, 8, 2, 2)), one, size, Orientation::Normal),
            Err(RenderError::Lost)
        );
        assert!(
            scan.is_lost(),
            "the output draws nothing until its renderer is made again"
        );
        scan.damage.written(0);
        scan.replace(Gles::new(size).expect("a new context"));
        assert!(!scan.is_lost());
        assert_eq!(
            scan.damage.missed(0),
            [Rect::new(0, 0, 16, 16)],
            "the new target holds nothing, so every slot misses everything"
        );
    }

    #[test]
    fn a_gbm_buffer_is_written_whole_by_the_context_made_after_a_reset() {
        use smithay::backend::allocator::dmabuf::AsDmabuf as _;
        use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
        use smithay::backend::allocator::{Allocator as _, Fourcc, Modifier};

        let Some((node, _)) = render_node() else {
            eprintln!("SKIPPED: no DRM render node on this machine");
            return;
        };
        let gbm = GbmDevice::new(node).expect("a GBM device on the render node");
        let display = match gnoblin_render_gles::egl::gbm_display(&gbm) {
            Ok(display) => display,
            Err(error) => {
                eprintln!("SKIPPED: no EGL display on the GBM device: {error}");
                return;
            }
        };
        let size = Size::new(16, 16);
        let mut scan = GlesScan::new(
            Gles::on_display(&display, size).expect("a GLES context on the GPU"),
            size,
            1,
        );
        println!(
            "{}: the context reports resets: {}",
            scan.gles.driver(),
            scan.gles.reports_resets()
        );
        let mut allocator = GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT);
        let buffer = allocator
            .create_buffer(16, 16, Fourcc::Xrgb8888, &[Modifier::Invalid])
            .expect("a GBM buffer");
        let dmabuf = buffer.export().expect("the buffer as a dmabuf");
        let mut target = scan.gles.import_scanout(&dmabuf).expect("the buffer imported");
        let one = Scale::integral(1);
        let whole = Rect::new(0, 0, 16, 16);
        scan.draw(
            0,
            &mut target,
            &scene(whole, true, false),
            one,
            size,
            size,
            Orientation::Normal,
        )
        .expect("drawn before the reset");

        scan.gles.pretend_reset();
        assert_eq!(
            scan.draw(
                0,
                &mut target,
                &scene(Rect::new(10, 10, 3, 3), true, true),
                one,
                size,
                size,
                Orientation::Normal
            ),
            Err(RenderError::Lost)
        );
        assert!(scan.is_lost());

        // What `Buffers::rebuild` does: a new context on the same display imports the buffer the CRTC would still be
        // showing, then replaces the lost one.
        let mut fresh = Gles::on_display(&display, size).expect("a new GLES context after the reset");
        let mut target = fresh.import_scanout(&dmabuf).expect("the same buffer imported into it");
        scan.replace(fresh);
        let written = scan
            .draw(
                0,
                &mut target,
                &scene(Rect::new(10, 10, 3, 3), true, true),
                one,
                size,
                size,
                Orientation::Normal,
            )
            .expect("drawn by the new context");
        assert_eq!(
            written,
            [whole],
            "the first frame after the reset writes the whole buffer"
        );
        let picture = scan.gles.read_dmabuf(&dmabuf).expect("the buffer read back");
        let rgb = |x: i32, y: i32| {
            let [r, g, b, _] = picture.colour_at(x, y).expect("a pixel");
            [r, g, b]
        };
        assert_eq!(rgb(3, 3), [255, 0, 0]);
        assert_eq!(rgb(11, 11), [0, 255, 0]);
        assert_eq!(rgb(0, 15), [0, 0, 255]);
    }

    #[test]
    fn a_turned_output_is_turned_into_a_gbm_buffer_on_a_gpu() {
        use smithay::backend::allocator::dmabuf::AsDmabuf as _;
        use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
        use smithay::backend::allocator::{Allocator as _, Fourcc, Modifier};

        let Some((node, _)) = render_node() else {
            eprintln!("SKIPPED: no DRM render node on this machine");
            return;
        };
        let gbm = GbmDevice::new(node).expect("a GBM device on the render node");
        let display = match gnoblin_render_gles::egl::gbm_display(&gbm) {
            Ok(display) => display,
            Err(error) => {
                eprintln!("SKIPPED: no EGL display on the GBM device: {error}");
                return;
            }
        };
        // A 16x8 panel turned a quarter: the frame is composed upright at 8x16, and its top-right corner is the panel's
        // top-left (`frame_rect_on_panel`).
        let (panel, upright) = (Size::new(16, 8), Size::new(8, 16));
        let mut scan = GlesScan::new(
            Gles::on_display(&display, upright).expect("a GLES context on the GPU"),
            panel,
            1,
        );
        let mut allocator = GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT);
        let buffer = allocator
            .create_buffer(16, 8, Fourcc::Xrgb8888, &[Modifier::Invalid])
            .expect("a GBM buffer");
        let dmabuf = buffer.export().expect("the buffer as a dmabuf");
        let mut target = scan.gles.import_scanout(&dmabuf).expect("the buffer imported");
        let mut frame = OutputFrame::new();
        frame.set_background(Color::from_rgba8(0, 0, 255, 255));
        frame.push_damage(Rect::new(0, 0, 8, 16));
        frame.push_layer(Layer::Solid(Solid::new(
            Rect::new(6, 0, 2, 4),
            Color::from_rgba8(255, 0, 0, 255),
        )));
        let written = scan
            .draw(
                0,
                &mut target,
                &frame,
                Scale::integral(1),
                upright,
                panel,
                Orientation::Rotate90,
            )
            .expect("drawn");
        assert_eq!(
            written,
            [Rect::new(0, 0, 16, 8)],
            "a buffer nobody wrote is written whole"
        );
        let picture = scan.gles.read_dmabuf(&dmabuf).expect("the buffer read back");
        let rgb = |x: i32, y: i32| {
            let [r, g, b, _] = picture.colour_at(x, y).expect("a pixel");
            [r, g, b]
        };
        let red = frame_rect_on_panel(Orientation::Rotate90, Rect::new(6, 0, 2, 4), upright);
        assert_eq!(
            red,
            Rect::new(0, 0, 4, 2),
            "the frame's top-right is the panel's top-left"
        );
        assert_eq!(rgb(0, 0), [255, 0, 0]);
        assert_eq!(rgb(3, 1), [255, 0, 0]);
        assert_eq!(rgb(4, 0), [0, 0, 255]);
        assert_eq!(rgb(0, 2), [0, 0, 255]);
        assert_eq!(rgb(15, 7), [0, 0, 255]);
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
        scan.compose(&frame, Scale::integral(1), Size::new(16, 16), Orientation::Normal)
            .expect("a frame composes");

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
        scan.compose(&frame, Scale::integral(1), Size::new(8, 8), Orientation::Normal)
            .expect("a frame composes");
        let draws = scan.gles_ref().draws();
        let shown = scan
            .capture(true, Rect::new(0, 0, 8, 8), Scale::integral(1), SecureTreatment::Omit)
            .expect("the frame reads back");
        assert_eq!(shown.pixel(Point::new(4, 4)), Some([0, 0, 255, 255]));
        assert_eq!(scan.gles_ref().draws(), draws, "a plain capture draws nothing");
    }
}
