//! Which renderer draws an output, and the one type that holds it.
//!
//! [`RendererKind`] is the choice and [`AnyRenderer`] is the choice made: a software, GLES
//! or Vulkan renderer behind the calls an offscreen output needs. This is the only
//! place in the crate that dispatches on the renderer or tests the `vulkan` and `gles` features to
//! do so; `render/mod.rs` explains why it is an enum and not a trait.
//!
//! What a renderer draws is not stated here: each renderer crate states it (`DRAWS` for its code, `device_draws()` for
//! one renderer on its device), and [`AnyRenderer::device_draws`] and [`RendererKind::draws`] only read those answers.

use gnoblin_config::{CaptureSecureTreatment, RendererChoice};
use gnoblin_types::{Orientation, Rect, Scale, Size};

use gnoblin_render_frame::{
    capabilities::Draws,
    error::RenderError,
    footprint::Footprint,
    frame::{OutputFrame, SecureTreatment},
    image::Image,
};
#[cfg(feature = "gles")]
use gnoblin_render_gles::Gles;
use gnoblin_render_software::Software;
#[cfg(feature = "vulkan")]
use gnoblin_render_vulkan::Vulkan;

#[cfg(feature = "vulkan")]
use std::rc::Rc;

use crate::log;

/// The renderers this crate can draw an output with.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RendererKind {
    /// Smithay's Pixman renderer: pixels with no GPU.
    Software,
    /// Smithay's GLES renderer: effects, on a surfaceless EGL context when
    /// it draws offscreen.
    ///
    /// A build without the `gles` feature cannot create it: [`AnyRenderer::new`] refuses
    /// with [`RenderError::Unavailable`] and a log line that names the feature.
    Gles,
    /// The Vulkan renderer on the device the loader offers, which may be a software driver.
    ///
    /// A build without the `vulkan` feature cannot create it: [`AnyRenderer::new`] refuses
    /// with [`RenderError::Unavailable`] and a log line that names the feature.
    Vulkan,
}

impl RendererKind {
    /// What `compositor.renderer = auto` means on the headless backend.
    ///
    /// Software, because it is the reference every other renderer is compared against, it
    /// needs no GPU, no EGL, no Vulkan loader and no session, and so it is the one choice that
    /// cannot fail on a machine where the session starts at all. A headless session has no
    /// host whose GPU it could draw on, so GLES and Vulkan are not chosen for one that did not
    /// ask for them. The nested backend has a host, and tries [`Self::NESTED_AUTO`] instead;
    /// the hardware backend's `auto` is GLES (`gnoblin-compositor`'s `drm_renderer`).
    pub const AUTO: Self = Self::Software;

    /// The order `compositor.renderer = auto` tries renderers on the nested backend when the host names a render node:
    /// GLES first, as the hardware backend's `auto` is, then Vulkan, then software, which always starts. Each renderer
    /// that does not start is logged with why.
    pub const NESTED_AUTO: [Self; 3] = [Self::Gles, Self::Vulkan, Self::Software];

    /// The renderer's name, for a log line and a startup report.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Software => "software",
            Self::Gles => "gles",
            Self::Vulkan => "vulkan",
        }
    }

    /// The renderer a `compositor.renderer` setting names; `auto` is [`Self::AUTO`].
    #[must_use]
    pub const fn from_setting(setting: RendererChoice) -> Self {
        match setting {
            RendererChoice::Auto => Self::AUTO,
            RendererChoice::Software => Self::Software,
            RendererChoice::Gles => Self::Gles,
            RendererChoice::Vulkan => Self::Vulkan,
        }
    }

    /// The `compositor.renderer` setting that names this renderer.
    #[must_use]
    pub const fn setting(self) -> RendererChoice {
        match self {
            Self::Software => RendererChoice::Software,
            Self::Gles => RendererChoice::Gles,
            Self::Vulkan => RendererChoice::Vulkan,
        }
    }

    /// What a renderer of this kind draws on a device that has everything it uses: the renderer crate's own `DRAWS`
    /// ([`Software::DRAWS`], `Gles::DRAWS`, `Vulkan::DRAWS`). A renderer on a real device may draw less, which
    /// [`AnyRenderer::device_draws`] answers; a backend reads this only before it has a renderer to ask. A kind this build
    /// does not have draws nothing.
    #[must_use]
    pub const fn draws(self) -> Draws {
        match self {
            Self::Software => Software::DRAWS,
            #[cfg(feature = "gles")]
            Self::Gles => Gles::DRAWS,
            #[cfg(not(feature = "gles"))]
            Self::Gles => Draws::NOTHING,
            #[cfg(feature = "vulkan")]
            Self::Vulkan => Vulkan::DRAWS,
            #[cfg(not(feature = "vulkan"))]
            Self::Vulkan => Draws::NOTHING,
        }
    }
}

