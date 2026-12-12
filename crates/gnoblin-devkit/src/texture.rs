//! The GL texture an output's frames are drawn from.
//!
//! A frame in memory is the session's RGBA bytes. They go to the GPU as they are, with one `glTexSubImage2D`; the
//! texture reads alpha as opaque, as a monitor shows a frame. egui draws the texture as a native one ([`eframe::Frame`]
//! registers it with its painter): egui's own textures take `Color32` pixels, which cost a conversion of every pixel on
//! the window's thread.
//!
//! GL calls are `unsafe` in `glow`, so this module alone allows `unsafe_code` (the crate denies it). Every call runs on
//! the window's thread, inside eframe's `ui` call for the root window, where eframe has made its GL context current;
//! the texture is never touched from another thread.
//!
//! A frame in a GPU buffer (a dmabuf the session drew into) is not uploaded: it is imported through EGL ([`crate::egl`])
//! as a texture of its own and copied into the output's texture on the GPU with one `glBlitFramebuffer`. The copy is
//! submitted (`glFlush`) before the window answers the frame, so the session's next frame into the buffer waits for the
//! copy (implicit sync), and the output's texture never shows a buffer being redrawn.
//!
//! The session draws each output's frames into one buffer for as long as the output keeps its size, and sends a new
//! descriptor of it with every frame. The import, its texture and the copy's framebuffers are kept for that buffer
//! ([`BufferKey`] tells it from another), so a frame costs a rebind of the image (which tells GL the session drew into
//! it) and the copy, not a new import, texture and framebuffers each time.
#![allow(unsafe_code)]

use std::borrow::Cow;
use std::io;
use std::sync::Arc;

use eframe::egui;
use eframe::glow::{self, HasContext as _, PixelUnpackData};
use gnoblin_devkit::display::{GpuFrame, MemoryFrame};

use crate::egl::{Egl, Image};

/// Where the texture's red, green, blue and alpha are read from: the colours as they are, and an opaque alpha.
const SWIZZLE: [u32; 4] = [glow::RED, glow::GREEN, glow::BLUE, glow::ONE];

/// One output's texture: made once and kept while the devkit runs, so a session that restarts (a renderer switch) shows
/// the old picture until its first frame replaces it, and nothing is registered with egui's painter again.
pub struct OutputTexture {
    gl: Arc<glow::Context>,
    texture: glow::Texture,
    id: egui::TextureId,
    /// The size the texture was allocated at.
    shape: Option<(u32, u32)>,
    /// The GPU buffer the last GPU frame came in, imported.
    imported: Option<Imported>,
    /// The copy's framebuffers: the imported buffer is read through the first, the texture drawn through the second.
    framebuffers: Option<(glow::Framebuffer, glow::Framebuffer)>,
}

/// What tells one of the session's GPU buffers from another: the dmabuf's inode (the kernel gives each dmabuf an inode
/// of its own, which every descriptor of it shares) and the layout it is imported with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferKey {
    device: u64,
    inode: u64,
    width: u32,
    height: u32,
    stride: u32,
    offset: u32,
    modifier: u64,
    fourcc: u32,
}

impl BufferKey {
    /// The buffer `frame` came in.
    ///
    /// # Errors
    ///
    /// When its descriptor cannot be looked at (`fstat`).
    pub fn of(frame: &GpuFrame) -> io::Result<Self> {
        let stat = rustix::fs::fstat(&frame.fd)?;
        Ok(Self {
            device: stat.st_dev,
            inode: stat.st_ino,
            width: frame.width,
            height: frame.height,
            stride: frame.stride,
            offset: frame.offset,
            modifier: frame.modifier,
            fourcc: frame.fourcc,
        })
    }
}

/// A GPU buffer the window imported, and the texture made of it.
struct Imported {
    buffer: BufferKey,
    image: Image,
    texture: glow::Texture,
}

