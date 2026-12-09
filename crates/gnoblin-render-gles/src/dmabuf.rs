//! Client dmabufs: what the context can import, whether one buffer can be, and the texture a
//! layer is drawn from.
//!
//! `zwp_linux_dmabuf_v1` lets a client hand the compositor a GPU buffer it rendered into. The
//! compositor serves the protocol only when this renderer can import such a buffer, so the
//! three questions below are the whole of what the protocol layer asks of the GPU:
//!
//! 1. [`Gles::dmabuf_formats`] — which format and modifier pairs may a client allocate in? The
//!    pairs the EGL display reports as importable *and* sampleable as a plain 2D texture, and the
//!    two-plane YUV formats [`YUV_FORMATS`] (NV12, P010) in each modifier the display imports them
//!    in and samples both of their planes' formats in as 2D textures ([`client_formats`]). Any
//!    other pair the display can only import as `GL_TEXTURE_EXTERNAL_OES` (a vendor compression)
//!    is left out, because the surface pass samples a `sampler2D`.
//! 2. [`Gles::render_node`] — which device is the buffer's home? The protocol's main device, so
//!    a client allocates on the GPU the compositor renders with.
//! 3. [`Gles::import_dmabuf`] — can this exact buffer be imported? The answer arrives before the
//!    client may use the buffer, so a refusal is a protocol failure and never a black window.
//!
//! # YUV
//!
//! A YUV buffer is never sampled as it is. Its luma and chroma planes are imported as textures of
//! their own (`R8` and `GR88`, or `R16` and `GR1616`), and the conversion pass (`shaders::YUV`)
//! draws them into an `RGBA8` picture of the buffer's size on the GPU with the matrix of the
//! client's encoding ([`gnoblin_render_frame::yuv`]): once per commit of the surface, kept while
//! frames draw that commit. The picture has the buffer's rows in the buffer's order, as a direct
//! import would, so the layer is mapped exactly as an RGB buffer is (its `y_inverted` included).
//!
//! # Failure modes
//!
//! 1. **A buffer the driver cannot import reaches the draw.** [`Gles::import_dmabuf`] runs the
//!    same import the draw runs (the planes' imports, for YUV) and caches it, so the draw finds
//!    it; a draw whose import still fails logs and skips the layer:
//!    `tests::a_dmabuf_the_driver_refuses_is_skipped`.
//! 2. **A buffer the client allocated upside down is drawn flipped.** The `y-invert` flag of the
//!    buffer reverses the texture's v axis: `tests::an_inverted_dmabuf_reverses_the_v_axis`.
//! 3. **A format only importable as an external texture is offered.** The advertised set is the
//!    display's render set and the YUV pairs whose planes sample as 2D textures.
//! 4. **A plane that is no GPU memory reaches the driver.** Mesa's llvmpipe takes a plane such as `/dev/null` or a
//!    short file at import and dies of SIGSEGV on its rasteriser thread when the surface pass samples it, so a
//!    client could end the compositor. [`unmappable`] (in `gnoblin_render_frame::dmabuf`, which the Vulkan renderer asks
//!    too) asks the kernel first: every plane must be a dma-buf, whose
//!    size is fixed for the buffer's life, and must hold the rows the buffer says it has. Every path that makes a
//!    texture of a client's buffer (import, draw, capture, readback) goes through [`Gles::packed_texture`] or
//!    [`Gles::plane_textures`], so none skips the question.
//! 5. **A YUV picture is converted on the CPU, or again on every frame.** The conversion is a draw on the GPU, kept
//!    with the commit it shows and made again only for a newer one; the pictures of surfaces a frame no longer draws
//!    are given back after it: `yuv_tests::a_conversion_is_kept_for_its_commit_and_made_again_for_the_next`.
//! 6. **A YUV buffer is read in the wrong colours.** The client's matrix and range are used, BT.601 narrow range when
//!    it gave none: `yuv_tests::the_conversion_pass_applies_the_encodings_matrix` (any context) and the real-GPU
//!    `yuv_tests` buffers. A View's CPU read of a YUV buffer ([`Gles::read_dmabuf`]) knows only the buffer, so it reads
//!    it in the default encoding.

use std::collections::HashMap;

use smithay::backend::allocator::dmabuf::{Dmabuf, DmabufFlags, WeakDmabuf};
use smithay::backend::allocator::{Buffer as _, Format, Fourcc};
use smithay::backend::egl::{EGLDevice, EGLDisplay};
use smithay::backend::renderer::ImportDma as _;
use smithay::backend::renderer::gles::GlesTexture;

use gnoblin_render_frame::dmabuf::unmappable;
use gnoblin_render_frame::error::RenderError;
use gnoblin_render_frame::frame::{ClientDmabuf, ContentKey};
use gnoblin_render_frame::yuv::{YuvEncoding, YuvPlanes};
use gnoblin_types::{Rect, Size};

