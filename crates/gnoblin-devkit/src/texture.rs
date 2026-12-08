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
//! as a texture of its own and copied into the output's texture on the GPU with one `glBlitFramebuffer`, then given
//! up. The copy is submitted (`glFlush`) before the window answers the frame, so the session's next frame into the
//! buffer waits for the copy (implicit sync), and the output's texture never shows a buffer being redrawn.
#![allow(unsafe_code)]

use std::borrow::Cow;
use std::sync::Arc;

use eframe::egui;
use eframe::glow::{self, HasContext as _, PixelUnpackData};
use gnoblin_devkit::display::{GpuFrame, MemoryFrame};

use crate::egl::Egl;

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

    /// Copies `frame`, a GPU buffer, into the texture on the GPU: imported through `egl` as a texture of its own and
    /// blitted, then given up; the copy is submitted when this returns. A frame of another size allocates the texture
    /// again.
    ///
    /// # Errors
    ///
    /// When the driver does not import the buffer or GL makes no texture or framebuffer for the copy. The texture keeps
    /// the picture before it.
    pub fn import(&mut self, egl: &Egl, frame: &GpuFrame) -> Result<(), String> {
        let (Ok(width), Ok(height)) = (i32::try_from(frame.width), i32::try_from(frame.height)) else {
            return Err("the frame's size does not fit GL".to_owned());
        };
        // SAFETY: as in `new`. The imported texture and both framebuffers are made, used and deleted here; the
        // framebuffer bindings egui's painter had are put back.
        unsafe {
            let gl = Arc::clone(&self.gl);
            let imported = gl
                .create_texture()
                .map_err(|error| format!("no texture to import into: {error}"))?;
            gl.bind_texture(glow::TEXTURE_2D, Some(imported));
            let bound = egl.bind_to_texture(frame);
            if let Err(reason) = bound {
                gl.bind_texture(glow::TEXTURE_2D, None);
                gl.delete_texture(imported);
                return Err(reason);
            }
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
            let copied = (|| {
                let read = gl.create_framebuffer()?;
                let draw = gl.create_framebuffer()?;
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(read));
                gl.framebuffer_texture_2d(
                    glow::READ_FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(imported),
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
                gl.delete_framebuffer(read);
                gl.delete_framebuffer(draw);
                Ok::<(), String>(())
            })();
            gl.delete_texture(imported);
            // The copy reaches the GPU's queue before the buffer goes back to the session.
            gl.flush();
            copied.map_err(|error| format!("no framebuffer for the copy: {error}"))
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
}