impl OutputTexture {
    /// Makes a texture on the window's GL context and registers it with egui's painter.
    ///
    /// # Errors
    ///
    /// When the window draws without a GL context or the driver makes no texture.
    pub fn new(frame: &mut eframe::Frame) -> Result<Self, String> {
        let gl = Arc::clone(frame.gl().ok_or("the window draws without an OpenGL context")?);
        // SAFETY: eframe calls `ui` with the root window's GL context current on this thread, which is the only
        // thread that touches the context. The texture is bound, set up and unbound here.
        let texture = unsafe {
            let texture = gl
                .create_texture()
                .map_err(|error| format!("a texture could not be made: {error}"))?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
            let [red, green, blue, alpha] = SWIZZLE;
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_SWIZZLE_R, red as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_SWIZZLE_G, green as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_SWIZZLE_B, blue as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_SWIZZLE_A, alpha as i32);
            gl.bind_texture(glow::TEXTURE_2D, None);
            texture
        };
        let id = frame.register_native_glow_texture(texture);
        Ok(Self {
            gl,
            texture,
            id,
            shape: None,
            imported: None,
            framebuffers: None,
        })
    }

    /// The id egui paints the texture by.
    pub fn id(&self) -> egui::TextureId {
        self.id
    }

    /// Allocates the bound texture at `width` by `height` when it has another size.
    ///
    /// # Safety
    ///
    /// The texture is bound to `GL_TEXTURE_2D` on the current context.
    unsafe fn shape(&mut self, width: u32, height: u32) {
        if self.shape == Some((width, height)) {
            return;
        }
        let (Ok(side_x), Ok(side_y)) = (i32::try_from(width), i32::try_from(height)) else {
            return;
        };
        // SAFETY: as the caller promises.
        unsafe {
            self.gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                side_x,
                side_y,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                PixelUnpackData::Slice(None),
            );
        }
        self.shape = Some((width, height));
    }

    /// Uploads `frame`. A frame of another size allocates the texture again. A frame whose bytes do not cover its rows is
    /// skipped, and the texture keeps the picture before it.
    pub fn upload(&mut self, frame: &MemoryFrame) {
        let Some(rows) = unpack(frame.width, frame.height, frame.stride, &frame.data) else {
            return;
        };
        let (Ok(width), Ok(height)) = (i32::try_from(frame.width), i32::try_from(frame.height)) else {
            return;
        };
        // SAFETY: as in `new`; `rows.bytes` holds `height` rows of `rows.length` pixels (`unpack` checks it), which is
        // all `glTexSubImage2D` reads with that row length.
        unsafe {
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
            self.shape(frame.width, frame.height);
            let gl = &self.gl;
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, rows.length);
            gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                0,
                0,
                width,
                height,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                PixelUnpackData::Slice(Some(rows.bytes.as_ref())),
            );
            // egui's painter uploads its own textures with the default row length.
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
    }

    /// Copies `frame`, a GPU buffer, into the texture on the GPU, and submits the copy before it returns. The buffer is
    /// imported through `egl` when it is not the one the last GPU frame came in, and kept for the frames after it. A
    /// frame of another size allocates the texture again.
    ///
    /// # Errors
    ///
    /// When the buffer's descriptor cannot be looked at, the driver does not import the buffer, or GL makes no texture
    /// or framebuffer for the copy. The texture keeps the picture before it.
    pub fn import(&mut self, egl: &Egl, frame: &GpuFrame) -> Result<(), String> {
        let (Ok(width), Ok(height)) = (i32::try_from(frame.width), i32::try_from(frame.height)) else {
            return Err("the frame's size does not fit GL".to_owned());
        };
        let buffer =
            BufferKey::of(frame).map_err(|error| format!("the frame's buffer cannot be looked at: {error}"))?;
        // SAFETY: as in `new`. The imported texture is made here and kept with its image until `release`; the
        // framebuffers are made once; the framebuffer bindings egui's painter had are put back.
        unsafe {
            let gl = Arc::clone(&self.gl);
            let (read, draw) = self.framebuffers()?;
            let source = match self.imported.take() {
                Some(imported) if imported.buffer == buffer => imported,
                stale => {
                    if let Some(stale) = stale {
                        gl.delete_texture(stale.texture);
                        egl.release(stale.image);
                    }
                    let image = egl.import(frame)?;
                    match gl.create_texture() {
                        Ok(texture) => Imported { buffer, image, texture },
                        Err(error) => {
                            egl.release(image);
                            return Err(format!("no texture to import into: {error}"));
                        }
                    }
                }
            };
            // Bound to its image again: the session drew this frame into the buffer outside GL.
            gl.bind_texture(glow::TEXTURE_2D, Some(source.texture));
            egl.bind(&source.image);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
            self.shape(frame.width, frame.height);
            gl.bind_texture(glow::TEXTURE_2D, None);
            let framebuffer = |binding: u32| {
                std::num::NonZeroU32::new(u32::try_from(gl.get_parameter_i32(binding)).unwrap_or(0))
                    .map(glow::NativeFramebuffer)
            };
            let (was_read, was_draw) = (
                framebuffer(glow::READ_FRAMEBUFFER_BINDING),
                framebuffer(glow::DRAW_FRAMEBUFFER_BINDING),
            );
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(read));
            gl.framebuffer_texture_2d(
                glow::READ_FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(source.texture),
                0,
            );
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(draw));
            gl.framebuffer_texture_2d(
                glow::DRAW_FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(self.texture),
                0,
            );
            gl.blit_framebuffer(
                0,
                0,
                width,
                height,
                0,
                0,
                width,
                height,
                glow::COLOR_BUFFER_BIT,
                glow::NEAREST,
            );
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, was_read);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, was_draw);
            self.imported = Some(source);
            // The copy reaches the GPU's queue before the buffer goes back to the session.
            gl.flush();
        }
        Ok(())
    }

    /// The copy's framebuffers, made the first time.
    ///
    /// # Safety
    ///
    /// As in `new`: the window's GL context is current on this thread.
    unsafe fn framebuffers(&mut self) -> Result<(glow::Framebuffer, glow::Framebuffer), String> {
        if let Some(both) = self.framebuffers {
            return Ok(both);
        }
        let none = |error: String| format!("no framebuffer for the copy: {error}");
        // SAFETY: as the caller promises.
        unsafe {
            let read = self.gl.create_framebuffer().map_err(none)?;
            let draw = match self.gl.create_framebuffer() {
                Ok(draw) => draw,
                Err(error) => {
                    self.gl.delete_framebuffer(read);
                    return Err(none(error));
                }
            };
            self.framebuffers = Some((read, draw));
            Ok((read, draw))
        }
    }

    /// Gives up the GPU buffer the last GPU frame came in, once the session draws no more frames into it: the output's
    /// frames come in memory, the output is gone, or its session is stopped.
    pub fn release(&mut self, egl: &Egl) {
        if let Some(imported) = self.imported.take() {
            // SAFETY: as in `new`; the texture was made by `import` on this context and is no longer used.
            unsafe { self.gl.delete_texture(imported.texture) };
            egl.release(imported.image);
        }
    }
}