use crate::Gles;
use crate::gl::{Framebuffer, GlContext, QuadPlacement, Texture, UserInputs};
use crate::log;

/// The YUV formats a client may share besides the display's 2D-sampleable ones.
pub const YUV_FORMATS: [Fourcc; 2] = [Fourcc::Nv12, Fourcc::P010];

/// The format and modifier pairs a client may share with a GLES renderer on `display`: the display's render set in its
/// own order, then each pair of [`YUV_FORMATS`] the display imports whose two planes' formats it samples as 2D textures
/// in the same modifier. The DRM backend asks this of its device's display before an output has a renderer.
///
/// Empty when the display has no `EGL_EXT_image_dma_buf_import`: then the compositor does not serve the protocol at all.
#[must_use]
pub fn client_formats(display: &EGLDisplay) -> Vec<Format> {
    let render = display.dmabuf_render_formats();
    let mut formats: Vec<Format> = render.iter().copied().collect();
    for format in display.dmabuf_texture_formats().iter() {
        let Some(planes) = YuvPlanes::of(format.code) else {
            continue;
        };
        let samples = |code: Fourcc| {
            render.contains(&Format {
                code,
                modifier: format.modifier,
            })
        };
        if samples(planes.luma) && samples(planes.chroma) && !formats.contains(format) {
            formats.push(*format);
        }
    }
    formats
}

/// The two plane imports of a client's YUV buffer, kept while the buffer lives so a buffer drawn again is not imported
/// again: Smithay caches a texture on each plane's own handle.
struct PlaneImports {
    client: WeakDmabuf,
    luma: Dmabuf,
    chroma: Dmabuf,
}

/// The RGBA pictures of the YUV buffers a renderer drew, and the plane imports they were drawn from.
#[derive(Default)]
pub(crate) struct Conversions {
    /// By surface: the commit each picture shows and the picture.
    pictures: HashMap<u64, (u64, Framebuffer)>,
    /// Pictures of buffers no surface names (a layer without a key, a View's read), kept until the frame is painted.
    transient: Vec<Framebuffer>,
    /// The surfaces whose picture the frame being painted read.
    drawn: Vec<u64>,
    planes: Vec<PlaneImports>,
}

impl Conversions {
    /// The picture of `key`'s commit, if it was made, marked as read by this frame.
    fn of(&mut self, key: &ContentKey) -> Option<Texture> {
        let (commit, picture) = self.pictures.get(&key.surface)?;
        (*commit == key.commit).then(|| {
            self.drawn.push(key.surface);
            picture.texture()
        })
    }

    /// Keeps `picture` as the conversion of `key`'s commit, read by this frame, and gives back the one it replaces.
    fn keep(&mut self, key: &ContentKey, picture: Framebuffer, device: &mut GlContext) {
        if let Some((_, old)) = self.pictures.insert(key.surface, (key.commit, picture)) {
            device.release(old);
        }
        self.drawn.push(key.surface);
    }

    /// Keeps the picture of `surface` through the frame being painted, which shows its layer without reading it.
    pub(crate) fn shown(&mut self, surface: u64) {
        self.drawn.push(surface);
    }

    /// Ends a painted frame: gives back the pictures of every surface it did not draw, the transient ones, and the
    /// plane imports of buffers their clients have destroyed.
    pub(crate) fn frame_painted(&mut self, device: &mut GlContext) {
        let gone: Vec<u64> = self
            .pictures
            .keys()
            .filter(|surface| !self.drawn.contains(surface))
            .copied()
            .collect();
        for surface in gone {
            if let Some((_, picture)) = self.pictures.remove(&surface) {
                device.release(picture);
            }
        }
        for picture in self.transient.drain(..) {
            device.release(picture);
        }
        self.drawn.clear();
        self.planes.retain(|imports| !imports.client.is_gone());
    }

    /// How many surfaces' pictures are kept.
    #[cfg(test)]
    pub(crate) fn held(&self) -> usize {
        self.pictures.len()
    }
}

impl Gles {
    /// The format and modifier pairs a client may share ([`client_formats`] of this context's display).
    pub fn dmabuf_formats(&mut self) -> Vec<Format> {
        client_formats(self.device.renderer().egl_context().display())
    }

    /// The device number of the render node this context draws on, or `None` when the context
    /// is not backed by a DRM node (a software rasteriser on a surfaceless display).
    pub fn render_node(&mut self) -> Option<u64> {
        let display = self.device.renderer().egl_context().display();
        let device = EGLDevice::device_for_display(display)
            .map_err(|error| log::debug!(area = "render", %error, "the EGL display names no device"))
            .ok()?;
        match device.try_get_render_node() {
            Ok(node) => node.map(|node| node.dev_id()),
            Err(error) => {
                log::debug!(area = "render", %error, "the EGL device names no render node");
                None
            }
        }
    }

