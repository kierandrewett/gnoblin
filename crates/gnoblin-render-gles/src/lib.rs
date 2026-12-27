//! The GLES renderer: Smithay's GLES context, `glow` for the drawing, one frame in and an
//! [`Image`] out.
//!
//! This is the GPU renderer, drawn on Smithay's GLES renderer
//! ([`GlowRenderer`], the `renderer_gl` and `renderer_glow` features of the pinned
//! revision) against a *surfaceless* EGL context, so it runs with no display and no
//! session. It implements the same contract as the software path: it draws an
//! [`OutputFrame`] into an offscreen target, respects the frame's damage, and reads the
//! result back as an [`Image`] in the same orientation and colour space.
//!
//! # Why the frame is drawn here rather than through Smithay's frame API
//!
//! Smithay's `GlesFrame` compiles the fragment source it is handed against its own
//! `#version 100` vertex shader, so it can only run a shader written in GLSL ES 1.00 — and
//! `naga`, the shader compiler, has no GLSL ES 1.00 output. Every effect
//! is written *once* in one language and compiled per backend, so the
//! language is WGSL and the passes are compiled here: `naga` validates a module and emits
//! GLSL ES 3.10, and `glow` (the safe GL API Smithay's `renderer_glow` feature hands out)
//! compiles and draws it. Smithay still owns the EGL context and the import of a client's
//! shared-memory buffer, which is where the protocol rules and the unsafe FFI live.
//!
//! # The shader language: WGSL
//!
//! Chosen in phase 0 for three reasons, in order:
//!
//! 1. It is `naga`'s native language, so validation is complete rather than partial: a type
//!    mismatch, an unbound identifier or a bad swizzle is refused with a line before the
//!    driver ever sees it.
//! 2. It is the language a Vulkan backend takes unchanged (`naga` emits SPIR-V from the same
//!    module), which is what "written once, compiled per backend" needs.
//! 3. Its uniform layout rules agree with GLSL's `std140` for every member of the block, so
//!    one set of byte offsets describes both targets. `Uniforms::pack` is the CPU side of
//!    that agreement.
//!
//! The camera is orthographic and drawing is in painter's order, which is the 2D subset the
//! scene accepts today; the transform is a rectangle, exactly as the plan states for this
//! phase.
//!
//! # What a pass is
//!
//! A pass draws one quad. The vertex stage is shared ([`shaders::VERTEX`]) and takes the
//! destination rectangle and the target's size as attributes, so the fragment stage is the
//! only stage with a uniform block: one block per shipped program, bound once, overwritten per
//! draw. That is what makes "uniforms typed-checked and uploaded" a single small write of a
//! 112-byte buffer. A plugin's shader program has a second block, its own, beside it.
//!
//! | Pass    | Shader                 | Draws                                        |
//! | ------- | ---------------------- | -------------------------------------------- |
//! | solid   | [`shaders::SOLID`]     | the background, a solid layer, the cursor     |
//! | surface | [`shaders::SURFACE`]   | a client buffer, tinted and corner-clipped    |
//! | shadow  | [`shaders::SHADOW`]    | a [`Pass::Shadow`], behind its layer          |
//! | inset shadow | [`shaders::INSET_SHADOW`] | a [`Pass::Shadow`] with `inset`, inside its layer |
//! | blur    | [`shaders::BLUR`]      | one axis of a Gaussian over a filtered layer's picture |
//! | downsample | [`shaders::DOWNSAMPLE`] | a supersampled target, averaged to the mode |
//! | yuv     | [`shaders::YUV`]       | a client's NV12 or P010 buffer, converted once per commit into an RGBA picture (`dmabuf.rs`) |
//! | shader  | a plugin's source        | a [`Pass::Shader`], in place of the layer's pixels |
//!
//! A layer's effects (shadows, a program's glass, background, inset shadows, filter and borders) are drawn in a fixed
//! order by kind, whatever order they are listed in; [`effects`] has the order and the rules of the filter's picture.
//!
//! # Where the pixels go
//!
//! The target is an `RGBA8` texture. The vertex stage maps pixel `y` downwards while clip
//! space is upwards, so row 0 of the target is the output's top row; a pass that samples a
//! picture of the target (a program's pass) therefore states its source with a negative v scale
//! ([`flipped_mapping`]). `glReadPixels` counts from the *bottom* of a framebuffer, so
//! [`Gles::screenshot`] reverses the rows it gets. That flip is where a readback can come out
//! upside down, and `tests::a_readback_is_top_left_first` is what catches it. A scan-out buffer
//! is the other side of the same rule: it is a dmabuf whose GL row 0 is its first memory row,
//! which the display scans out as the top line, so [`Gles::scan_out`] copies the target into
//! it with the rows reversed (`downsample_tests::a_frame_drawn_into_a_scan_out_buffer_is_top_first`).
//!
//! # Colour
//!
//! Every pass blends with `ONE, ONE_MINUS_SRC_ALPHA`, so every pass outputs *premultiplied*
//! colour. A client's `wl_shm` buffer is already premultiplied (that is what the protocol
//! says a shm buffer holds) and a straight colour is premultiplied in its shader. No
//! transfer function is applied: the readback is the stored sRGB values, which is what makes
//! a probe comparable with the software path's.
//!
//! # Failure modes
//!
//! 1. **A readback is upside down.** `glReadPixels` returns the bottom row first; the image
//!    is flipped back: `tests::a_readback_is_top_left_first`.
//! 2. **An idle frame costs a device round trip.** [`Gles::draw`] returns before any GL call
//!    for a frame with no damage, and the draw counter proves it:
//!    `tests::an_idle_frame_draws_nothing`.
//! 3. **A shadow leaks outside the damage.** Every pass is scissored to the damage it is
//!    allowed to touch, so a shadow whose padding reaches beyond it leaves those pixels
//!    alone: `tests::a_shadow_does_not_leave_the_damage`.
//! 4. **A program reads an earlier frame's pixels, or its layer's own shadow, as its backdrop.** The backdrop is copied
//!    out of the target only where every damage rectangle the layer is drawn in covers the program's area, and before
//!    the layer draws anything of its own; otherwise the layers below are drawn again:
//!    `program_tests::a_programs_backdrop_is_copied_from_the_frame_where_the_damage_covers_it_and_equals_the_layers_below_drawn_again`.
//! 5. **GL state leaks from one frame into the next.** Every frame begins from the state
//!    [`GlContext::begin`] sets and every pass resets what it changes:
//!    `tests::a_frame_does_not_inherit_the_last_frames_state`.
//! 6. **Damage is ignored and the whole output is repainted.** Only the damage is scissored
//!    in, so an undamaged pixel keeps what it had:
//!    `tests::damage_limits_what_is_repainted`.
//! 7. **A resize keeps the old target.** [`Gles::resize`] replaces the target and the new one
//!    holds no pixels: `tests::a_resize_replaces_the_target`.
//! 8. **A supersampled output shows an unpainted or half-averaged target.** The downsample pass
//!    ([`shaders::DOWNSAMPLE`]) reads the whole virtual target on every flip, so a target that was
//!    just made is painted whole before it is averaged ([`Gles::draw_for_scanout`]), and the
//!    caller names every pixel of the scan-out buffer it has not written since, all of it the first time
//!    ([`Gles::scan_out_downsampled`]):
//!    `downsample_tests::a_supersampled_frame_is_averaged_into_the_scan_out_buffer`.
//! 9. **A target is asked for past the driver's texture limit.** The size is checked against
//!    `GL_MAX_TEXTURE_SIZE` before any object is made, and a refused resize keeps the old target:
//!    `downsample_tests::a_target_past_the_drivers_limit_is_refused_and_the_old_one_stays`.
//! 10. **A plugin's shader reads a secure window.** A shader that calls `backdrop` samples a texture this renderer drew
//!     from [`OutputFrame::backdrop_input`] into a target of its own, never the frame's target, which shows the secure
//!     layers: `shader_tests::a_secure_window_reads_as_black_in_a_backdrop` and
//!     `shader_tests::the_lock_card_reads_as_black_in_a_backdrop`. A program copies its backdrop out of the frame's
//!     target only when no secure layer lies under its area:
//!     `program_tests::a_programs_backdrop_is_copied_from_the_frame_where_the_damage_covers_it_and_equals_the_layers_below_drawn_again`.
//! 11. **A shader that does not compile stops the frame.** The failure is cached with the source's key, the layer is
//!     drawn without the pass and the pass is reported refused:
//!     `shader_tests::a_broken_user_shader_leaves_the_frame_drawn`.
//! 12. **A shader that was compiled by a lost context is used.** A failed frame drops every compiled program
//!     ([`Gles::drain_shaders`]), and the next frame that needs one compiles it again:
//!     `shader_tests::a_lost_device_drops_every_compiled_shader_and_the_next_frame_compiles_again`.
//! 13. **A shader's cost is measured by stalling the compositor.** A draw is measured by a timer query or a polled fence
//!     ([`timing`]) and a frame with shaders makes no `glFinish` and no readback:
//!     `shader_tests::a_frame_with_shaders_never_waits_for_the_gpu`.
//! 14. **A GPU reset leaves the session drawing into a dead context.** The context is made to lose itself on a reset
//!     (`EGL_EXT_create_context_robustness`, `LOSE_CONTEXT_ON_RESET`; `egl::robust_context` makes it with
//!     `eglCreateContext` because Smithay's constructors take no robustness attribute), and every frame asks
//!     `glGetGraphicsResetStatus` before and after it draws. From the first reset on, [`Gles::draw`] and
//!     [`Gles::capture`] answer [`RenderError::Lost`] without touching the context, which is what makes every backend
//!     build the renderer again (headless and nested through `gnoblin_backend::render::recovery`, DRM by re-importing
//!     its scan-out buffers into a new context): `tests::a_reset_loses_the_context_and_every_later_frame_says_so`,
//!     `tests::a_context_is_made_to_report_a_gpu_reset_where_the_display_can_make_one`. A display without the
//!     extension gets a plain context, which cannot notice a reset ([`Gles::reports_resets`] is false).
//!
//! # The plugin's shader pass
//!
//! A [`Pass::Shader`] draws in place of the layer's own pixels with a program compiled from the plugin's source
//! ([`program::link_user`]): two uniform blocks (group 0, bindings 0 and 1), the layer's pixels on unit 0 (group 1), and
//! the backdrop on unit 1 (group 2) when the source calls `backdrop`. `naga` is told these numbers through
//! [`gl::binding_map`], so the GLSL it writes states them and a draw only uploads bytes. Programs live in a
//! [`ShaderCache`] keyed by [`gnoblin_render::ShaderKey`]; unlike the shipped passes they are deleted when the cache
//! evicts one.
//!
//! The backdrop is built before the frame's own layers are painted ([`Gles::build_backdrops`]): the layers below the
//! shader's layer are drawn into an output-sized target of their own and the layer's rectangle is copied, top row first,
//! into a texture of that size. A layer below that reads a backdrop in turn is built the same way, to
//! [`MAX_BACKDROP_DEPTH`] levels. Targets for backdrops and for the pictures between chained passes come from the
//! context's pool ([`gl::GlContext::lease`]).
//!
//! A program's backdrop ([`Pass::Program`] with a pass that reads `backdrop`) is built the same way, over the program's
//! area, unless the frame's own target holds it when the layer's turn comes: every damage rectangle the layer is drawn
//! in covers the whole area, and no layer below is secure over it or on a 3D placement
//! ([`Gles::program_backdrop_in_target`]). Then the painter copies the area out of the target at the layer's turn,
//! before the layer draws its shadow or anything else of its own, and the layers below are not drawn a second time
//! (a draw each, which is most of what a backdrop costs on a desktop of many windows).

gnoblin_log::logger!(log = "render");

pub mod egl;
pub(crate) mod gl;
pub(crate) mod program;
/// When the GPU has finished each frame, for explicit sync.
pub mod retire;
pub use dmabuf::{YUV_FORMATS, client_formats};

use gnoblin_render_frame::shader::sources as shaders;

use smithay::backend::renderer::gles::GlesTexture;
use smithay::backend::renderer::glow::GlowRenderer;
use smithay::backend::renderer::{ImportMem, ImportMemWl};
use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::utils::{Physical, Rectangle};

use effects::EffectLayer;
use gnoblin_render::{Mat4, Pass, ShaderPass};
use gnoblin_types::{Color, Orientation, Rect, RectF, Scale, Size};