impl Default for RendererKind {
    fn default() -> Self {
        Self::AUTO
    }
}

/// The treatment a `capture.secure-treatment` setting names.
///
/// This is a free function rather than a `From` impl because both types live in other crates.
#[must_use]
pub const fn secure_treatment_from_setting(setting: CaptureSecureTreatment) -> SecureTreatment {
    match setting {
        CaptureSecureTreatment::Mask => SecureTreatment::Mask,
        CaptureSecureTreatment::Omit => SecureTreatment::Omit,
    }
}

/// A renderer of one of the [`RendererKind`]s, drawing into an offscreen buffer it owns.
///
/// The variants are boxed because a GLES renderer owns a context and its programs and is
/// several times the size of a pixman one; without the box every holder would reserve the
/// larger size, and a renderer is created once per output.
pub enum AnyRenderer {
    /// Pixman, into an offscreen image buffer.
    Software(Box<Software>),
    /// GLES, into a texture on a surfaceless context.
    #[cfg(feature = "gles")]
    Gles(Box<Gles>),
    /// Vulkan, into an offscreen image on the device the loader offers.
    #[cfg(feature = "vulkan")]
    Vulkan(Box<Vulkan>),
}

/// Runs one expression against whichever renderer is installed.
///
/// It is where the `vulkan` and `gles` features are tested for dispatch: a call that every renderer
/// answers the same way is written once and the macro supplies the arms.
macro_rules! on_renderer {
    ($renderer:expr, $name:ident => $call:expr) => {
        match $renderer {
            Self::Software($name) => $call,
            #[cfg(feature = "gles")]
            Self::Gles($name) => $call,
            #[cfg(feature = "vulkan")]
            Self::Vulkan($name) => $call,
        }
    };
}

/// What the outputs of one backend share on the GPU.
///
/// Only Vulkan shares anything: its device, which owns the allocator, the pipelines and the cache of client textures. A GLES
/// context is one per renderer, and the software renderer has no GPU.
#[derive(Default)]
pub struct GpuShare {
    #[cfg(feature = "vulkan")]
    vulkan: Option<Rc<gnoblin_render_vulkan::VulkanDevice>>,
    /// The `dev_t` of the DRM node the device should be on, when the backend knows one: a host compositor's dmabuf
    /// `main_device`, so the buffers the nested session presents are ones the host can import. A machine with no device there
    /// gets the best device, and the presenter falls back to shared memory if the host refuses its buffers.
    pub node: Option<u64>,
}

impl GpuShare {
    /// A share that has no device yet and prefers the one on `node`.
    #[must_use]
    pub fn on_node(node: Option<u64>) -> Self {
        Self {
            node,
            ..Self::default()
        }
    }

    /// The Vulkan device the outputs share, once one has been built.
    #[cfg(feature = "vulkan")]
    #[must_use]
    pub fn vulkan_device(&self) -> Option<&Rc<gnoblin_render_vulkan::VulkanDevice>> {
        self.vulkan.as_ref()
    }
}

impl AnyRenderer {
    /// A renderer of `kind` with an offscreen buffer of `physical` pixels.
    ///
    /// # Errors
    ///
    /// [`RenderError::Degenerate`] when the size covers no pixels, and
    /// [`RenderError::Unavailable`] when this machine cannot create the renderer at all:
    /// for GLES, no EGL library, no surfaceless platform or no GLES 3 context; for Vulkan,
    /// no loader, no device or a refused shader (the log names which), or a build without
    /// the `vulkan` feature; and for GLES, a build without the `gles` feature.
    pub fn new(kind: RendererKind, physical: Size) -> Result<Self, RenderError> {
        Self::new_sharing(kind, physical, &mut GpuShare::default())
    }