/// A frame's rows as GL reads them: the bytes and the pixels from one row's start to the next.
#[derive(Debug, PartialEq, Eq)]
struct Rows<'a> {
    bytes: Cow<'a, [u8]>,
    length: i32,
}

/// The rows of a `width` by `height` frame whose rows are `stride` bytes apart in `data`, or [`None`] when it has no
/// pixels or its bytes do not cover its rows. A stride of whole pixels is named to GL as the row length, so the padding
/// is skipped without a copy; a stride that is not whole pixels cannot be named, and those rows are packed first.
fn unpack(width: u32, height: u32, stride: u32, data: &[u8]) -> Option<Rows<'_>> {
    let row = width as usize * 4;
    let stride = (stride as usize).max(row);
    let height = height as usize;
    if row == 0 || height == 0 {
        return None;
    }
    let length = stride * (height - 1) + row;
    let data = data.get(..length)?;
    if stride.is_multiple_of(4) {
        return Some(Rows {
            bytes: Cow::Borrowed(data),
            length: i32::try_from(stride / 4).ok()?,
        });
    }
    let packed: Vec<u8> = data.chunks(stride).flat_map(|line| &line[..row]).copied().collect();
    Some(Rows {
        bytes: Cow::Owned(packed),
        length: i32::try_from(width).ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frames_stride_padding_is_skipped_without_a_copy_and_alpha_reads_opaque() {
        let data = [
            1, 2, 3, 0, 4, 5, 6, 0, 9, 9, 9, 9, //
            7, 8, 9, 0, 10, 11, 12, 0, 9, 9, 9, 9,
        ];
        let rows = unpack(2, 2, 12, &data).expect("the frame's rows");
        assert_eq!(rows.length, 3, "a row is three pixels apart, so GL skips the fourth");
        assert!(matches!(rows.bytes, Cow::Borrowed(_)), "the bytes are the frame's own");
        assert_eq!(
            rows.bytes.len(),
            12 + 8,
            "every row but the last with its padding, and the last without"
        );
        assert_eq!(
            SWIZZLE,
            [glow::RED, glow::GREEN, glow::BLUE, glow::ONE],
            "the colours as they are, alpha opaque as a monitor shows it"
        );
    }

    #[test]
    fn a_short_frame_is_skipped_rather_than_read_past_its_end() {
        assert_eq!(unpack(2, 2, 8, &[0, 0, 255, 255, 0, 255, 0, 255]), None);
        assert_eq!(unpack(0, 2, 0, &[]), None);
    }

    #[test]
    fn a_stride_of_part_pixels_is_packed_to_whole_rows() {
        let rows = unpack(1, 2, 6, &[1, 2, 3, 4, 0, 0, 5, 6, 7, 8]).expect("the frame's rows");
        assert_eq!(rows.length, 1);
        assert_eq!(rows.bytes.as_ref(), [1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn a_buffer_is_known_again_by_any_descriptor_of_it_and_with_the_same_layout() {
        // Memory files stand in for dmabufs: each has an inode of its own too, which its descriptors share.
        let buffer = |name| {
            std::fs::File::from(rustix::fs::memfd_create(name, rustix::fs::MemfdFlags::CLOEXEC).expect("a memory file"))
        };
        let frame = |file: &std::fs::File, stride: u32| GpuFrame {
            fd: file.try_clone().expect("another descriptor").into(),
            width: 1920,
            height: 1080,
            stride,
            offset: 0,
            modifier: 0,
            fourcc: u32::from_le_bytes(*b"XR24"),
        };
        let key = |frame: &GpuFrame| BufferKey::of(frame).expect("the descriptor is looked at");
        let (first, second) = (buffer(c"first"), buffer(c"second"));
        let sent = key(&frame(&first, 7680));
        assert_eq!(
            key(&frame(&first, 7680)),
            sent,
            "the next frame in the buffer comes with a descriptor of its own and is not imported again"
        );
        assert_ne!(key(&frame(&second, 7680)), sent, "another buffer is imported");
        assert_ne!(
            key(&frame(&first, 8192)),
            sent,
            "the same buffer laid out another way is imported again"
        );
    }
}