use gl::{Depth, Framebuffer, GlContext, Program, QuadPlacement, Storage, Texture, UserInputs};
use gnoblin_render_frame::capabilities::Draws;
use gnoblin_render_frame::colour::{HdrLevels, ImageDescription};
use gnoblin_render_frame::effect::{self, MAX_RADIUS};
use gnoblin_render_frame::error::RenderError;
use gnoblin_render_frame::footprint::Footprint;
use gnoblin_render_frame::frame::{
    ColourMatrix, ContentKey, Layer, Model, OutputFrame, Overlay, Surface, SurfaceSource, View,
};
use gnoblin_render_frame::geometry::{TextureMap, physical_rect};
use gnoblin_render_frame::grade::Grade;
use gnoblin_render_frame::image::Image;
use gnoblin_render_frame::image::READBACK_FORMAT;
use gnoblin_render_frame::shader::uniforms::{Uniforms, UserBlock};
use gnoblin_render_frame::shader::{ShaderCache, ShaderError, ShaderTimings};
use std::time::Instant;
use timing::{ShaderClock, TimerMode};
use uploads::{Plan, Shape};

/// How many backdrops a frame builds inside one another. A layer whose shader reads the backdrop paints the layers
/// below it first; if one of those reads its own, that is a second picture, and each level multiplies the work by the
/// layers below it. Past this depth a layer's shader that reads the backdrop is not drawn.
const MAX_BACKDROP_DEPTH: u8 = 3;

/// A GLES renderer and the offscreen target it draws into.
pub struct Gles {
    /// The GL context and the pass machinery.
    device: GlContext,
    /// The output-sized target, replaced by [`Gles::resize`].
    target: Framebuffer,
    /// The two scratch targets the blur passes need, made on first use.
    scratch: Option<[Framebuffer; 2]>,
    /// The effect programs, compiled once.
    passes: Passes,
    /// The target's size in physical pixels.
    physical: Size,
    /// How many frames were drawn into the target. A frame with no damage leaves this alone,
    /// which is what makes an idle iteration free.
    draws: u64,
    /// The frame's damage in physical pixels, reused across frames so a steady frame
    /// allocates nothing.
    damage: Vec<Rect>,
    /// The pixels under the cursor before it was drawn, in a target the output's size, so a capture can leave the
    /// cursor out. Made when a cursor is first drawn.
    cursor_under: Option<Framebuffer>,
    /// The cursor's visible rectangle in the last frame, or `None` when it had none.
    cursor_under_rect: Option<Rectangle<i32, Physical>>,
    /// The colour matrix the target's pixels were last tinted with, or `None` when they were not.
    filter: Option<ColourMatrix>,
    /// Whether the next frame repaints the whole target: the last one magnified it, or failed part way.
    repaint: bool,
    /// How many surface layers' pixels this renderer imported: a test reads it to prove a layer the damage does not reach
    /// is not uploaded.
    #[cfg(test)]
    surface_imports: u64,
    /// The textures of the Views this renderer draws on the GPU.
    subtrees: subtree::Subtrees,
    /// Whether the target holds no frame yet: it was just made, so it is not damage that is missing from it but all
    /// of its pixels. A supersampled output averages the whole target down on every flip, so it must not average a
    /// target nobody painted; the first such frame repaints it whole.
    stale: bool,
    /// The target [`Gles::downsampled`] averages into and reads back, made on first use and replaced when the size
    /// asked for changes.
    shown: Option<Framebuffer>,
    /// The user shader passes' programs.
    shaders: UserShaders,
    /// How many backdrops deep the frame being painted is: a layer whose shader reads the backdrop paints the layers
    /// below it first, and one of those may read its own. See [`MAX_BACKDROP_DEPTH`].
    backdrop_depth: u8,
    /// How many program backdrops were made by drawing the layers below again, for the tests that prove a frame copies
    /// them out of its target where it can ([`Gles::program_backdrop_in_target`]).
    #[cfg(test)]
    program_backdrops_drawn: u64,
    /// The RGBA pictures of the YUV buffers the frames draw, kept while their surfaces show the same commit.
    conversions: dmabuf::Conversions,
    /// The textures of the single-pixel buffers the frames draw, kept while each buffer lives: such a buffer never
    /// changes, so its one pixel is uploaded once.
    single_pixels: Vec<(WlBuffer, GlesTexture)>,
    /// The textures of client buffers and pictures, kept while their surfaces show the same pixels (`uploads.rs`).
    uploads: uploads::Uploads,
    /// The pictures of surfaces converted into the output's working space (`colour.rs`).
    colour: colour::ColourPictures,
    /// How the output is driven in HDR10, `None` for SDR: the frame's [`OutputFrame::hdr`] last drawn.
    hdr: Option<HdrLevels>,
    /// The output's working space: [`ImageDescription::SRGB`], or the HDR working space of `hdr`.
    space: ImageDescription,
    /// An HDR output's signal: the target encoded into HDR10 (`RGB10_A2`), which the scan-out buffers and a
    /// supersampled output's average are made from. Kept with the target, encoded where a frame painted.
    signal: Option<Framebuffer>,
}

impl std::fmt::Debug for Gles {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Gles")
            .field("physical", &self.physical)
            .field("draws", &self.draws)
            .finish_non_exhaustive()
    }
}

/// The effect programs a frame can draw with.
struct Passes {
    solid: Program,
    surface: Program,
    shadow: Program,
    border: Program,
    inset_shadow: Program,
    blur: Program,
    /// The whole-output view pass, run only when the frame has a view or a matrix.
    view: Program,
    /// The whole-output downsample pass of a supersampled output.
    downsample: Program,
    /// The conversion of a YUV buffer's planes into an RGBA picture (`dmabuf.rs`).
    yuv: Program,
    /// The conversion of a picture into another colour space (`colour.rs`).
    colour: Program,
}

/// The compiled shader programs of the plugins' user shader passes and the clock they read.
struct UserShaders {
    /// Each source's program, or why it has none: a source that does not compile is compiled once and not once a frame.
    cache: ShaderCache<Result<Program, ShaderError>>,
    /// When this renderer was made: a shader's `t` is the seconds since.
    started: Instant,
    /// The measurements of the shader draws in flight.
    clock: ShaderClock<GlContext>,
}

/// One scan-out buffer of an output: the dmabuf imported as a GL texture and the framebuffer
/// that draws into it. Both are GL objects of the output's context, dropped with it.
pub struct ScanBuffer {
    /// The framebuffer the frame is drawn into.
    framebuffer: Framebuffer,
    /// The texture behind the framebuffer. Kept alive for as long as the framebuffer is used.
    _texture: GlesTexture,
}

/// What the GLES renderer draws: every effect kind (a shadow, an inset shadow, a border, a background, a filter, a shader
/// and a program), and a View's subtree into a texture.
impl Gles {
    /// What this renderer's code draws. Every GLES 3 context it is made on draws all of it.
    pub const DRAWS: Draws = Draws {
        effect_kinds: &[
            "shadow",
            "inset-shadow",
            "border",
            "background",
            "filter",
            "shader",
            "program",
        ],
        spatial_effects: gnoblin_render_frame::capabilities::SPATIAL_EFFECTS,
        meshes: true,
        views: true,
    };

    /// What this renderer draws: [`Self::DRAWS`], because a context the renderer could be made on draws all of it.
    #[must_use]
    pub fn device_draws(&self) -> Draws {
        Self::DRAWS
    }
}

impl Gles {
    /// A renderer with a target of `physical` pixels on a surfaceless EGL context.
    ///
    /// # Errors
    ///
    /// [`RenderError::Degenerate`] for a size with no pixels on an axis, and
    /// [`RenderError::Unavailable`] when no GLES context can be created on this machine — no
    /// EGL library, no surfaceless platform, or a driver that offers no GLES 3 context. The
    /// reason is logged where it happened.
    pub fn new(physical: Size) -> Result<Self, RenderError> {
        Self::on(egl::context()?, physical)
    }

    /// A renderer on `renderer`'s context, with a target of `physical` pixels.
    ///
    /// # Errors
    ///
    /// [`RenderError::Degenerate`] for a size with no pixels on an axis, and
    /// [`RenderError::Unavailable`] when the context cannot hold the target or the passes.
    pub(crate) fn on(renderer: GlowRenderer, physical: Size) -> Result<Self, RenderError> {
        if physical.is_empty() {
            return Err(RenderError::Degenerate {
                width: physical.width,
                height: physical.height,
            });
        }
        let mut device = GlContext::on(renderer)?;
        Self::check_limit(&mut device, physical)?;
        let target = device.target(physical)?;
        let passes = Passes::new(&mut device)?;
        let timer_mode = if device.has_timer_queries() {
            TimerMode::Queries
        } else {
            TimerMode::Fences
        };
        Ok(Self {
            device,
            target,
            scratch: None,
            passes,
            physical,
            draws: 0,
            damage: Vec::new(),
            cursor_under: None,
            cursor_under_rect: None,
            filter: None,
            repaint: false,
            #[cfg(test)]
            surface_imports: 0,
            subtrees: subtree::Subtrees::default(),
            stale: true,
            shown: None,
            shaders: UserShaders {
                cache: ShaderCache::new(),
                started: Instant::now(),
                clock: ShaderClock::new(timer_mode),
            },
            backdrop_depth: 0,
            #[cfg(test)]
            program_backdrops_drawn: 0,
            conversions: dmabuf::Conversions::default(),
            single_pixels: Vec::new(),
            uploads: uploads::Uploads::default(),
            colour: colour::ColourPictures::default(),
            hdr: None,
            space: ImageDescription::SRGB,
            signal: None,
        })
    }

    /// A renderer on a context made on `display`, with a target of `physical` pixels.
    ///
    /// The hardware path names the GBM display its scan-out buffers were allocated on; see
    /// [`egl::gbm_display`].
    ///
    /// # Errors
    ///
    /// As [`Gles::on`], plus [`RenderError::Unavailable`] when no GLES 3 context can be made on
    /// `display`.
    pub fn on_display(display: &smithay::backend::egl::EGLDisplay, physical: Size) -> Result<Self, RenderError> {
        Self::on(egl::context_on(display)?, physical)
    }

    /// The target's size in physical pixels.
    #[must_use]
    pub fn size(&self) -> Size {
        self.physical
    }

    /// The bytes this renderer holds for its output: the target, the blur scratch pair and the downsample target
    /// when they were made, the pixels kept under the cursor, and the textures of the Views it draws.
    ///
    /// The sizes are what was asked of the driver (colour plus the depth or stencil buffer), not what the driver
    /// reports: GL has no portable query for that. A client's buffers are Smithay's and are not counted here.
    #[must_use]
    pub fn footprint(&self) -> Footprint {
        let blur = self
            .scratch
            .iter()
            .flatten()
            .map(Framebuffer::bytes)
            .fold(0, u64::saturating_add)
            .saturating_add(self.device.spare_bytes());
        let scratch = blur.saturating_add(self.cursor_under.as_ref().map_or(0, Framebuffer::bytes));
        Footprint {
            target: self
                .target
                .bytes()
                .saturating_add(self.shown.as_ref().map_or(0, Framebuffer::bytes))
                .saturating_add(self.signal.as_ref().map_or(0, Framebuffer::bytes)),
            scratch,
            staging: 0,
            views: self.subtree_bytes(),
            // The blur pair is made on first use and again after a resize (`ensure_scratch`), and holds nothing a
            // later frame reads; nor do the targets the user shader passes leased.
            releasable: blur,
        }
    }

    /// Gives back the blur scratch targets and the pool of backdrop and shader targets. The next frame that needs
    /// them makes them again.
    pub fn release_scratch(&mut self) {
        for scratch in self.scratch.take().into_iter().flatten() {
            self.device.release(scratch);
        }
        self.device.release_spare();
    }

    /// Deletes every compiled user shader, which the next frame that needs one compiles again. It is what a lost device
    /// asks for: nothing the old context made can be used, and a program of the new one is not the old one's.
    fn drain_shaders(&mut self) {
        let Self { device, shaders, .. } = self;
        for (_, entry) in shaders.cache.drain() {
            if let Ok(program) = entry {
                device.delete_program(program);
            }
        }
        shaders.clock.clear(device);
    }

    /// Hands the watchdog what the shader draws measured so far, to the frame's `shader_timings()`: a measurement is read
    /// without waiting, so a draw's cost is reported by the frame after it, or the one after that. Nothing here blocks.
    fn report_shader_costs(&mut self, frame: &OutputFrame) {
        let Self { device, shaders, .. } = self;
        for (key, elapsed) in shaders.clock.poll(device, Instant::now()) {
            frame.shader_timings().record(key, elapsed);
        }
    }

    /// How many frames this renderer has drawn.
    ///
    /// A frame with no damage draws nothing and does not count, which is how a test proves
    /// that an idle session costs no device work.
    #[must_use]
    pub fn draws(&self) -> u64 {
        self.draws
    }