    /// [`AnyRenderer::new`] on the GPU `share` holds: the outputs of one backend that are built with the same share draw on one
    /// Vulkan device, so a window that spans two outputs is uploaded once and a lost device is lost once. The first Vulkan
    /// renderer built makes the device, on `share.node` when the machine has a device there.
    ///
    /// # Errors
    ///
    /// As [`AnyRenderer::new`].
    pub fn new_sharing(kind: RendererKind, physical: Size, share: &mut GpuShare) -> Result<Self, RenderError> {
        match kind {
            RendererKind::Software => Software::new(physical).map(|software| Self::Software(Box::new(software))),
            RendererKind::Gles => Self::gles(physical),
            RendererKind::Vulkan => Self::vulkan(physical, share),
        }
    }

    #[cfg(feature = "gles")]
    fn gles(physical: Size) -> Result<Self, RenderError> {
        Gles::new(physical).map(|gles| Self::Gles(Box::new(gles)))
    }

    #[cfg(not(feature = "gles"))]
    fn gles(_physical: Size) -> Result<Self, RenderError> {
        log::warn!(
            area = "render",
            "this build has no GLES renderer (the `gles` feature is off)"
        );
        Err(RenderError::Unavailable)
    }

    #[cfg(feature = "vulkan")]
    fn vulkan(physical: Size, share: &mut GpuShare) -> Result<Self, RenderError> {
        use gnoblin_render_vulkan::VulkanError;
        // A device that was lost is lost for every output on it: the next output builds a new one.
        if share.vulkan.as_ref().is_some_and(|device| device.is_lost()) {
            share.vulkan = None;
        }
        let device = match &share.vulkan {
            Some(device) => Rc::clone(device),
            None => {
                let device = Self::vulkan_device(share.node).map_err(VulkanError::into_render_error)?;
                share.vulkan = Some(Rc::clone(&device));
                device
            }
        };
        Vulkan::with_device(&device, physical)
            .map(|vulkan| Self::Vulkan(Box::new(vulkan)))
            .map_err(VulkanError::into_render_error)
    }

    /// The device outputs share: the one on `node` when the backend names one and the machine has it, the best otherwise.
    #[cfg(feature = "vulkan")]
    fn vulkan_device(
        node: Option<u64>,
    ) -> Result<Rc<gnoblin_render_vulkan::VulkanDevice>, gnoblin_render_vulkan::VulkanError> {
        use gnoblin_render_vulkan::{DeviceChoice, VulkanDevice, VulkanError, VulkanOptions};
        if let Some(node) = node {
            let options = VulkanOptions {
                device: DeviceChoice::RenderNode(node),
                ..VulkanOptions::default()
            };
            match VulkanDevice::with_options(&options) {
                Ok(device) => return Ok(device),
                Err(VulkanError::NoDevice { reason }) => {
                    log::info!(
                        area = "render",
                        node = format_args!("{node:#x}"),
                        reason,
                        "no Vulkan device on the wanted DRM node; the best device is used"
                    );
                }
                Err(error) => return Err(error),
            }
        }
        VulkanDevice::new()
    }

    #[cfg(not(feature = "vulkan"))]
    fn vulkan(_physical: Size, _share: &mut GpuShare) -> Result<Self, RenderError> {
        log::warn!(
            area = "render",
            "this build has no Vulkan renderer (the `vulkan` feature is off)"
        );
        Err(RenderError::Unavailable)
    }

    /// Which renderer this is.
    #[must_use]
    pub fn kind(&self) -> RendererKind {
        match self {
            Self::Software(_) => RendererKind::Software,
            #[cfg(feature = "gles")]
            Self::Gles(_) => RendererKind::Gles,
            #[cfg(feature = "vulkan")]
            Self::Vulkan(_) => RendererKind::Vulkan,
        }
    }

    /// The largest edge, in pixels, this renderer's buffer can have. Only a GPU renderer has a texture limit (GLES's
    /// `GL_MAX_TEXTURE_SIZE`, Vulkan's `maxImageDimension2D`); the software renderer's buffer is bounded by memory,
    /// which the compositor's own virtual-size limit bounds.
    pub fn max_texture_size(&mut self) -> u32 {
        match self {
            #[cfg(feature = "gles")]
            Self::Gles(gles) => gles.max_texture_size(),
            #[cfg(feature = "vulkan")]
            Self::Vulkan(vulkan) => vulkan.max_image_edge(),
            _ => u32::MAX,
        }
    }