    /// Imports `dmabuf` (both planes of a YUV buffer) and keeps the import, so a draw of it finds it done.
    ///
    /// # Errors
    ///
    /// [`RenderError::Failed`] when the driver refuses the buffer. The reason is logged.
    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> Result<(), RenderError> {
        let imported = if YuvPlanes::of(dmabuf.format().code).is_some() {
            self.plane_textures(dmabuf).is_some()
        } else {
            self.packed_texture(dmabuf).is_some()
        };
        imported.then_some(()).ok_or(RenderError::Failed)
    }

    /// The texture of a client's buffer the passes sample and, for a packed buffer, the import that owns its GL name
    /// (the caller keeps it until the frame is painted). A YUV buffer's texture is its RGBA picture, kept for `key`'s
    /// surface while it shows that commit, or until the frame is painted when there is no key. The reason of a failure
    /// is logged, so a caller that skips the layer need not say it again.
    pub(crate) fn dmabuf_texture(
        &mut self,
        dmabuf: &ClientDmabuf,
        key: Option<&ContentKey>,
    ) -> Option<(Option<GlesTexture>, Texture)> {
        let Some(planes) = YuvPlanes::of(dmabuf.format().code) else {
            let texture = self.packed_texture(dmabuf)?;
            let handle = Texture::from_smithay(&texture)?;
            return Some((Some(texture), handle));
        };
        if let Some(key) = key
            && let Some(handle) = self.conversions.of(key)
        {
            return Some((None, handle));
        }
        let (luma, chroma) = self.plane_textures(dmabuf)?;
        let (luma, chroma) = (Texture::from_smithay(&luma)?, Texture::from_smithay(&chroma)?);
        let size = dmabuf.size();
        let size = Size::new(size.w.max(0).unsigned_abs(), size.h.max(0).unsigned_abs());
        let picture = self
            .convert_planes(luma, chroma, size, dmabuf.encoding, planes)
            .map_err(|error| {
                log::warn!(
                    area = "render",
                    %error,
                    format = ?dmabuf.format(),
                    "a YUV dmabuf could not be converted; the layer is skipped"
                );
            })
            .ok()?;
        let handle = picture.texture();
        match key {
            Some(key) => self.conversions.keep(key, picture, &mut self.device),
            None => self.conversions.transient.push(picture),
        }
        Some((None, handle))
    }

    /// Whether `dmabuf` has a plane the driver must not be given ([`unmappable`]), logged when it has.
    fn refused(dmabuf: &Dmabuf) -> bool {
        let Some((plane, fault)) = unmappable(dmabuf) else {
            return false;
        };
        log::warn!(
            area = "render",
            plane = plane,
            %fault,
            format = ?dmabuf.format(),
            "a client dmabuf is refused before the driver sees it"
        );
        true
    }

    /// The driver's import of a packed (RGB) client buffer: the cached one, or a new one. A buffer with a plane the
    /// driver cannot map never reaches the driver.
    pub(crate) fn packed_texture(&mut self, dmabuf: &Dmabuf) -> Option<GlesTexture> {
        if Self::refused(dmabuf) {
            return None;
        }
        self.device
            .renderer()
            .import_dmabuf(dmabuf, None)
            .map_err(|error| {
                log::warn!(
                    area = "render",
                    ?error,
                    format = ?dmabuf.format(),
                    "a client dmabuf could not be imported"
                );
            })
            .ok()
    }

    /// The luma and chroma planes of a YUV client buffer, each imported as a 2D texture of its own, kept for the life
    /// of the buffer. A buffer with more planes than its colour planes (a vendor's metadata) is refused: its planes
    /// cannot be imported apart.
    pub(crate) fn plane_textures(&mut self, dmabuf: &Dmabuf) -> Option<(GlesTexture, GlesTexture)> {
        if Self::refused(dmabuf) {
            return None;
        }
        let planes = YuvPlanes::of(dmabuf.format().code)?;
        let known = self
            .conversions
            .planes
            .iter()
            .find(|imports| imports.client.upgrade().as_ref() == Some(dmabuf))
            .map(|imports| (imports.luma.clone(), imports.chroma.clone()));
        let (luma, chroma) = match known {
            Some(pair) => pair,
            None => {
                let pair = split_planes(dmabuf, planes)?;
                self.conversions.planes.push(PlaneImports {
                    client: dmabuf.weak(),
                    luma: pair.0.clone(),
                    chroma: pair.1.clone(),
                });
                pair
            }
        };
        let renderer = self.device.renderer();
        let mut import = |plane: &Dmabuf| {
            renderer
                .import_dmabuf(plane, None)
                .map_err(|error| {
                    log::warn!(
                        area = "render",
                        ?error,
                        format = ?dmabuf.format(),
                        plane = ?plane.format(),
                        "a plane of a YUV dmabuf could not be imported"
                    );
                })
                .ok()
        };
        Some((import(&luma)?, import(&chroma)?))
    }