    /// Whether the driver reports a software rasteriser.
    ///
    /// CI runs on llvmpipe and a developer's machine runs on a real GPU; a test that needs a
    /// tolerance says which one it ran on in its failure message.
    pub fn is_software(&mut self) -> bool {
        self.device.is_software()
    }

    /// The largest texture edge the driver accepts, in pixels: the most a target of this renderer can be across.
    pub fn max_texture_size(&mut self) -> u32 {
        self.device.max_texture_size()
    }

    /// The rasteriser the driver reports, for a log line and a test's failure message.
    pub fn driver(&mut self) -> String {
        self.device.renderer_name()
    }

    /// What the driver says draws: the API version, `GL_RENDERER` and the driver's own name, read when the context was
    /// made.
    #[must_use]
    pub fn identity(&self) -> &gnoblin_render_frame::identity::RendererIdentity {
        self.device.identity()
    }

    /// Whether this context can say when the GPU has finished a frame without waiting for it (`EGL_KHR_fence_sync`):
    /// what explicit sync needs of a renderer before a client's release point is held against
    /// [`retire::frames_retired`].
    pub fn fences(&mut self) -> bool {
        self.device
            .renderer()
            .egl_context()
            .display()
            .extensions()
            .iter()
            .any(|extension| extension == "EGL_KHR_fence_sync")
    }

    /// Whether this renderer learns of a GPU reset: its context was made to lose itself on one
    /// (`EGL_EXT_create_context_robustness`) and the driver answers `glGetGraphicsResetStatus`
    /// (`GL_KHR_robustness` or `GL_EXT_robustness`). Such a renderer answers [`RenderError::Lost`]
    /// from the first frame after a reset, which is what makes a backend build it again; one that
    /// does not keeps drawing into whatever the driver left.
    #[must_use]
    pub fn reports_resets(&self) -> bool {
        self.device.reports_resets()
    }

    /// Whether a GPU reset lost this renderer's context: it draws nothing again, and the caller makes a new one.
    #[must_use]
    pub fn is_lost(&self) -> bool {
        self.device.is_lost()
    }