    /// The signal the renderer asks for another frame on, when it can: only the Vulkan renderer builds anything after
    /// `draw` returned. A backend may install a waker on it to wake its event loop.
    #[must_use]
    pub fn redraw_signal(&self) -> Option<gnoblin_render_frame::redraw::RedrawSignal> {
        match self {
            #[cfg(feature = "vulkan")]
            Self::Vulkan(vulkan) => Some(vulkan.redraw_signal()),
            _ => None,
        }
    }

    /// Installs what the renderer's worker thread calls when it asks for another frame, so the event loop wakes for it.
    /// A renderer that never asks ignores it.
    pub fn set_redraw_waker(&self, waker: gnoblin_render_frame::redraw::Waker) {
        if let Some(signal) = self.redraw_signal() {
            signal.set_waker(waker);
        }
    }

    /// Whether the renderer asked for another frame since the last call, which clears the request.
    pub fn take_redraw(&mut self) -> bool {
        self.redraw_signal().is_some_and(|signal| signal.take())
    }

    /// The bytes the installed renderer holds for its output, by what holds them.
    #[must_use]
    pub fn footprint(&self) -> Footprint {
        on_renderer!(self, renderer => renderer.footprint())
    }

    /// What the installed renderer draws with, as its driver names it.
    #[must_use]
    pub fn identity(&self) -> &gnoblin_render_frame::identity::RendererIdentity {
        on_renderer!(self, renderer => renderer.identity())
    }

    /// Draws a frame, repainting only its damage.
    ///
    /// # Errors
    ///
    /// The installed renderer's [`RenderError`].
    pub fn draw(&mut self, frame: &OutputFrame, scale: Scale) -> Result<(), RenderError> {
        let drawn = on_renderer!(self, renderer => renderer.draw(frame, scale));
        if drawn == Err(RenderError::Lost) {
            // The frame that was in flight when the device went held the shaders that may have hung it: the host strikes them.
            frame.shader_timings().record_loss();
        }
        drawn
    }

    /// Reads the frame back, with the cursor composed in when `with_cursor` is set.
    ///
    /// # Errors
    ///
    /// The installed renderer's [`RenderError`].
    pub fn capture(&mut self, with_cursor: bool) -> Result<Image, RenderError> {
        on_renderer!(self, renderer => renderer.capture(with_cursor))
    }

    /// Replaces the buffer with one of the given size.
    ///
    /// # Errors
    ///
    /// The installed renderer's [`RenderError`].
    pub fn resize(&mut self, physical: Size) -> Result<(), RenderError> {
        on_renderer!(self, renderer => renderer.resize(physical))
    }
}

#[cfg(feature = "gles")]
impl AnyRenderer {
    /// The GLES renderer, when this is one.
    ///
    /// A caller that wants the draw counter asks for it here; the other
    /// renderers answer [`None`], because a question about a GL device has no answer without
    /// one.
    #[must_use]
    pub fn gles_mut(&mut self) -> Option<&mut Gles> {
        match self {
            Self::Gles(gles) => Some(gles.as_mut()),
            _ => None,
        }
    }
}

#[cfg(feature = "vulkan")]
impl AnyRenderer {
    /// The Vulkan renderer, when this is one.
    #[must_use]
    pub fn vulkan_mut(&mut self) -> Option<&mut Vulkan> {
        match self {
            Self::Vulkan(vulkan) => Some(vulkan.as_mut()),
            _ => None,
        }
    }
}

/// What a client's GPU buffer, a capture into one and a View's picture ask of a renderer. GLES and Vulkan answer them; the
/// software renderer reads CPU memory and answers that it cannot.
impl AnyRenderer {
    /// What this renderer draws on the device it is on: the effect kinds and whether it draws a View's source subtree
    /// into a texture on the GPU, as the renderer crate answers it (a Vulkan device with no depth-stencil format draws no
    /// View). [`RendererKind::draws`] is what the kind's code draws on a device that has everything.
    #[must_use]
    pub fn device_draws(&self) -> Draws {
        on_renderer!(self, renderer => renderer.device_draws())
    }