    /// Draws the planes of a YUV picture `size` pixels big into a new `RGBA8` picture with `encoding`'s matrix, on the
    /// GPU. `luma` and `chroma` are any textures whose first channel (and second, for chroma) hold the samples.
    ///
    /// # Errors
    ///
    /// The [`RenderError`] of a target the driver refuses or a draw that fails; nothing is kept then.
    pub(crate) fn convert_planes(
        &mut self,
        luma: Texture,
        chroma: Texture,
        size: Size,
        encoding: YuvEncoding,
        planes: YuvPlanes,
    ) -> Result<Framebuffer, RenderError> {
        let Self { device, passes, .. } = self;
        // The working storage: eight bits on an SDR output, as always; half floats on an HDR one, so a ten-bit PQ video
        // keeps its precision through the colour conversion that follows.
        let storage = device.working();
        let picture = device.picture_target(size, storage)?;
        let matrix: Vec<u8> = encoding
            .matrix(planes)
            .iter()
            .flatten()
            .flat_map(|value| value.to_ne_bytes())
            .collect();
        let [across, down] = YuvPlanes::chroma_scale(size.width, size.height);
        let scale: Vec<u8> = [across, down, 0.0, 0.0]
            .iter()
            .flat_map(|value| value.to_ne_bytes())
            .collect();
        let mut drawn = || -> Result<(), RenderError> {
            device.begin(&picture)?;
            device.scissor(None);
            device.blend_replace()?;
            let drew = device.draw_with(
                &passes.yuv,
                &matrix,
                Some(UserInputs {
                    block: &scale,
                    backdrop: Some(chroma),
                }),
                Rect::new(0, 0, size.width, size.height),
                Some(luma),
                QuadPlacement::FLAT,
            );
            device.blend_premultiplied()?;
            device.end()?;
            drew
        };
        match drawn() {
            Ok(()) => Ok(picture),
            Err(error) => {
                device.release(picture);
                Err(error)
            }
        }
    }
}

/// The planes of a two-plane `dmabuf` as two one-plane buffers of the formats `planes` names, sharing its descriptors
/// (duplicated), offsets, strides and modifier.
fn split_planes(dmabuf: &Dmabuf, planes: YuvPlanes) -> Option<(Dmabuf, Dmabuf)> {
    if dmabuf.num_planes() != 2 {
        log::warn!(
            area = "render",
            planes = dmabuf.num_planes(),
            format = ?dmabuf.format(),
            "a YUV dmabuf has metadata planes, which cannot be imported apart; the buffer is refused"
        );
        return None;
    }
    let size = dmabuf.size();
    let (width, height) = (size.w.max(1).unsigned_abs(), size.h.max(1).unsigned_abs());
    let (chroma_width, chroma_height) = YuvPlanes::chroma_size(width, height);
    let modifier = dmabuf.format().modifier;
    let layouts = dmabuf.handles().zip(dmabuf.offsets()).zip(dmabuf.strides());
    let mut made = Vec::with_capacity(2);
    for (((fd, offset), stride), (code, (plane_width, plane_height))) in layouts.zip([
        (planes.luma, (width, height)),
        (planes.chroma, (chroma_width, chroma_height)),
    ]) {
        let owned = fd
            .try_clone_to_owned()
            .map_err(|error| log::warn!(area = "render", %error, "a YUV plane's descriptor could not be duplicated"))
            .ok()?;
        let mut builder = Dmabuf::builder(
            (plane_width as i32, plane_height as i32),
            code,
            modifier,
            DmabufFlags::empty(),
        );
        builder.add_plane(owned, offset, stride);
        made.push(builder.build()?);
    }
    let chroma = made.pop()?;
    let luma = made.pop()?;
    Some((luma, chroma))
}

/// The texture-space rectangle `[u, v, width, height]` of a layer's crop of a dmabuf.
///
/// A buffer whose first memory row is its bottom row (`y_inverted`) is read from the bottom up:
/// the crop starts at `(height - y) / height` and the v extent is negative, the way `flipped_mapping`
/// in the crate root states a rectangle of the renderer's own target.
pub(crate) fn mapping(src: [f64; 4], size: (i32, i32), y_inverted: bool) -> [f32; 4] {
    let (width, height) = (size.0 as f32, size.1 as f32);
    let [x, y, w, h] = [src[0] as f32, src[1] as f32, src[2] as f32, src[3] as f32];
    if y_inverted {
        [x / width, (height - y) / height, w / width, -h / height]
    } else {
        [x / width, y / height, w / width, h / height]
    }
}