    /// Makes the driver's next reset query answer that this context caused a GPU reset, for tests: no test can reset a
    /// GPU. Only with the `test-support` feature.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn pretend_reset(&mut self) {
        self.device.pretend_reset();
    }

    /// Numbers the frame just composed for explicit sync ([`retire`]): an EGL fence put after its commands, or, where
    /// none can be made, the frame waited for with `glFinish`, so it is never counted as finished early.
    fn submitted(&mut self) {
        match self.device.fence() {
            Ok(Ok(fence)) => {
                retire::submit(Some(fence));
            }
            Ok(Err(error)) => {
                log::debug!(area = "render", %error, "no EGL fence for a frame; it was waited for instead");
                retire::submit(None);
            }
            Err(error) => {
                // No command can reach a context that cannot be made current, so nothing of this frame is left to run.
                log::warn!(area = "render", %error, "the GLES context could not be made current after a frame");
                retire::submit(None);
            }
        }
    }

    /// Replaces the target with one of the given size.
    ///
    /// The new target holds no pixels, so the caller must damage the whole output afterwards;
    /// the composer does that from the scene's own resize path.
    ///
    /// # Errors
    ///
    /// The same two errors as [`Gles::new`]. The old target is kept on failure, so a failed
    /// resize does not lose the frame that is on screen.
    pub fn resize(&mut self, physical: Size) -> Result<(), RenderError> {
        if physical.is_empty() {
            return Err(RenderError::Degenerate {
                width: physical.width,
                height: physical.height,
            });
        }
        if physical == self.physical {
            return Ok(());
        }
        Self::check_limit(&mut self.device, physical)?;
        let target = self.device.target(physical)?;
        // The old target's GL objects are given back now: an output that changes its supersample factor replaces a
        // target of hundreds of megabytes, and the context would otherwise keep every one it ever had.
        let old = std::mem::replace(&mut self.target, target);
        self.device.release(old);
        self.physical = physical;
        self.stale = true;
        // The scratch targets and the pixels kept under the cursor are as big as the output they copy, so a resize
        // invalidates them; they are rebuilt on the first frame of the new size that needs them.
        for scratch in self.scratch.take().into_iter().flatten() {
            self.device.release(scratch);
        }
        if let Some(under) = self.cursor_under.take() {
            self.device.release(under);
        }
        Ok(())
    }

    /// Refuses a target past the driver's texture limit, naming the numbers.
    ///
    /// The driver would refuse it too, but only as an incomplete framebuffer, which says nothing about a size. A
    /// supersampled output is where this matters: its target is the mode times the factor.
    fn check_limit(device: &mut GlContext, physical: Size) -> Result<(), RenderError> {
        let limit = device.max_texture_size();
        if physical.width > limit || physical.height > limit {
            log::warn!(
                area = "render",
                width = physical.width,
                height = physical.height,
                limit,
                "a {}x{} target is above the {limit}x{limit} the driver's textures allow",
                physical.width,
                physical.height
            );
            return Err(RenderError::Unavailable);
        }
        Ok(())
    }

    /// Draws `frame`, repainting only what it damaged.
    ///
    /// `scale` is the output's compositing scale: a frame's rectangles are logical and the
    /// target is physical.
    ///
    /// # Errors
    ///
    /// [`RenderError::Failed`] when the driver refuses an operation. A client buffer that
    /// cannot be imported is not an error: a client may destroy it at any time, and the rest
    /// of the frame still has to appear. [`RenderError::Lost`] once a GPU reset lost the
    /// context (see [`Gles::reports_resets`]): this renderer draws nothing again, and the
    /// caller makes a new one.
    pub fn draw(&mut self, frame: &OutputFrame, scale: Scale) -> Result<(), RenderError> {
        self.compose(frame, scale, false)
    }

    /// Draws `frame` into the target, all of it when `whole` and only what the frame damaged otherwise.
    fn compose(&mut self, frame: &OutputFrame, scale: Scale, whole: bool) -> Result<(), RenderError> {
        // A frame that turns HDR on or off replaces the target, which then holds nothing: it is painted whole.
        let whole = self.set_hdr(frame.hdr())? || whole;
        if frame.is_empty() && !whole {
            return Ok(());
        }
        let bounds = Rectangle::new(
            (0, 0).into(),
            (self.physical.width as i32, self.physical.height as i32).into(),
        );
        let mut damage = std::mem::take(&mut self.damage);
        damage.clear();
        for rect in frame.damage() {
            if let Some(clipped) = physical_rect(*rect, scale).intersection(bounds) {
                damage.push(Rect::new(
                    clipped.loc.x,
                    clipped.loc.y,
                    clipped.size.w.max(0) as u32,
                    clipped.size.h.max(0) as u32,
                ));
            }
        }
        if damage.is_empty() && !whole {
            // Everything the frame wanted to redraw is outside the output.
            self.damage = damage;
            return Ok(());
        }
        // The magnifier reads and rewrites the whole output, so a frame drawn with it repaints all of it, and so does the
        // first frame after it: a pixel left alone would keep the magnified picture. The colour matrix is applied pixel by
        // pixel, and no pass reads a pixel an earlier frame left (a program's backdrop is copied only where the damage
        // covers it): a damaged pixel is painted plain and tinted once, and every other pixel keeps the colour the same
        // matrix gave it before. So a frame that keeps the last frame's matrix repaints only its damage; one that turns
        // the matrix on, changes it or turns it off repaints the whole output.
        let view = frame.view().filter(|view| view.zoom != 1.0);
        let matrix = frame
            .colour_matrix()
            .filter(|matrix| matrix.rows != ColourMatrix::IDENTITY.rows);
        if view.is_some() || self.repaint || matrix != self.filter || whole {
            damage.clear();
            damage.push(Rect::new(0, 0, self.physical.width, self.physical.height));
        }
        // A context a GPU reset lost draws nothing, and its objects are gone: the caller makes the renderer again.
        self.device.check_reset()?;
        self.prepare_subtrees(frame);
        let outcome = self.paint(frame, scale, &damage, None);
        self.conversions.frame_painted(&mut self.device);
        self.colour.frame_painted(&mut self.device);
        self.uploads.frame_painted();
        let encoded = match (&outcome, self.hdr) {
            (Ok(()), Some(_)) => self.encode_signal(&damage),
            _ => Ok(()),
        };
        // A target is defined again once a frame has painted all of it, and not before.
        let covered = damage == [Rect::new(0, 0, self.physical.width, self.physical.height)];
        self.damage = damage;
        self.filter = matrix;
        // A frame that failed part way may have left damaged pixels untinted: the next one repaints everything.
        self.repaint = view.is_some() || outcome.is_err();
        // Numbered whether or not the paint failed part way: what it did send may read a client's buffer.
        self.submitted();
        // A reset during the frame is reported over whatever the frame's own calls said: the frame and every object the
        // context made are gone.
        self.device.check_reset()?;
        outcome?;
        encoded?;
        if covered {
            self.stale = false;
        }
        self.draws = self.draws.saturating_add(1);
        Ok(())
    }

    /// Imports a dmabuf as a scan-out buffer this renderer can draw into.
    ///
    /// # Errors
    ///
    /// [`RenderError::Failed`] when the driver cannot import the buffer, and
    /// [`RenderError::Unavailable`] when the import has no GL name. The reason is logged.
    pub fn import_scanout(
        &mut self,
        dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf,
    ) -> Result<ScanBuffer, RenderError> {
        use smithay::backend::renderer::ImportDma as _;
        let texture = self.device.renderer().import_dmabuf(dmabuf, None).map_err(|error| {
            log::warn!(area = "render", %error, "a scan-out buffer cannot be imported");
            RenderError::Failed
        })?;
        let framebuffer = self.device.framebuffer_over(&texture)?;
        Ok(ScanBuffer {
            framebuffer,
            _texture: texture,
        })
    }

    /// Draws `frame` into the target of an output the display scans out.
    ///
    /// The target persists between frames, so only the frame's damage is repainted into it, exactly as [`Gles::draw`]
    /// does; a target nobody has painted yet (a new one, or one replaced by [`Gles::resize`]) is painted whole first,
    /// because every scan-out buffer is filled from it. Nothing reaches a buffer until [`Gles::scan_out`] or
    /// [`Gles::scan_out_downsampled`].
    ///
    /// # Errors
    ///
    /// [`RenderError::Failed`] when the driver refuses an operation.
    pub fn draw_for_scanout(&mut self, frame: &OutputFrame, scale: Scale) -> Result<(), RenderError> {
        let whole = self.stale;
        self.compose(frame, scale, whole)
    }

    /// Copies `rects` of the target over the same pixels of a scan-out buffer of the target's size.
    ///
    /// `rects` are in the buffer's pixels, top row first, and are clipped to it. A scan-out buffer holds the picture of
    /// an earlier flip, so the caller names every pixel it has not been written for since (the whole buffer the first
    /// time). The buffer is a dmabuf whose GL row 0 is its first memory row, the top scan line, while the target's row 0
    /// is the bottom of the picture, so the copy reverses the rows. The copy is flushed to the driver before this returns:
    /// the kernel's flip of the buffer waits only for the GPU work already submitted against it (its implicit fences),
    /// so a copy left in the context's queue would be scanned out a frame late, or not at all.
    ///
    /// # Errors
    ///
    /// [`RenderError::Failed`] when the driver refuses the copy.
    pub fn scan_out(&mut self, buffer: &mut ScanBuffer, rects: &[Rect]) -> Result<(), RenderError> {
        // An HDR output's buffers carry its HDR10 signal, encoded from the target where each frame painted.
        let Self {
            device,
            target,
            signal,
            hdr,
            ..
        } = self;
        let source = signal.as_ref().filter(|_| hdr.is_some()).unwrap_or(target);
        scan_out(device, source, &buffer.framebuffer, rects)?;
        device.end()
    }

    /// Draws the target into a target of the scan-out buffer's size the way a panel turned by `orientation` shows it,
    /// averaged down when the target is `mode * s` pixels, and copies `rects` of that over the buffer: the frame of a
    /// supersampled or a turned output.
    ///
    /// `rects` are as [`Gles::scan_out`] takes them, in the buffer's pixels. The pass is made of the whole target,
    /// because each pixel of it reads several of the target, or another place of it.
    ///
    /// # Errors
    ///
    /// [`RenderError::Unavailable`] when the intermediate target cannot be made, and [`RenderError::Failed`] when the
    /// driver refuses an operation.
    pub fn scan_out_downsampled(
        &mut self,
        buffer: &mut ScanBuffer,
        rects: &[Rect],
        orientation: Orientation,
    ) -> Result<(), RenderError> {
        // An HDR output averages its signal into a ten-bit picture; an SDR one its target into an eight-bit one.
        let (source, storage) = match (&self.signal, self.hdr) {
            (Some(signal), Some(_)) => (signal.texture(), Storage::Rgb10A2),
            _ => (self.target.texture(), Storage::Rgba8),
        };
        let averaged = self.shown_target(buffer.framebuffer.size(), storage)?;
        let outcome = self
            .downsample_into(source, &averaged, orientation)
            .and_then(|()| scan_out(&mut self.device, &averaged, &buffer.framebuffer, rects))
            .and_then(|()| self.device.end());
        self.shown = Some(averaged);
        outcome
    }

    /// The target as a display turned by `orientation` shows it at `shown` pixels: [`Gles::capture`] averaged down and
    /// turned on the GPU, with the cursor, which is part of the picture a display shows.
    ///
    /// # Errors
    ///
    /// [`RenderError::Degenerate`] for a size with no pixels, [`RenderError::Unavailable`] when the averaged target
    /// cannot be made, and [`RenderError::Failed`] when the driver refuses the pass or the read.
    pub fn downsampled(&mut self, shown: Size, orientation: Orientation) -> Result<Image, RenderError> {
        if shown.is_empty() {
            return Err(RenderError::Degenerate {
                width: shown.width,
                height: shown.height,
            });
        }
        let storage = self.device.working();
        let framebuffer = self.shown_target(shown, storage)?;
        let source = self.target.texture();
        let outcome = self.downsample_into(source, &framebuffer, orientation).and_then(|()| {
            let mut bytes = self.device.read(&framebuffer)?;
            let stride = shown.width as usize * 4;
            bytes.truncate(stride.saturating_mul(shown.height as usize));
            flip_rows(&mut bytes, stride);
            Image::new(shown, stride, bytes).ok_or(RenderError::Failed)
        });
        self.shown = Some(framebuffer);
        outcome
    }

    /// The target the average of a supersampled output is made in, `shown` pixels of `storage`: the one kept from the
    /// last average when it has that size and storage, a new one otherwise. The caller puts it back in `self.shown`.
    fn shown_target(&mut self, shown: Size, storage: Storage) -> Result<Framebuffer, RenderError> {
        match self.shown.take() {
            Some(framebuffer) if framebuffer.size() == shown && framebuffer.storage() == storage => Ok(framebuffer),
            old => {
                if let Some(old) = old {
                    self.device.release(old);
                }
                self.device.picture_target(shown, storage)
            }
        }
    }

    /// Runs the pass: `source` (the target or the signal, the target's size) is read whole and written over all of
    /// `destination`, turned by `orientation`.
    fn downsample_into(
        &mut self,
        source: Texture,
        destination: &Framebuffer,
        orientation: Orientation,
    ) -> Result<(), RenderError> {
        let Self {
            device, target, passes, ..
        } = self;
        let shown = destination.size();
        let bytes = downsample::DownsampleUniforms::new(target.size(), shown, orientation).bytes();
        device.begin(destination)?;
        device.scissor(None);
        device.blend_replace()?;
        let drawn = device.draw(
            &passes.downsample,
            &bytes,
            Rect::new(0, 0, shown.width, shown.height),
            Some(source),
            QuadPlacement::FLAT,
        );
        device.blend_premultiplied()?;
        device.end()?;
        drawn
    }

    /// Reads the target back as an [`Image`].
    ///
    /// # Errors
    ///
    /// [`RenderError::Failed`] when the driver refuses the read or returns fewer bytes than
    /// the target holds.
    pub fn screenshot(&mut self) -> Result<Image, RenderError> {
        self.capture(false)
    }

    /// Reads the target back as an [`Image`], with the cursor composed in when `with_cursor`.
    ///
    /// # Errors
    ///
    /// [`RenderError::Failed`] when the driver refuses the read or returns fewer bytes than
    /// the target holds, and [`RenderError::Lost`] once a GPU reset lost the context, whose
    /// target holds nothing.
    pub fn capture(&mut self, with_cursor: bool) -> Result<Image, RenderError> {
        self.device.check_reset()?;
        let size = self.physical;
        let mut bytes = self.device.read(&self.target)?;
        let stride = size.width as usize * 4;
        let expected = stride.saturating_mul(size.height as usize);
        if bytes.len() < expected {
            log::warn!(
                area = "render",
                got = bytes.len(),
                expected,
                "the GLES readback is short of the target"
            );
            return Err(RenderError::Failed);
        }
        bytes.truncate(expected);
        // `glReadPixels` starts at the framebuffer's bottom-left corner, so the rows arrive
        // bottom first. An `Image` is top-left first.
        flip_rows(&mut bytes, stride);
        if let (Some(rect), Some(under)) = (
            self.cursor_under_rect.filter(|_| !with_cursor),
            self.cursor_under.as_ref(),
        ) {
            // The pixels the cursor covers, kept on the GPU before it was drawn: read back here, where a capture reads
            // the frame back anyway, and not on every frame.
            let mut kept = self.device.read(under)?;
            if kept.len() < expected {
                return Err(RenderError::Failed);
            }
            kept.truncate(expected);
            flip_rows(&mut kept, stride);
            let x = rect.loc.x as usize * 4;
            let width = rect.size.w as usize * 4;
            for y in rect.loc.y as usize..(rect.loc.y + rect.size.h) as usize {
                let start = y * stride + x;
                bytes[start..start + width].copy_from_slice(&kept[start..start + width]);
            }
        }
        Image::new(size, stride, bytes).ok_or(RenderError::Failed)
    }

    /// Draws every layer of the frame, damage rectangle by damage rectangle.
    fn paint(
        &mut self,
        frame: &OutputFrame,
        scale: Scale,
        damage: &[Rect],
        glass: Option<&LayerParts<'_>>,
    ) -> Result<(), RenderError> {
        self.report_shader_costs(frame);
        self.shaders.clock.next_frame();
        let painted = self.paint_layers(frame, scale, damage, glass);
        // Every texture the frame imported was dropped when `paint_layers` returned, on every path out of it, so their
        // names are given back here, once per frame.
        self.device.collect_textures();
        self.report_shader_costs(frame);
        if matches!(painted, Err(RenderError::Failed | RenderError::Lost)) {
            // A frame that failed may have lost the context, and a program of a lost context draws nothing.
            self.drain_shaders();
        }
        painted
    }

    /// Paints the layers and, for each whose shader or program reads the backdrop, the picture it reads, built first and
    /// given back after.
    fn paint_layers(
        &mut self,
        frame: &OutputFrame,
        scale: Scale,
        damage: &[Rect],
        glass: Option<&LayerParts<'_>>,
    ) -> Result<(), RenderError> {
        let backdrops = self.build_backdrops(frame, scale, damage)?;
        let painted = self.paint_layers_with(frame, scale, damage, glass, &backdrops);
        for backdrop in backdrops
            .into_iter()
            .flat_map(|built| [built.shader, built.program])
            .flatten()
        {
            self.device.give_back(backdrop);
        }
        painted
    }

    /// The pictures each layer whose shader or program reads the backdrop reads, indexed like the frame's layers (a layer
    /// with none, or one this frame does not draw a shader or program on, has none). A program whose backdrop the frame's
    /// own target will hold at the layer's turn ([`Self::program_backdrop_in_target`]) gets no picture here, only the area
    /// the painter copies out of the target then.
    ///
    /// A layer on a 3D placement has none, because no shader is drawn on it. A layer none of the damage reaches has
    /// none either. Past [`MAX_BACKDROP_DEPTH`] nested backdrops the list is empty and a shader or program that needs one
    /// is not drawn.
    fn build_backdrops(
        &mut self,
        frame: &OutputFrame,
        scale: Scale,
        damage: &[Rect],
    ) -> Result<Vec<Backdrops>, RenderError> {
        let mut built: Vec<Backdrops> = Vec::new();
        if self.backdrop_depth >= MAX_BACKDROP_DEPTH
            || !frame
                .layers()
                .iter()
                .any(|layer| reads_backdrop(layer) || program_reads_backdrop(layer))
        {
            return Ok(built);
        }
        for (index, layer) in frame.layers().iter().enumerate() {
            let drawn = layer_model(layer).is_none() && damage.iter().any(|rect| intersects(layer, *rect, scale));
            let shader = if drawn && reads_backdrop(layer) {
                self.backdrop_of(frame, index, scale)
            } else {
                Ok(None)
            };
            let shader = match shader {
                Ok(shader) => shader,
                Err(error) => return Err(self.give_back_backdrops(built, error)),
            };
            let (program, program_from_target) = if drawn && program_reads_backdrop(layer) {
                match self.program_backdrop_in_target(frame, index, scale, damage) {
                    Some(area) => (Ok(None), Some(area)),
                    None => (self.program_backdrop_of(frame, index, scale), None),
                }
            } else {
                (Ok(None), None)
            };
            match program {
                Ok(program) => built.push(Backdrops {
                    shader,
                    program,
                    program_from_target,
                }),
                Err(error) => {
                    built.push(Backdrops {
                        shader,
                        ..Backdrops::default()
                    });
                    return Err(self.give_back_backdrops(built, error));
                }
            }
        }
        Ok(built)
    }

    /// Gives back the pictures built so far, on the way out of a failed [`Self::build_backdrops`], and answers `error`.
    fn give_back_backdrops(&mut self, built: Vec<Backdrops>, error: RenderError) -> RenderError {
        for backdrop in built
            .into_iter()
            .flat_map(|built| [built.shader, built.program])
            .flatten()
        {
            self.device.give_back(backdrop);
        }
        error
    }

    /// The area the program on the layer at `index` reads its backdrop from, when the frame's own target holds exactly
    /// that backdrop when the layer's turn comes, so the painter copies it out of the target there
    /// ([`Painter::backdrop_from_target`]) instead of drawing the layers below a second time
    /// ([`Self::program_backdrop_of`]), which costs a draw per layer below. It does when:
    ///
    /// - every damage rectangle the layer is drawn in holds the whole area (which lies on the output), so all of it is
    ///   painted again, by the layers below, before the layer's turn, and none of it is an earlier frame's pixels;
    /// - no layer below is drawn differently in the backdrop: a secure layer over the area (black in the backdrop, shown
    ///   in the frame) or a layer on a 3D placement (drawn after the flat layers in the frame).
    ///
    /// `None` otherwise, and the layers below are drawn again.
    fn program_backdrop_in_target(
        &self,
        frame: &OutputFrame,
        index: usize,
        scale: Scale,
        damage: &[Rect],
    ) -> Option<Rect> {
        let layers = frame.layers();
        let layer = layers.get(index)?;
        let area = program_area(layer, scale, self.physical)?.area;
        let covered = damage
            .iter()
            .filter(|rect| intersects(layer, **rect, scale))
            .all(|rect| area.is_inside(*rect));
        let plain = layers[..index]
            .iter()
            .all(|below| layer_model(below).is_none() && !(is_secure(below) && intersects(below, area, scale)));
        (covered && plain).then_some(area)
    }

    /// The backdrop a program on the layer at `index` reads: [`OutputFrame::program_input`] drawn and copied, top row first,
    /// into a texture of the program's area (the layer grown by the program's `pad`, clipped to the output), as
    /// [`Self::backdrop_of`] does for a shader. Secure layers are black in it.
    fn program_backdrop_of(
        &mut self,
        frame: &OutputFrame,
        index: usize,
        scale: Scale,
    ) -> Result<Option<Framebuffer>, RenderError> {
        let Some(input) = frame.program_input(index) else {
            return Ok(None);
        };
        let Some(area) = program_area(&frame.layers()[index], scale, self.physical) else {
            return Ok(None);
        };
        #[cfg(test)]
        {
            self.program_backdrops_drawn += 1;
        }
        self.backdrop_over(&input.frame, scale, area.area).map(Some)
    }

    /// The backdrop of the layer at `index`: [`OutputFrame::backdrop_input`] drawn into a target and copied, top row
    /// first, into a texture the size of the layer's own rectangle, which is what `backdrop(uv)` reads. What lies off
    /// the output stays transparent.
    ///
    /// The layers below are drawn into their own output-sized target and never into the frame's: the frame's target
    /// shows secure windows, and the input has them black.
    fn backdrop_of(
        &mut self,
        frame: &OutputFrame,
        index: usize,
        scale: Scale,
    ) -> Result<Option<Framebuffer>, RenderError> {
        let Some(input) = frame.backdrop_input(index) else {
            return Ok(None);
        };
        let region = physical_rect(input.region, scale);
        let quad = Rect::new(
            region.loc.x,
            region.loc.y,
            region.size.w.max(0) as u32,
            region.size.h.max(0) as u32,
        );
        if quad.is_empty() {
            return Ok(None);
        }
        self.backdrop_over(&input.frame, scale, quad).map(Some)
    }

    /// `frame` drawn over `quad` and copied, top row first, into a texture of `quad`'s size.
    fn backdrop_over(&mut self, frame: &OutputFrame, scale: Scale, quad: Rect) -> Result<Framebuffer, RenderError> {
        let mut below = self.device.lease(self.physical)?;
        let texture = match self.device.lease(Size::new(quad.width, quad.height)) {
            Ok(texture) => texture,
            Err(error) => {
                self.device.give_back(below);
                return Err(error);
            }
        };
        let drawn = self.draw_backdrop(frame, scale, quad, &mut below, &texture);
        self.device.give_back(below);
        match drawn {
            Ok(()) => Ok(texture),
            Err(error) => {
                self.device.give_back(texture);
                Err(error)
            }
        }
    }

    /// Draws `frame` over `quad` into `below` and copies that rectangle into `texture`, flipped so its first row is the
    /// top of the layer.
    fn draw_backdrop(
        &mut self,
        frame: &OutputFrame,
        scale: Scale,
        quad: Rect,
        below: &mut Framebuffer,
        texture: &Framebuffer,
    ) -> Result<(), RenderError> {
        self.device.clear(texture, Color::TRANSPARENT);
        let Some(visible) = quad.intersection(Rect::from_size(self.physical)) else {
            return Ok(());
        };
        std::mem::swap(&mut self.target, below);
        self.backdrop_depth += 1;
        let painted = self.paint_layers(frame, scale, &[visible], None);
        self.backdrop_depth -= 1;
        std::mem::swap(&mut self.target, below);
        painted?;
        let within = Rect::new(visible.x - quad.x, visible.y - quad.y, visible.width, visible.height);
        self.device.blit_between(below, texture, visible, within, true)
    }

    /// [`Gles::paint_layers`] with the backdrops its layers read already built.
    fn paint_layers_with(
        &mut self,
        frame: &OutputFrame,
        scale: Scale,
        damage: &[Rect],
        glass: Option<&LayerParts<'_>>,
        backdrops: &[Backdrops],
    ) -> Result<(), RenderError> {
        // Textures first: importing needs the renderer mutably, and a pass borrows it for the
        // whole of the draw.
        let mut textures: Vec<Option<Texture>> = Vec::with_capacity(frame.layers().len());
        // The imported textures own their GL names, so they live until the frame is painted.
        let mut owned: Vec<GlesTexture> = Vec::new();
        for layer in frame.layers() {
            textures.push(match layer {
                Layer::Solid(_) => None,
                Layer::Overlay(overlay) => {
                    let texture = self.import_overlay(overlay.image());
                    let handle = texture.as_ref().and_then(Texture::from_smithay);
                    owned.extend(texture);
                    handle
                }
                // A flat layer no damage rectangle reaches is not drawn, so its pixels are not imported: a client's
                // buffer is not uploaded and a picture is not copied for a frame that leaves them where they were. What
                // is kept of them is still shown, so it stays for the frame that reaches the layer again.
                Layer::Surface(surface)
                    if surface.model.is_none() && !damage.iter().any(|rect| intersects(layer, *rect, scale)) =>
                {
                    if let Some(key) = &surface.content {
                        self.uploads.shown(key.surface);
                        self.conversions.shown(key.surface);
                        self.colour.shown(key.surface);
                    }
                    None
                }
                Layer::Surface(surface) => {
                    #[cfg(test)]
                    {
                        self.surface_imports += 1;
                    }
                    self.import(surface, &mut owned)
                }
            });
        }
        // The overlay is the frame's last layer, so it is drawn after the model pass and the glass.
        let overlay = frame
            .layers()
            .iter()
            .zip(&textures)
            .find_map(|(layer, texture)| match layer {
                Layer::Overlay(overlay) => texture.map(|texture| (overlay, texture)),
                _ => None,
            });
        let background = frame.background();
        // The cursor is imported like the overlay: the texture owns the GL name until the frame is painted.
        let cursor_texture = frame.cursor().and_then(|cursor| self.import_overlay(cursor.image()));
        let cursor = frame
            .cursor()
            .zip(cursor_texture.as_ref().and_then(Texture::from_smithay));
        let Self {
            device,
            target,
            scratch,
            passes,
            shaders,
            physical,
            cursor_under,
            cursor_under_rect,
            ..
        } = self;
        let output: Rectangle<i32, Physical> =
            Rectangle::new((0, 0).into(), (physical.width as i32, physical.height as i32).into());
        let cursor_rect = frame
            .cursor()
            .and_then(|cursor| physical_rect(cursor.dst(), scale).intersection(output));
        *cursor_under_rect = cursor_rect;
        // The kept pixels are the output's size, so they sit where they sat in the target and a capture copies them as
        // it copies the frame. Made when a cursor is first drawn, and again after a resize.
        if cursor_rect.is_some() && cursor_under.as_ref().is_none_or(|under| under.size() != *physical) {
            if let Some(old) = cursor_under.take() {
                device.release(old);
            }
            *cursor_under = Some(device.target(*physical)?);
        }
        let order = spatial_order(frame.layers(), *physical, scale);
        device.begin(target)?;
        let backdrop_of = |index: usize| {
            backdrops
                .get(index)
                .map_or(LayerBackdrops::default(), |built| LayerBackdrops {
                    shader: built.shader.as_ref().map(Framebuffer::texture),
                    program: built.program.as_ref().map(Framebuffer::texture),
                })
        };
        let mut painter = Painter {
            device,
            target,
            scratch,
            passes,
            shaders: Some(shaders),
            timings: Some(frame.shader_timings().clone()),
            user_bytes: Vec::new(),
            physical: *physical,
            scale,
            background,
            bytes: Vec::new(),
            clip: Rect::new(0, 0, 0, 0),
            cursor_under: cursor_under.as_ref(),
            canvas: None,
        };
        for rect in damage {
            painter.clip = *rect;
            painter.device.scissor(Some(*rect));
            painter.background(*rect)?;
            for (index, layer) in frame.layers().iter().enumerate() {
                if layer_model(layer).is_some() || !intersects(layer, *rect, scale) {
                    continue;
                }
                let texture = textures.get(index).and_then(|texture| *texture);
                let mut layer_backdrops = backdrop_of(index);
                // Taken before the layer draws anything of its own (its shadow, its blur), as the layers below alone.
                let copied = match backdrops.get(index).and_then(|built| built.program_from_target) {
                    Some(area) => Some(painter.backdrop_from_target(area)?),
                    None => None,
                };
                if let Some(picture) = &copied {
                    layer_backdrops.program = Some(picture.texture());
                }
                let drawn = painter.layer(layer, texture, QuadPlacement::FLAT, layer_backdrops);
                if let Some(picture) = copied {
                    painter.device.give_back(picture);
                }
                drawn?;
            }
            if !order.is_empty() {
                painter.device.clear_depth(painter.target);
            }
            for (index, placement) in &order {
                let layer = &frame.layers()[*index];
                let texture = textures.get(*index).and_then(|texture| *texture);
                painter.layer(layer, texture, *placement, LayerBackdrops::default())?;
            }
            if let Some(parts) = glass {
                painter.draw_parts(parts, None, QuadPlacement::FLAT)?;
            }
            if let Some((overlay, texture)) = overlay {
                painter.overlay(overlay, texture)?;
            }
            if let Some((cursor, texture)) = cursor {
                if let Some(dst) = cursor_rect {
                    let damaged: Rectangle<i32, Physical> =
                        Rectangle::new((rect.x, rect.y).into(), (rect.width as i32, rect.height as i32).into());
                    if let Some(captured) = damaged.intersection(dst) {
                        painter.capture_under(captured)?;
                    }
                }
                painter.overlay(cursor, texture)?;
            }
        }
        painter.finish()?;
        // The view and the colour matrix act on the finished output, so they run after every layer is drawn: the damage
        // is copied into scratch, then the view pass samples that copy over it. A frame with neither is skipped and
        // draws as it always did.
        let view = frame.view();
        let matrix = frame.colour_matrix();
        if view::is_active(view, matrix) {
            painter.draw_view(view, matrix, damage)?;
        }
        Ok(())
    }

    /// Draws a texture the test made, through the surface pass.
    ///
    /// A client-buffer layer needs a live `wl_shm` client to test, which is the session
    /// tests' job; this is the seam that lets the surface pass — its texture mapping, its
    /// premultiplied tint and its corner clip — be probed without one.
    #[cfg(test)]
    fn draw_texture(
        &mut self,
        texture: Texture,
        quad: Rect,
        src: [f32; 4],
        tint: Color,
        corner: f32,
    ) -> Result<(), RenderError> {
        let physical = self.physical;
        self.device.begin(&self.target)?;
        self.device
            .scissor(Some(Rect::new(0, 0, physical.width, physical.height)));
        let uniforms = Uniforms::surface(quad, src, tint, 1.0, corner);
        let mut bytes = Vec::new();
        self.passes.surface.pack(&uniforms, &mut bytes);
        self.device
            .draw(&self.passes.surface, &bytes, quad, Some(texture), QuadPlacement::FLAT)?;
        self.device.scissor(None);
        self.device.end()?;
        self.draws = self.draws.saturating_add(1);
        Ok(())
    }

    /// The texture the surface pass samples for a surface layer: its pixels ([`Self::import_pixels`]) in the output's
    /// working space, converted once per commit when they mean something else (`colour.rs`). A View's picture is drawn
    /// in the working space already.
    fn import(&mut self, surface: &Surface, owned: &mut Vec<GlesTexture>) -> Option<Texture> {
        let texture = self.import_pixels(surface, owned)?;
        if matches!(surface.source, SurfaceSource::View(_)) {
            return Some(texture);
        }
        Some(self.in_working_space(texture, surface.source.colour(), surface.content.as_deref()))
    }

    /// Imports a surface layer's pixels: its client buffer, the snapshot a closing window keeps once the client has let
    /// the buffer go, or a buffer node's picture. The texture is pushed to `owned`, which keeps its GL name alive until
    /// the frame is painted. A layer whose pixels carry a [`ContentKey`] keeps its texture between frames and uploads
    /// only what its commits change (`uploads.rs`). The surface pass clamps every texture to its edge, so a picture
    /// stretched over its node is sampled as `SurfaceSource::Picture` asks.
    fn import_pixels(&mut self, surface: &Surface, owned: &mut Vec<GlesTexture>) -> Option<Texture> {
        let key = surface.content.as_deref();
        let texture = match &surface.source {
            // A single-pixel buffer has no pool for Smithay's shared-memory import: its one pixel is uploaded once as a
            // bitmap, which the surface pass stretches over the layer as it does any texture.
            SurfaceSource::Buffer(buffer) if gnoblin_render_frame::shm::single_pixel(buffer).is_some() => {
                self.single_pixel_texture(buffer)?
            }
            SurfaceSource::Buffer(buffer) => self.shm_texture(buffer, key)?,
            SurfaceSource::Snapshot(image) | SurfaceSource::Picture(image) => self.picture_texture(image, key)?,
            // The picture of a View is the texture this renderer drew from the scene the frame carries.
            SurfaceSource::View(_) => return self.view_source(surface),
            // An RGB buffer is sampled where it is: the texture is the driver's view of the client's memory, so nothing
            // is copied, and Smithay's cache on the buffer keeps it across frames. A YUV buffer is drawn once per commit
            // into an RGBA picture the surface pass samples (`dmabuf.rs`).
            SurfaceSource::Dmabuf(dmabuf) => {
                let (texture, handle) = self.dmabuf_texture(dmabuf, key)?;
                owned.extend(texture);
                return Some(handle);
            }
        };
        let handle = Texture::from_smithay(&texture);
        // The texture owns the GL name: dropped here, the name would be queued for deletion and a collection before the
        // frame is painted would delete it from under the pass.
        owned.push(texture);
        handle
    }

    /// The texture of a client's shared-memory buffer: with a `key`, the one kept for its surface, as it is when it holds
    /// the commit and with the commit's damage written into it when it holds the commit before; otherwise the buffer
    /// uploaded whole, and kept when there is a key.
    fn shm_texture(&mut self, buffer: &WlBuffer, key: Option<&ContentKey>) -> Option<GlesTexture> {
        let keyed = key.zip(gnoblin_render_frame::shm::shape(buffer).ok().map(Shape::Shm));
        if let Some((key, shape)) = keyed {
            match self.uploads.plan(key, shape) {
                Plan::Keep(texture) => return Some(texture),
                Plan::Write(texture, damage) => {
                    if self.device.write_shm(&texture, buffer, &damage).is_ok() {
                        self.uploads.written(key);
                        return Some(texture);
                    }
                    // What the texture holds is not known: the buffer is uploaded whole below.
                    self.uploads.forget(key.surface);
                }
                Plan::Whole => {}
            }
        }
        let texture = self
            .device
            .renderer()
            .import_shm_buffer(buffer, None, &[])
            .map_err(|error| {
                log::warn!(
                    area = "render",
                    ?error,
                    "a client buffer could not be imported; the layer is skipped"
                );
            })
            .ok()?;
        if let Some((key, shape)) = keyed {
            self.uploads.keep(key, shape, texture.clone());
        }
        Some(texture)
    }

    /// The texture of a snapshot or a picture: with a `key`, the one kept for its surface, as it is when it holds the
    /// commit and with the commit's damage written into it when it holds the commit before; otherwise the picture
    /// copied whole, and kept when there is a key.
    fn picture_texture(&mut self, image: &Image, key: Option<&ContentKey>) -> Option<GlesTexture> {
        let shape = Shape::Picture(image.size());
        if let Some(key) = key {
            match self.uploads.plan(key, shape) {
                Plan::Keep(texture) => return Some(texture),
                Plan::Write(texture, damage) => {
                    if self.device.write_picture(&texture, image, &damage).is_ok() {
                        self.uploads.written(key);
                        return Some(texture);
                    }
                    // What the texture holds is not known: the picture is uploaded whole below.
                    self.uploads.forget(key.surface);
                }
                Plan::Whole => {}
            }
        }
        let texture = self.import_overlay(image)?;
        if let Some(key) = key {
            self.uploads.keep(key, shape, texture.clone());
        }
        Some(texture)
    }

    /// The texture of a single-pixel buffer: the one kept for it, or its pixel uploaded now and kept while the buffer
    /// lives. Buffers the client has destroyed are let go of first.
    fn single_pixel_texture(&mut self, buffer: &WlBuffer) -> Option<GlesTexture> {
        self.single_pixels.retain(|(kept, _)| kept.is_alive());
        if let Some((_, texture)) = self.single_pixels.iter().find(|(kept, _)| kept == buffer) {
            return Some(texture.clone());
        }
        let image = gnoblin_render_frame::shm::readback(buffer).ok()?;
        let texture = self.import_overlay(&image)?;
        self.single_pixels.push((buffer.clone(), texture.clone()));
        Some(texture)
    }

    /// Imports the overlay's premultiplied pixels as a texture.
    ///
    /// An import failure is logged and the overlay is skipped for this frame, the same way a
    /// client buffer is.
    fn import_overlay(&mut self, image: &Image) -> Option<GlesTexture> {
        let size = image.size();
        let texture = self
            .device
            .renderer()
            .import_memory(
                image.data(),
                READBACK_FORMAT,
                (size.width as i32, size.height as i32).into(),
                false,
            )
            .map_err(|error| {
                log::warn!(
                    area = "render",
                    ?error,
                    "the overlay could not be imported; it is not drawn"
                );
            })
            .ok()?;
        Some(texture)
    }
}