    /// What this renderer imports of a client's GPU buffers, or `None` when it imports none.
    ///
    /// GLES imports what its display reports importable as 2D textures, and NV12 and P010 where it samples their planes
    /// (`gnoblin_render_gles::client_formats`), on the render node of the context when it has one. Vulkan imports what
    /// its device imports as images (any tiling it samples, NV12 and P010) and linear packed buffers
    /// (`gnoblin_render_vulkan::VulkanDevice::dmabuf_formats`), on the render node of its device when the driver names
    /// one; a software driver names none, so clients are served version 3 of the protocol, which names formats and no
    /// device. The software renderer reads CPU memory and imports none.
    #[must_use]
    pub fn dmabuf_support(&mut self) -> Option<crate::DmabufSupport> {
        match self {
            Self::Software(_) => None,
            #[cfg(feature = "gles")]
            Self::Gles(gles) => {
                let formats = gles.dmabuf_formats();
                if formats.is_empty() {
                    return None;
                }
                Some(crate::DmabufSupport::new(gles.render_node(), formats))
            }
            #[cfg(feature = "vulkan")]
            Self::Vulkan(vulkan) => Some(crate::DmabufSupport::new(vulkan.render_node(), vulkan.dmabuf_formats())),
        }
    }

    /// What a capture may be written into, or `None` when this renderer writes into no client buffer: for GLES the packed
    /// formats it imports (a YUV buffer is only ever sampled), for Vulkan the linear packed ones, which its capture writes
    /// through the CPU (`gnoblin_render_vulkan::linear_formats`).
    #[must_use]
    pub fn capture_support(&mut self) -> Option<crate::DmabufSupport> {
        match self {
            Self::Software(_) => None,
            #[cfg(feature = "gles")]
            Self::Gles(_) => self.dmabuf_support().map(|support| support.for_capture()),
            #[cfg(feature = "vulkan")]
            Self::Vulkan(vulkan) => Some(crate::DmabufSupport::new(
                vulkan.render_node(),
                vulkan.capture_formats(),
            )),
        }
    }

    /// The format and modifier pairs [`AnyRenderer::copy_frame_into_dmabuf`] writes the frame, cursor included, into, or
    /// `None` when this renderer writes into no dmabuf: for GLES the pairs it imports (it renders into them), for Vulkan
    /// those its device writes on the GPU and then the linear packed ones it writes through a mapping
    /// (`gnoblin_render_vulkan::Vulkan::frame_copy_formats`). A nested session allocates its host's buffers in these.
    #[must_use]
    pub fn frame_copy_formats(&mut self) -> Option<Vec<smithay::backend::allocator::Format>> {
        match self {
            Self::Software(_) => None,
            #[cfg(feature = "gles")]
            Self::Gles(_) => self
                .dmabuf_support()
                .map(|support| support.formats.iter().copied().collect()),
            #[cfg(feature = "vulkan")]
            Self::Vulkan(vulkan) => Some(vulkan.frame_copy_formats()),
        }
    }

    /// Imports a client's GPU buffer, so a draw of it finds the texture made.
    ///
    /// # Errors
    ///
    /// [`crate::DmabufImportError::Unsupported`] for a renderer that imports none, and
    /// [`crate::DmabufImportError::Refused`] when the renderer refuses the buffer (a format or modifier it does not draw,
    /// or one the driver will not import).
    pub fn import_dmabuf(
        &mut self,
        dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf,
    ) -> Result<(), crate::DmabufImportError> {
        match self {
            Self::Software(_) => Err(crate::DmabufImportError::Unsupported),
            #[cfg(feature = "gles")]
            Self::Gles(gles) => gles.import_dmabuf(dmabuf).map_err(crate::DmabufImportError::Refused),
            #[cfg(feature = "vulkan")]
            Self::Vulkan(vulkan) => vulkan.import_dmabuf(dmabuf).map_err(crate::DmabufImportError::Refused),
        }
    }