/// One layer's geometry and paint: a layer of the frame, or the glass a test draws over it.
#[derive(Clone, Copy)]
struct LayerParts<'a> {
    /// The physical rectangle the layer covers.
    quad: Rect,
    radius: f32,
    /// The physical rectangle the corner radius rounds, the shadow follows when it asks for the frame and a
    /// border runs along, when the layer is one part of a larger frame. `None` is `quad`.
    silhouette: Option<Rect>,
    effects: &'a gnoblin_render::Effects,
    colour: Option<Color>,
    tint: Color,
    opacity: f32,
    src: TextureMap,
    /// The picture a shader on the layer reads with `backdrop(uv)`, built by [`Gles::build_backdrops`].
    backdrop: Option<Texture>,
    /// The picture a program on the layer reads as its `backdrop` input, built by [`Gles::build_backdrops`].
    program_backdrop: Option<Texture>,
}

/// The pictures [`Gles::build_backdrops`] made for one layer: a shader's backdrop and a program's, or, for a program
/// whose backdrop the frame's target holds at the layer's turn, the area the painter copies it from there.
#[derive(Default)]
struct Backdrops {
    shader: Option<Framebuffer>,
    program: Option<Framebuffer>,
    program_from_target: Option<Rect>,
}

/// The textures of a layer's [`Backdrops`], as the painter reads them.
#[derive(Clone, Copy, Default)]
struct LayerBackdrops {
    shader: Option<Texture>,
    program: Option<Texture>,
}