    /// The DRM device explicit sync may be served on, when this renderer can keep its promise.
    ///
    /// A GPU renderer can: Vulkan's timeline, and the EGL fence GLES puts after each frame, say when the GPU has finished
    /// each frame ([`AnyRenderer::buffers_retired`]), so a client's release point signals after the last frame that may
    /// have read the buffer. Either answers when its device names a DRM render node whose kernel waits on a timeline point
    /// through an eventfd, and GLES only on a display that makes fences (`EGL_KHR_fence_sync`); a software driver names no
    /// node, so it answers `None`. The software renderer reports no retirement, so a client of it keeps implicit sync.
    #[must_use]
    pub fn explicit_sync(&mut self) -> Option<crate::ExplicitSync> {
        let (kind, node): (&str, Option<u64>) = match self {
            Self::Software(_) => return None,
            #[cfg(feature = "gles")]
            Self::Gles(gles) => {
                if !gles.fences() {
                    crate::log::info!(
                        area = "explicit-sync",
                        "explicit sync is not offered: the GLES display makes no fences"
                    );
                    return None;
                }
                ("GLES", gles.render_node())
            }
            #[cfg(feature = "vulkan")]
            Self::Vulkan(vulkan) => ("Vulkan", vulkan.render_node()),
        };
        crate::ExplicitSync::on_node(node)
            .map_err(|refusal| {
                crate::log::info!(area = "explicit-sync", %refusal, renderer = kind, "explicit sync is not offered on this device");
            })
            .ok()
    }

    /// How far the GPU has got through this renderer's frames; all zero for a renderer that reports none.
    ///
    /// Vulkan answers for its device and GLES for every GLES context of the process
    /// (`gnoblin_render_gles::retire`): either way one count covers every output, so a buffer two outputs drew is
    /// released after both frames.
    #[must_use]
    pub fn buffers_retired(&self) -> crate::Retirement {
        match self {
            Self::Software(_) => crate::Retirement::default(),
            #[cfg(feature = "gles")]
            Self::Gles(_) => gnoblin_render_gles::retire::frames_retired(),
            #[cfg(feature = "vulkan")]
            Self::Vulkan(vulkan) => vulkan.gpu().frame_progress(),
        }
    }

    /// Copies the frame last drawn into a client's GPU buffer, with the cursor composed in when `with_cursor` is set.
    ///
    /// # Errors
    ///
    /// [`RenderError::Unsupported`] for a renderer that draws into no client buffer (the software renderer) or a buffer
    /// Vulkan does not offer, and the renderer's own error otherwise.
    pub fn copy_frame_into_dmabuf(
        &mut self,
        dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf,
        copy: crate::DmabufCopy,
        with_cursor: bool,
    ) -> Result<(), RenderError> {
        match self {
            Self::Software(_) => Err(RenderError::Unsupported),
            #[cfg(feature = "gles")]
            Self::Gles(gles) => gles.copy_frame_into_dmabuf(dmabuf, copy.region, copy.from, with_cursor),
            #[cfg(feature = "vulkan")]
            Self::Vulkan(vulkan) => vulkan.copy_frame_region_into_dmabuf(dmabuf, copy.region, copy.from, with_cursor),
        }
    }

    /// [`AnyRenderer::copy_frame_into_dmabuf`] for a reader in another process that waits on a fence: the answer is a
    /// sync file that signals once the copy is complete, or `None` when the copy was waited for and the buffer is complete
    /// already (Vulkan, and a GLES driver that makes no native fence).
    ///
    /// # Errors
    ///
    /// As [`AnyRenderer::copy_frame_into_dmabuf`].
    pub fn copy_frame_into_dmabuf_fenced(
        &mut self,
        dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf,
        copy: crate::DmabufCopy,
        with_cursor: bool,
    ) -> Result<Option<std::os::fd::OwnedFd>, RenderError> {
        match self {
            #[cfg(feature = "gles")]
            Self::Gles(gles) => gles.copy_frame_into_dmabuf_fenced(dmabuf, copy.region, copy.from, with_cursor),
            _ => self.copy_frame_into_dmabuf(dmabuf, copy, with_cursor).map(|()| None),
        }
    }

    /// Writes a picture the CPU holds into a client's GPU buffer.
    ///
    /// # Errors
    ///
    /// As [`AnyRenderer::copy_frame_into_dmabuf`].
    pub fn copy_image_into_dmabuf(
        &mut self,
        dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf,
        image: &Image,
        copy: crate::DmabufCopy,
    ) -> Result<(), RenderError> {
        match self {
            Self::Software(_) => Err(RenderError::Unsupported),
            #[cfg(feature = "gles")]
            Self::Gles(gles) => gles.copy_image_into_dmabuf(dmabuf, image, copy.region, copy.from),
            #[cfg(feature = "vulkan")]
            Self::Vulkan(vulkan) => vulkan.copy_image_region_into_dmabuf(image, dmabuf, copy.region, copy.from),
        }
    }