/// One frame's mutable state, so a pass's parameters stay a method's arguments.
struct Painter<'a> {
    device: &'a mut GlContext,
    target: &'a Framebuffer,
    scratch: &'a mut Option<[Framebuffer; 2]>,
    passes: &'a mut Passes,
    /// The user shader programs, or `None` where a shader is not drawn: inside a View, whose layers are drawn through
    /// an eye's viewport that a shader's intermediate pictures would lose.
    shaders: Option<&'a mut UserShaders>,
    /// Where the frame's shader draws report their cost, for the watchdog.
    timings: Option<ShaderTimings>,
    /// The packed `gnoblin_user` block of the draw in progress, reused across draws.
    user_bytes: Vec<u8>,
    physical: Size,
    scale: Scale,
    background: Color,
    /// The packed uniforms of the pass in progress, reused across passes.
    bytes: Vec<u8>,
    /// The damage rectangle every pass is scissored to.
    clip: Rect,
    /// The target the pixels under the cursor are kept in before it is drawn, for a capture without it; `None` where no
    /// cursor is drawn.
    cursor_under: Option<&'a Framebuffer>,
    /// The picture of a filtered layer while its pieces are drawn into it, in place of the frame's target.
    canvas: Option<Framebuffer>,
}
impl Painter<'_> {
    /// Fills the damage rectangle with the frame's background.
    fn background(&mut self, rect: Rect) -> Result<(), RenderError> {
        let Self {
            device,
            passes,
            background,
            bytes,
            ..
        } = self;
        let uniforms = Uniforms::solid(rect, *background, Color::WHITE, 1.0);
        passes.solid.pack(&uniforms, bytes);
        device.draw(&passes.solid, bytes, rect, None, QuadPlacement::FLAT)
    }

    /// Draws a layer: its shadow, its backdrop effect, then its own pixels.
    ///
    /// A layer with a program is drawn as a group. The program's glass and the layer's pixels are composed at full
    /// opacity inside the group, and the finished group is faded over the frame by the layer's opacity, so the glass
    /// fades with the layer as a browser's `backdrop-filter` does under `opacity`.
    fn layer(
        &mut self,
        layer: &Layer,
        texture: Option<Texture>,
        placement: QuadPlacement,
        backdrops: LayerBackdrops,
    ) -> Result<(), RenderError> {
        let (dst, corner_radius, silhouette, effects, colour, tint, opacity, src) = match layer {
            Layer::Solid(solid) => (
                solid.dst,
                solid.corner_radius,
                solid.silhouette,
                &solid.effects,
                Some(solid.colour),
                solid.tint,
                1.0,
                TextureMap::WHOLE,
            ),
            Layer::Surface(surface) => (
                surface.dst,
                surface.corner_radius,
                surface.silhouette,
                &surface.effects,
                None,
                surface.tint,
                surface.opacity,
                texture.map_or(TextureMap::WHOLE, |texture| texture_mapping(surface, texture)),
            ),
            // The overlay has its own pass, so no layer loop draws it.
            Layer::Overlay(_) => return Ok(()),
        };
        // A surface whose pixels could not be imported draws nothing: the rest of the frame still appears, and a
        // pass that sampled no texture would paint a flat colour over the layer's place.
        if matches!(layer, Layer::Surface(_)) && texture.is_none() {
            return Ok(());
        }
        let dst = physical_rect(dst, self.scale);
        let quad = Rect::new(dst.loc.x, dst.loc.y, dst.size.w.max(0) as u32, dst.size.h.max(0) as u32);
        if quad.is_empty() {
            return Ok(());
        }
        let silhouette = silhouette.map(|shape| {
            let shape = physical_rect(shape, self.scale);
            Rect::new(
                shape.loc.x,
                shape.loc.y,
                shape.size.w.max(0) as u32,
                shape.size.h.max(0) as u32,
            )
        });
        let radius = (corner_radius * self.scale.as_f64() as f32).clamp(0.0, MAX_RADIUS);
        self.draw_parts(
            &LayerParts {
                quad,
                radius,
                silhouette,
                effects,
                colour,
                tint,
                opacity,
                src,
                backdrop: backdrops.shader,
                program_backdrop: backdrops.program,
            },
            texture,
            placement,
        )
    }

    /// Draws one layer's parts: its shadows, its program's group, then its own pixels, in the order `effects.rs` states.
    fn draw_parts(
        &mut self,
        parts: &LayerParts<'_>,
        texture: Option<Texture>,
        placement: QuadPlacement,
    ) -> Result<(), RenderError> {
        let LayerParts {
            quad,
            radius,
            silhouette,
            effects,
            colour,
            tint,
            opacity,
            src,
            backdrop,
            program_backdrop,
        } = *parts;
        // The shape the corner radius rounds, the shadow follows when it asks for the frame and a border runs
        // along: the layer's silhouette when it is one part of a larger frame, else its own quad. A layer drawn
        // through a model matrix states its silhouette on its own plane, against its own rectangle, so the same
        // shape is drawn there.
        let flat = placement.clip.is_none();
        let shape = silhouette.unwrap_or(quad);
        let rounded_to = silhouette.filter(|_| radius > 0.0);
        let ready = if flat {
            self.ready_shaders(effects, backdrop.is_some())
        } else {
            Vec::new()
        };
        let filter = effect::filter_of(effects);
        // A filter that blurs is drawn as a picture of the layer's pieces; a grade is put on each piece as it is drawn.
        let picture = flat && filter.blur > 0.0;
        let paint = EffectLayer {
            quad,
            shape,
            radius,
            rounded_to,
            colour,
            texture,
            src,
            tint,
            placement,
            mesh: effects.mesh(),
            backdrop,
            ready: &ready,
            effects,
            grade: if flat && !picture {
                effect::grade_of(&filter)
            } else {
                Grade::IDENTITY
            },
        };
        if !flat {
            // On a layer a matrix places, what lies on the layer's own plane is drawn on that plane: its shadows,
            // backgrounds, inset shadows, pixels and borders. A filter, a shader and a program work on pictures of the
            // flat output, so they are left out and the node's `skipped` list names them `unsupported-effect-on-3d`.
            // Only the layer's own pixels write depth: a shadow or a background drawn first on the same plane would
            // otherwise fail the opaque pixels' `LESS` test. What lies around them is tested like a transparent layer.
            let around = EffectLayer {
                placement: QuadPlacement {
                    depth: match placement.depth {
                        Depth::Opaque => Depth::Transparent,
                        depth => depth,
                    },
                    ..placement
                },
                ..paint
            };
            self.shadows(&around, opacity)?;
            self.backgrounds(&around, opacity)?;
            self.inset_shadows(&around, opacity)?;
            self.content(&paint, opacity, false)?;
            return self.borders(&around, opacity);
        }
        if !picture {
            self.shadows(&paint, opacity)?;
        }
        let grouped = match effects.program() {
            Some(program) => {
                // A bent layer's group is drawn flat and bent once as it is composed (`fade_group`), so its glass, its
                // pixels and the corner the group is cut to bend together. A pixel of the damage may then read the
                // group anywhere over the layer's visible quad, so the group is drawn whole there.
                let damage = self.clip;
                let inner = EffectLayer { mesh: None, ..paint };
                if paint.mesh.is_some()
                    && let Some(visible) = quad.intersection(Rect::from_size(self.physical))
                {
                    self.clip = visible;
                }
                let drawn = self.draw_group(&inner, program, program_backdrop, !picture);
                self.clip = damage;
                // A grouped layer is drawn at full opacity into its group, which then fades as one.
                let grouped = drawn?;
                if grouped {
                    self.fade_group(&paint, opacity)?;
                }
                grouped
            }
            None => false,
        };
        if picture {
            // The glass was drawn first, outside the picture, so the filter does not blur it.
            return self.picture(&paint, &filter, opacity);
        }
        if !grouped {
            self.backgrounds(&paint, opacity)?;
            self.inset_shadows(&paint, opacity)?;
            self.content(&paint, opacity, false)?;
        }
        // A border is a stroke over everything else, outside the group the glass's corner clip cuts.
        self.borders(&paint, opacity)
    }

    /// Draws a layer's program into its group and, with `pieces`, the layer's backgrounds, inset shadows and pixels over
    /// the glass, at full opacity; reports whether the program drew, which is whether there is a group to compose.
    fn draw_group(
        &mut self,
        paint: &EffectLayer<'_>,
        program: &gnoblin_render::Program,
        backdrop: Option<Texture>,
        pieces: bool,
    ) -> Result<bool, RenderError> {
        if !self.program(paint, program, backdrop)? {
            return Ok(false);
        }
        if pieces {
            self.enter_group()?;
            self.backgrounds(paint, 1.0)?;
            self.inset_shadows(paint, 1.0)?;
            self.content(paint, 1.0, true)?;
        }
        Ok(true)
    }

    /// The shader passes of `effects` this frame can draw, in list order: each one's program is compiled the first time
    /// its source is met and kept, and a source that does not compile is a pass left undrawn with its reason reported
    /// (`shader: compile-failed` in the node's `skipped` list), so the layer still draws.
    ///
    /// A pass that reads the backdrop needs `has_backdrop`; without one (the layer is nested too deep in backdrops, or
    /// the picture could not be made) it is left undrawn as `shader: backdrop-unavailable`.
    fn ready_shaders<'e>(&mut self, effects: &'e gnoblin_render::Effects, has_backdrop: bool) -> Vec<&'e ShaderPass> {
        let Self {
            device,
            shaders,
            timings,
            ..
        } = self;
        let Some(shaders) = shaders.as_deref_mut() else {
            return Vec::new();
        };
        let mut ready = Vec::new();
        for pass in effects.passes() {
            let Pass::Shader(pass) = pass else {
                continue;
            };
            let key = pass.key();
            if pass.backdrop() && !has_backdrop {
                if let Some(timings) = timings.as_ref() {
                    timings.record_refused(key, "backdrop-unavailable");
                }
                continue;
            }
            if !shaders.cache.contains(key) {
                let program = program::link_user(device, pass.source(), pass.backdrop());
                if let Err(error) = &program {
                    log::warn!(
                        area = "render",
                        %error,
                        shader = key.get(),
                        "a user shader does not compile; the layer is drawn without it"
                    );
                }
                if let Some((evicted_key, evicted)) = shaders.cache.insert(key, program) {
                    shaders.clock.forget(evicted_key);
                    if let Ok(evicted) = evicted {
                        device.delete_program(evicted);
                    }
                }
            }
            match shaders.cache.get(key) {
                Some(Ok(_)) => ready.push(pass),
                Some(Err(_)) => {
                    if let Some(timings) = timings.as_ref() {
                        timings.record_refused(key, "compile-failed");
                    }
                }
                None => {}
            }
        }
        ready
    }

    /// Draws a layer's own pixels through its shader passes: each pass but the last draws into a picture the size of the
    /// layer, which the next reads as the node's colour, and the last draws into the frame with the layer's tint,
    /// opacity and rounded corners.
    fn draw_shaded(&mut self, ready: &[&ShaderPass], node: &Shaded) -> Result<(), RenderError> {
        let Some((last, earlier)) = ready.split_last() else {
            return Ok(());
        };
        // The node's own colour is a texture: the layer's pixels, or for a solid the one pixel of its colour.
        let (mut input, mut src) = match (node.colour, node.texture) {
            (Some(colour), _) => (self.device.swatch(premultiplied_bytes(colour))?, TextureMap::WHOLE),
            (None, Some(texture)) => (texture, node.src),
            (None, None) => return Ok(()),
        };
        let mut leased: Vec<Framebuffer> = Vec::new();
        let drawn = self
            .shade_earlier(earlier, node, &mut input, &mut src, &mut leased)
            .and_then(|()| {
                if node.grouped {
                    self.enter_group()?;
                } else if !leased.is_empty() {
                    // The pictures were drawn into other targets, so the canvas is bound again.
                    self.rebind_canvas()?;
                }
                let mut uniforms = Uniforms::surface(node.quad, src, node.tint, node.opacity, node.radius);
                uniforms.grade = node.grade.to_array();
                if let Some(frame) = node.rounded_to {
                    uniforms.round_to(frame);
                }
                self.shader_draw(last, &uniforms, input, node.backdrop, node.quad)
            });
        for picture in leased {
            self.device.give_back(picture);
        }
        drawn
    }

    /// Draws the passes before the last, each into a picture of the layer's size with the identity tint, opacity and
    /// corner. `input` and `src` become the last picture and how to read it; the pictures are pushed to `leased`, for
    /// the caller to give back on every path.
    fn shade_earlier(
        &mut self,
        earlier: &[&ShaderPass],
        node: &Shaded,
        input: &mut Texture,
        src: &mut TextureMap,
        leased: &mut Vec<Framebuffer>,
    ) -> Result<(), RenderError> {
        let size = Size::new(node.quad.width, node.quad.height);
        let local = Rect::from_size(size);
        for pass in earlier {
            leased.push(self.device.lease(size)?);
            let Some(picture) = leased.last() else {
                return Err(RenderError::Failed);
            };
            self.device.begin(picture)?;
            self.device.blend_replace()?;
            let uniforms = Uniforms::surface(local, *src, Color::WHITE, 1.0, 0.0);
            let drawn = self.shader_draw(pass, &uniforms, *input, node.backdrop, local);
            self.device.blend_premultiplied()?;
            drawn?;
            *input = picture.texture();
            // A target's texture starts at its bottom row, and the picture is upright: the earlier pass turned it.
            *src = flipped_mapping(local, size).into();
        }
        Ok(())
    }

    /// One shader draw: the pass's program over `quad`, reading `input` as the node's colour.
    ///
    /// The draw is measured without waiting for it ([`timing`]): a query or a fence is started around it, and the result
    /// is reported by a later [`Gles::report_shader_costs`], when the driver has it.
    fn shader_draw(
        &mut self,
        pass: &ShaderPass,
        uniforms: &Uniforms,
        input: Texture,
        backdrop: Option<Texture>,
        quad: Rect,
    ) -> Result<(), RenderError> {
        let Self {
            device,
            shaders,
            bytes,
            user_bytes,
            ..
        } = self;
        let Some(shaders) = shaders.as_deref_mut() else {
            return Ok(());
        };
        let time = shaders.started.elapsed().as_secs_f32();
        let key = pass.key();
        let Some(Ok(program)) = shaders.cache.get(key) else {
            return Ok(());
        };
        program.pack(uniforms, bytes);
        UserBlock::new(pass.params_padded(), time).pack(user_bytes);
        let user = UserInputs {
            block: &user_bytes[..],
            backdrop: backdrop.filter(|_| pass.backdrop()),
        };
        let started = shaders.clock.begin(device, key);
        let drawn = device.draw_with(program, bytes, Some(user), quad, Some(input), QuadPlacement::FLAT);
        shaders.clock.end(device, started, key, Instant::now());
        drawn
    }

    /// Keeps the pixels of `rect` before the cursor is drawn over them: copied on the GPU from the target into the same
    /// rectangle of `cursor_under`, so the frame never waits for the GPU. A capture without the cursor reads them there.
    fn capture_under(&mut self, rect: Rectangle<i32, Physical>) -> Result<(), RenderError> {
        let Some(under) = self.cursor_under else {
            return Ok(());
        };
        let rect = Rect::new(
            rect.loc.x,
            rect.loc.y,
            rect.size.w.max(0) as u32,
            rect.size.h.max(0) as u32,
        );
        self.device.copy(self.target, under, rect)?;
        // The copy leaves no framebuffer bound; the cursor is drawn next, into the target.
        self.device.bind(self.target)
    }

    /// The overlay, above every layer and below the cursor.
    fn overlay(&mut self, overlay: &Overlay, texture: Texture) -> Result<(), RenderError> {
        let dst = physical_rect(overlay.dst(), self.scale);
        let quad = Rect::new(dst.loc.x, dst.loc.y, dst.size.w.max(0) as u32, dst.size.h.max(0) as u32);
        if quad.is_empty() {
            return Ok(());
        }
        let Self {
            device, passes, bytes, ..
        } = self;
        let uniforms = Uniforms::surface(quad, [0.0, 0.0, 1.0, 1.0], Color::WHITE, 1.0, 0.0);
        passes.surface.pack(&uniforms, bytes);
        device.draw(&passes.surface, bytes, quad, Some(texture), QuadPlacement::FLAT)
    }

    /// Starts the layer's group: the layer's own pixels are drawn over the program's glass it holds.
    fn enter_group(&mut self) -> Result<(), RenderError> {
        let Self {
            device, scratch, clip, ..
        } = self;
        let Some([group, _]) = scratch.as_mut() else {
            return Err(RenderError::Failed);
        };
        device.begin(group)?;
        device.scissor(Some(*clip));
        Ok(())
    }

    /// Composes the finished group over the frame at the layer's opacity, `group * opacity +
    /// frame * (1 - opacity)`, so the glass and the layer's pixels fade together. The group holds the layer flat, and a
    /// bent layer's is composed through its mesh, so the layer bends once, its glass and its corners with it.
    fn fade_group(&mut self, paint: &EffectLayer<'_>, opacity: f32) -> Result<(), RenderError> {
        let Some(rect) = paint
            .quad
            .intersection(Rect::new(0, 0, self.physical.width, self.physical.height))
        else {
            return Ok(());
        };
        let cells = paint.cells(rect, self.scale.as_f64() as f32);
        let Self {
            device,
            target,
            scratch,
            passes,
            bytes,
            physical,
            clip,
            ..
        } = self;
        let Some([group, _]) = scratch.as_ref() else {
            return Err(RenderError::Failed);
        };
        device.begin(target)?;
        device.scissor(Some(*clip));
        // The group holds the program's glass, which fills its whole quad, so the corner is cut here, from the
        // layer's own radius and silhouette, rather than leaving the glass square behind a rounded window. The group
        // goes over the frame like any premultiplied pass, at the layer's opacity and the corner's coverage, so where the
        // corner cuts it the frame shows as it was: a blend that ignored the coverage would darken or clear it.
        let mut uniforms = Uniforms::surface(
            rect,
            flipped_mapping(rect, *physical),
            Color::WHITE,
            opacity,
            paint.radius,
        );
        if let Some(frame) = paint.rounded_to {
            uniforms.round_to(frame);
        }
        passes.surface.pack(&uniforms, bytes);
        device.draw_cells(
            &passes.surface,
            bytes,
            None,
            rect,
            Some(group.texture()),
            QuadPlacement::FLAT,
            &cells,
        )
    }

    /// The two scratch targets a blur needs, made on first use and after a resize.
    fn ensure_scratch(&mut self) -> Result<(), RenderError> {
        let current = self.scratch.as_ref().map(|[first, _]| first.size());
        if current == Some(self.physical) {
            return Ok(());
        }
        let first = self.device.target(self.physical)?;
        let second = self.device.target(self.physical)?;
        *self.scratch = Some([first, second]);
        Ok(())
    }

    /// Lifts the scissor and sends the frame to the driver.
    fn finish(&mut self) -> Result<(), RenderError> {
        let Self { device, .. } = self;
        device.scissor(None);
        device.end()
    }

    /// Applies the magnified view and colour matrix to the `damage` of the output, which is all of it when the view
    /// magnifies ([`Gles::compose`]).
    ///
    /// The damage is copied to the first scratch target, then the view pass draws over it with blending replaced, so
    /// each pixel is the copy's pixel at its source position rather than a blend over the pixel already there. A pixel
    /// two rectangles of the damage share is copied and drawn twice from the same copy, so it is still filtered once.
    fn draw_view(
        &mut self,
        view: Option<View>,
        matrix: Option<ColourMatrix>,
        damage: &[Rect],
    ) -> Result<(), RenderError> {
        let Self {
            device,
            target,
            scratch,
            passes,
            bytes,
            physical,
            ..
        } = self;
        // The scratch targets are the output's size; a resize drops them, so make them again here.
        if scratch.as_ref().map(|[first, _]| first.size()) != Some(*physical) {
            let first = device.target(*physical)?;
            let second = device.target(*physical)?;
            **scratch = Some([first, second]);
        }
        let Some([first, _]) = scratch.as_mut() else {
            return Err(RenderError::Failed);
        };
        for rect in damage {
            device.copy(target, first, *rect)?;
        }
        let full = Rect::new(0, 0, physical.width, physical.height);
        device.begin(target)?;
        device.blend_replace()?;
        *bytes = view::ViewUniforms::new(view, matrix, physical.width, physical.height).bytes();
        let mut drawn = Ok(());
        for rect in damage {
            device.scissor(Some(*rect));
            drawn = device.draw(&passes.view, bytes, full, Some(first.texture()), QuadPlacement::FLAT);
            if drawn.is_err() {
                break;
            }
        }
        device.scissor(None);
        device.blend_premultiplied()?;
        device.end()?;
        drawn
    }
}