    /// Reads a client's GPU buffer back as a picture.
    ///
    /// # Errors
    ///
    /// [`RenderError::Unsupported`] for a renderer that imports none, and the renderer's own error otherwise.
    pub fn read_dmabuf(&mut self, dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf) -> Result<Image, RenderError> {
        match self {
            Self::Software(_) => Err(RenderError::Unsupported),
            #[cfg(feature = "gles")]
            Self::Gles(gles) => gles.read_dmabuf(dmabuf),
            #[cfg(feature = "vulkan")]
            Self::Vulkan(vulkan) => vulkan.read_dmabuf(dmabuf),
        }
    }

    /// Reads a View's picture back, drawing the scene into a texture first when the renderer holds none of its
    /// current revision. `live` names every View alive on the GPU path; the textures of the others are dropped.
    ///
    /// # Errors
    ///
    /// [`RenderError::Unsupported`] for a renderer that draws a View on the CPU, and the renderer's own error otherwise.
    pub fn view_pixels(
        &mut self,
        scene: &gnoblin_render_frame::view_scene::ViewScene,
        capture: bool,
        live: &[u64],
    ) -> Result<Image, RenderError> {
        match self {
            Self::Software(_) => Err(RenderError::Unsupported),
            #[cfg(feature = "gles")]
            Self::Gles(gles) => gles.read_view(scene, capture, live),
            #[cfg(feature = "vulkan")]
            Self::Vulkan(vulkan) if vulkan.device_draws().views => vulkan.read_view(scene, capture, live),
            #[cfg(feature = "vulkan")]
            Self::Vulkan(_) => Err(RenderError::Unsupported),
        }
    }

    /// Gives back every View texture the renderer holds. A renderer that draws a View on the CPU holds none.
    pub fn release_views(&mut self) {
        match self {
            Self::Software(_) => {}
            #[cfg(feature = "gles")]
            Self::Gles(gles) => gles.retire_views(&[]),
            #[cfg(feature = "vulkan")]
            Self::Vulkan(vulkan) => vulkan.retire_views(&[]),
        }
    }

    /// The output's target as a display turned by `orientation` shows it at `shown` pixels: a supersampled target
    /// averaged down, and a turned output's frame turned, on the GPU, with the cursor. The software renderer has no GPU
    /// pass for it and answers [`RenderError::Unsupported`]; its caller averages the capture on the CPU.
    ///
    /// # Errors
    ///
    /// [`RenderError::Unsupported`], and the renderer's own error otherwise.
    pub fn downsampled(&mut self, shown: Size, orientation: Orientation) -> Result<Image, RenderError> {
        match self {
            Self::Software(_) => {
                let _ = (shown, orientation);
                Err(RenderError::Unsupported)
            }
            #[cfg(feature = "gles")]
            Self::Gles(gles) => gles.downsampled(shown, orientation),
            #[cfg(feature = "vulkan")]
            Self::Vulkan(vulkan) => vulkan.downsampled(shown, orientation),
        }
    }
}

impl AnyRenderer {
    /// Gives back what the renderer holds only between frames (`Footprint::releasable`): the blur scratch targets of
    /// the GLES renderer and the software renderer's snapshots of each layer. The next frame makes them again. The
    /// Vulkan renderer trims its host buffers after each frame already and has nothing more to give.
    pub fn release_scratch(&mut self) {
        match self {
            #[cfg(feature = "gles")]
            Self::Gles(gles) => gles.release_scratch(),
            Self::Software(software) => software.release_scratch(),
            #[cfg(feature = "vulkan")]
            Self::Vulkan(_) => {}
        }
    }
}

/// What a redacted capture reads: the frame last drawn, where the capture covers, and how
/// its secure layers are treated.
pub struct CaptureRequest<'a> {
    /// The frame last drawn, or `None` when it has no secure layer, in which case the read
    /// is the plain one.
    pub display: Option<&'a OutputFrame>,
    /// The rectangle the capture covers.
    pub bounds: Rect,
    /// The scale the frame is drawn at.
    pub scale: Scale,
    /// Whether the cursor is drawn into the read.
    pub with_cursor: bool,
    /// How each secure layer is drawn in the read.
    pub treatment: SecureTreatment,
}