impl Passes {
    /// Compiles the effect programs.
    fn new(device: &mut GlContext) -> Result<Self, RenderError> {
        Ok(Self {
            solid: program::link(device, shaders::VERTEX, shaders::SOLID)?,
            surface: program::link(device, shaders::VERTEX, shaders::SURFACE)?,
            shadow: program::link(device, shaders::VERTEX, shaders::SHADOW)?,
            border: program::link(device, shaders::VERTEX, shaders::BORDER)?,
            inset_shadow: program::link(device, shaders::VERTEX, shaders::INSET_SHADOW)?,
            blur: program::link(device, shaders::VERTEX, shaders::BLUR)?,
            view: program::link(device, shaders::VERTEX, shaders::VIEW)?,
            downsample: program::link(device, shaders::VERTEX, shaders::DOWNSAMPLE)?,
            yuv: program::link_blocks(device, shaders::VERTEX, shaders::YUV, 2)?,
            colour: program::link(device, shaders::VERTEX, shaders::COLOUR)?,
        })
    }
}

/// What [`Painter::draw_shaded`] needs of a layer: the quad and the paint [`Painter::draw_parts`] would have drawn.
struct Shaded {
    quad: Rect,
    /// The solid's colour, straight; `None` for a layer of pixels.
    colour: Option<Color>,
    texture: Option<Texture>,
    src: TextureMap,
    tint: Color,
    /// The opacity the draw carries: the group's 1 when the layer is drawn into a group, else the layer's own.
    opacity: f32,
    radius: f32,
    rounded_to: Option<Rect>,
    backdrop: Option<Texture>,
    /// The filter's grade, which the last pass puts on its result.
    grade: Grade,
    /// Whether the layer is drawn into its program's group, which the last pass binds.
    grouped: bool,
}

/// Whether a layer has a shader pass that samples the backdrop.
fn reads_backdrop(layer: &Layer) -> bool {
    let effects = match layer {
        Layer::Solid(solid) => &solid.effects,
        Layer::Surface(surface) => &surface.effects,
        Layer::Overlay(_) => return false,
    };
    effects
        .passes()
        .iter()
        .any(|pass| matches!(pass, Pass::Shader(shader) if shader.backdrop()))
}

/// The effects a layer carries, none for the overlay.
fn effects_of(layer: &Layer) -> Option<&gnoblin_render::Effects> {
    match layer {
        Layer::Solid(solid) => Some(&solid.effects),
        Layer::Surface(surface) => Some(&surface.effects),
        Layer::Overlay(_) => None,
    }
}

/// Whether the layer's program reads the backdrop, so [`Gles::build_backdrops`] makes it one.
fn program_reads_backdrop(layer: &Layer) -> bool {
    effects_of(layer)
        .and_then(gnoblin_render::Effects::program)
        .is_some_and(|program| program.reads(gnoblin_render::PassInput::Backdrop))
}

/// Where the layer's program draws its pictures on an output of `physical` pixels, none when it has no program or the area
/// is off the output.
fn program_area(layer: &Layer, scale: Scale, physical: Size) -> Option<effect::ProgramArea> {
    let program = effects_of(layer).and_then(gnoblin_render::Effects::program)?;
    let dst = match layer {
        Layer::Solid(solid) => solid.dst,
        Layer::Surface(surface) => surface.dst,
        Layer::Overlay(_) => return None,
    };
    let dst = physical_rect(dst, scale);
    let quad = Rect::new(dst.loc.x, dst.loc.y, dst.size.w.max(0) as u32, dst.size.h.max(0) as u32);
    effect::ProgramArea::of(quad, program.pad(), scale.as_f64() as f32, physical)
}

/// A solid's colour as the premultiplied bytes a shader reads it from.
fn premultiplied_bytes(colour: Color) -> [u8; 4] {
    let alpha = colour.a.clamp(0.0, 1.0);
    let byte = |value: f32| (value.clamp(0.0, 1.0) * alpha * 255.0).round() as u8;
    [
        byte(colour.r),
        byte(colour.g),
        byte(colour.b),
        (alpha * 255.0).round() as u8,
    ]
}

/// Whether a capture, and a backdrop, show the layer as black.
fn is_secure(layer: &Layer) -> bool {
    match layer {
        Layer::Solid(solid) => solid.secure,
        Layer::Surface(surface) => surface.secure,
        Layer::Overlay(overlay) => overlay.is_secure(),
    }
}

/// The layer's model placement, `None` for a flat layer.
fn layer_model(layer: &Layer) -> Option<&Model> {
    match layer {
        Layer::Solid(solid) => solid.model.as_ref(),
        Layer::Surface(surface) => surface.model.as_ref(),
        Layer::Overlay(_) => None,
    }
}

/// The projected layers in draw order: opaque ones front to back, then transparent ones back to
/// front, so every pair that can overlap is drawn with the right depth test.
///
/// Each entry is the layer's index in the frame and its placement. The clip matrix maps the unit
/// quad point `(x, y, 0, 1)` through the layer's model onto the output's device pixels, which
/// are y-down as the flat path's are; the depth is the one the vertex stage writes for the quad's
/// centre.
fn spatial_order(layers: &[Layer], physical: Size, scale: Scale) -> Vec<(usize, QuadPlacement)> {
    let s = scale.as_f64();
    let (w, h) = (f64::from(physical.width), f64::from(physical.height));
    let screen = Mat4 {
        m: [
            [2.0 * s / w, 0.0, 0.0, -1.0],
            [0.0, 2.0 * s / h, 0.0, -1.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };
    let mut opaque = Vec::new();
    let mut transparent = Vec::new();
    for (index, layer) in layers.iter().enumerate() {
        let (dst, model) = match layer {
            Layer::Solid(solid) => (solid.dst, solid.model.as_ref()),
            Layer::Surface(surface) => (surface.dst, surface.model.as_ref()),
            Layer::Overlay(_) => continue,
        };
        let Some(model) = model else {
            continue;
        };
        let matrix = screen
            .mul(&model.matrix)
            .mul(&Mat4::scale(f64::from(dst.width), f64::from(dst.height), 1.0));
        let column = |point: [f64; 4]| {
            let v = matrix.apply(point);
            [v[0] as f32, v[1] as f32, v[2] as f32, v[3] as f32]
        };
        let columns = [
            column([1.0, 0.0, 0.0, 0.0]),
            column([0.0, 1.0, 0.0, 0.0]),
            column([0.0, 0.0, 0.0, 1.0]),
        ];
        let centre = matrix.apply([0.5, 0.5, 0.0, 1.0]);
        let depth = ((centre[2] + centre[3]) * 0.5 / centre[3]) as f32;
        let (kind, bucket) = if model.opaque {
            (Depth::Opaque, &mut opaque)
        } else {
            (Depth::Transparent, &mut transparent)
        };
        // The columns place the layer's own quad; its shadows, backgrounds and borders lie on the same plane against it.
        let anchor = physical_rect(dst, scale);
        let anchor = Rect::new(
            anchor.loc.x,
            anchor.loc.y,
            anchor.size.w.max(0) as u32,
            anchor.size.h.max(0) as u32,
        );
        bucket.push((
            index,
            QuadPlacement {
                depth_value: depth,
                ..QuadPlacement::projected(columns, kind).anchored(anchor)
            },
        ));
    }
    opaque.sort_by(|a, b| a.1.depth_value.total_cmp(&b.1.depth_value));
    transparent.sort_by(|a, b| b.1.depth_value.total_cmp(&a.1.depth_value));
    opaque.extend(transparent);
    opaque
}

/// Whether a layer can touch `damage` at all.
///
/// It is the cheap test that lets a frame skip a layer nowhere near the damaged rectangle,
/// including the padding a shadow draws into.
fn intersects(layer: &Layer, damage: Rect, scale: Scale) -> bool {
    let (dst, silhouette, effects) = match layer {
        Layer::Solid(solid) => (solid.dst, solid.silhouette, &solid.effects),
        Layer::Surface(surface) => (surface.dst, surface.silhouette, &surface.effects),
        // The overlay has its own pass, so no layer loop reaches it.
        Layer::Overlay(_) => return false,
    };
    // A shadow that follows the frame and a border that runs along it reach out from the silhouette, which can
    // lie beyond the layer's own rectangle (a titlebar's room above the content).
    let dst = silhouette.map_or(dst, |shape| {
        let left = dst.x.min(shape.x);
        let top = dst.y.min(shape.y);
        let right = (dst.x + dst.width as i32).max(shape.x + shape.width as i32);
        let bottom = (dst.y + dst.height as i32).max(shape.y + shape.height as i32);
        Rect::new(left, top, (right - left) as u32, (bottom - top) as u32)
    });
    let padded = effects.expand(RectF::new(
        f64::from(dst.x),
        f64::from(dst.y),
        f64::from(dst.width),
        f64::from(dst.height),
    ));
    let rect = physical_rect(
        Rect::new(
            padded.x.round() as i32,
            padded.y.round() as i32,
            padded.width.round().max(0.0) as u32,
            padded.height.round().max(0.0) as u32,
        ),
        scale,
    );
    rect.intersection(Rectangle::new(
        (damage.x, damage.y).into(),
        (damage.width as i32, damage.height as i32).into(),
    ))
    .is_some()
}

/// The texture coordinate mapping of a layer's source rectangle.
///
/// A client's shared-memory texture starts at its own top row, and the vertex stage's `local`
/// coordinate also starts at the top, so the mapping is the source rectangle divided by the
/// texture's size with no flip, turned back by the buffer's transform ([`TextureMap::oriented`]).
fn texture_mapping(surface: &Surface, texture: Texture) -> TextureMap {
    if let SurfaceSource::View(_) = &surface.source {
        return subtree::picture_mapping(
            [surface.src.x, surface.src.y, surface.src.width, surface.src.height],
            texture,
        )
        .into();
    }
    let y_inverted = matches!(&surface.source, SurfaceSource::Dmabuf(dmabuf) if dmabuf.y_inverted());
    let crop = dmabuf::mapping(
        [surface.src.x, surface.src.y, surface.src.width, surface.src.height],
        texture.size(),
        y_inverted,
    );
    TextureMap::oriented(crop, surface.transform)
}

/// The mapping of a rectangle of the renderer's own target, whose texture starts at the
/// bottom row.
///
/// The v axis is flipped by stating a negative height and an origin shifted by the height, so
/// a pass that adds a texture-space step to the coordinate steps the right way on screen.
fn flipped_mapping(rect: Rect, physical: Size) -> [f32; 4] {
    let height = physical.height as f32;
    let width = physical.width as f32;
    let top = height - (rect.y + rect.height as i32) as f32;
    [
        rect.x as f32 / width,
        (top + rect.height as f32) / height,
        rect.width as f32 / width,
        -(rect.height as f32) / height,
    ]
}

/// Reverses the rows of a bottom-up readback in place.
fn flip_rows(bytes: &mut [u8], stride: usize) {
    if stride == 0 {
        return;
    }
    let height = bytes.len() / stride;
    let mut buffer = vec![0u8; stride];
    for row in 0..height / 2 {
        let first = row * stride;
        let second = (height - 1 - row) * stride;
        buffer.copy_from_slice(&bytes[first..first + stride]);
        bytes.copy_within(second..second + stride, first);
        bytes[second..second + stride].copy_from_slice(&buffer);
    }
}

/// Copies `rects` of `picture`, a target of this renderer whose GL row 0 is the bottom of the picture, over the same
/// pixels of a scan-out buffer, whose GL row 0 is its first memory row and so the top scan line: a blit with the rows
/// reversed. The rectangles are top row first and are clipped to both; the two have the same size.
fn scan_out(
    device: &mut GlContext,
    picture: &Framebuffer,
    buffer: &Framebuffer,
    rects: &[Rect],
) -> Result<(), RenderError> {
    let (from, to) = (picture.size(), buffer.size());
    let bounds = Rect::new(0, 0, from.width.min(to.width), from.height.min(to.height));
    for rect in rects.iter().filter_map(|rect| rect.intersection(bounds)) {
        device.blit_between(picture, buffer, rect, rect, true)?;
    }
    Ok(())
}

mod capture;
mod colour;
#[cfg(test)]
mod colour_tests;
mod dmabuf;
mod downsample;
mod effects;
mod subtree;
mod timing;
mod uploads;
mod view;

#[cfg(test)]
mod downsample_tests;
#[cfg(test)]
mod effect_tests;
#[cfg(test)]
mod grade_tests;
#[cfg(test)]
mod mesh_tests;
#[cfg(test)]
mod program_tests;
#[cfg(test)]
mod shader_tests;
#[cfg(test)]
mod shape_tests;
#[cfg(test)]
mod smithay_transform_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod yuv_tests;