/// Reads a renderer back for a capture, with the secure layers of the frame it last drew
/// replaced by the request's treatment.
///
/// `read` takes what a capture produces from the renderer: a picture on the CPU, or nothing at all when it writes
/// into a client's buffer on the GPU. Either way the replacement is in place while it runs.
///
/// The display is drawn again with full damage so the next present shows the real layers.
/// It is restored even when the read fails. The headless and nested targets and the hardware backend's outputs all
/// capture through this one function, so a secure layer is treated the same on every backend.
///
/// # Errors
///
/// The read's error, else the error of drawing the display again.
pub fn capture_redacted<R, T>(
    renderer: &mut R,
    request: CaptureRequest<'_>,
    draw: fn(&mut R, &OutputFrame, Scale) -> Result<(), RenderError>,
    read: impl FnOnce(&mut R, bool) -> Result<T, RenderError>,
) -> Result<T, RenderError> {
    let CaptureRequest {
        display,
        bounds,
        scale,
        with_cursor,
        treatment,
    } = request;
    let Some(display) = display else {
        return read(renderer, with_cursor);
    };
    let replaced = display.redacted(treatment, bounds);
    let taken = draw(renderer, &replaced, scale).and_then(|()| read(renderer, with_cursor));
    let restored = draw(renderer, &display.fully_damaged(bounds), scale);
    let taken = taken?;
    restored?;
    Ok(taken)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_renderer_setting_selects_the_renderer_and_auto_keeps_the_default() {
        assert_eq!(
            RendererKind::from_setting(RendererChoice::Auto),
            RendererKind::default(),
            "auto is what a session that says nothing gets"
        );
        assert_eq!(
            RendererKind::AUTO,
            RendererKind::Software,
            "headless auto stays software"
        );
        assert_eq!(
            RendererKind::NESTED_AUTO,
            [RendererKind::Gles, RendererKind::Vulkan, RendererKind::Software],
            "nested auto tries GLES, then Vulkan, and ends on software, which always starts"
        );
        assert_eq!(
            RendererKind::from_setting(RendererChoice::Software),
            RendererKind::Software
        );
        assert_eq!(RendererKind::from_setting(RendererChoice::Gles), RendererKind::Gles);
        assert_eq!(RendererKind::from_setting(RendererChoice::Vulkan), RendererKind::Vulkan);
        for kind in [RendererKind::Software, RendererKind::Gles, RendererKind::Vulkan] {
            assert_eq!(
                RendererKind::from_setting(kind.setting()),
                kind,
                "{} names itself",
                kind.name()
            );
        }
    }

    #[test]
    fn a_software_renderer_reports_its_kind_and_has_no_gl_device() {
        let mut renderer = AnyRenderer::new(RendererKind::Software, Size::new(8, 8)).expect("a software renderer");
        assert_eq!(renderer.kind(), RendererKind::Software);
        #[cfg(feature = "gles")]
        assert!(renderer.gles_mut().is_none(), "only a GLES renderer answers gles_mut");
        assert!(
            renderer.dmabuf_support().is_none(),
            "the software renderer imports no GPU buffer"
        );
    }

    #[cfg(not(feature = "gles"))]
    #[test]
    fn a_build_without_the_gles_feature_refuses_the_gles_renderer() {
        assert!(matches!(
            AnyRenderer::new(RendererKind::Gles, Size::new(8, 8)),
            Err(RenderError::Unavailable)
        ));
    }

    #[test]
    fn a_renderer_draws_what_its_kind_draws_on_a_device_that_has_everything() {
        let renderer = AnyRenderer::new(RendererKind::Software, Size::new(8, 8)).expect("a software renderer");
        assert_eq!(renderer.device_draws(), RendererKind::Software.draws());
        assert_eq!(RendererKind::Software.draws(), Software::DRAWS);
        #[cfg(feature = "gles")]
        assert_eq!(RendererKind::Gles.draws(), Gles::DRAWS);
        #[cfg(feature = "vulkan")]
        assert_eq!(RendererKind::Vulkan.draws(), Vulkan::DRAWS);
    }

    #[cfg(not(feature = "vulkan"))]
    #[test]
    fn a_build_without_the_vulkan_feature_refuses_the_vulkan_renderer() {
        assert!(matches!(
            AnyRenderer::new(RendererKind::Vulkan, Size::new(8, 8)),
            Err(RenderError::Unavailable)
        ));
    }
}
