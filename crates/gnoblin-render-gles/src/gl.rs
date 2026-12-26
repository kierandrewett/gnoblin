//! The crate's one OpenGL ES shim.
//!
//! The GPU path is Smithay's GLES renderer, whose safe half is the EGL
//! context (see [`super::egl`]) and whose drawing half is `glow`, the safe-API wrapper
//! Smithay's `renderer_glow` feature hands out. `glow`'s calls are still `unsafe` —
//! each one takes the caller's word that the GL state it is about to change is not in
//! use elsewhere — so every one of them lives in this module, and the rest of the
//! renderer is ordinary Rust that names [`GlContext`] and never a `glow` type.
//!
//! That split is what the workspace's unsafe policy asks for: one FFI shim module,
//! opted out with `#[allow(unsafe_code)]`, a `// SAFETY:` comment per block, and no
//! `unsafe` anywhere else in the crate. Every block here is of one kind: the renderer
//! owns the context, all of its GL calls are made from one thread through this module,
//! and each pass that changes state sets what it needs and resets what it changed.
//!
//! # Objects are freed by the context, not one by one
//!
//! A [`Framebuffer`] and a shipped [`Program`] own GL names but do not delete them: the context that
//! created them is destroyed with the renderer, and destroying a context frees every
//! object it made. Deleting them individually would need a current context at drop
//! time, which is exactly the state this module cannot promise on a failure path.
//!
//! The programs of the user shader cache are the exception, because the cache evicts and a plugin that writes a new
//! source every frame must not grow the driver's memory: [`GlContext::delete_program`] frees one, and does nothing
//! when the context is not current, which is what a lost context has done to its names already.
#![allow(unsafe_code)]

use std::borrow::BorrowMut as _;
use std::fmt;
use std::num::NonZeroU32;
use std::os::fd::OwnedFd;
use std::time::Duration;

use glow::HasContext;

use smithay::backend::egl::fence::EGLFence;
use smithay::backend::renderer::Renderer as _;
use smithay::backend::renderer::Texture as _;
use smithay::backend::renderer::gles::format::{fourcc_to_gl_formats, gl_bpp};
use smithay::backend::renderer::gles::{GlesError, GlesRenderer, GlesTexture, ffi};
use smithay::backend::renderer::glow::GlowRenderer;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::wayland::shm::{shm_format_to_fourcc, with_buffer_contents};

use gnoblin_types::{Color, Rect, Size};

use gnoblin_render_frame::error::RenderError;
use gnoblin_render_frame::footprint::COLOUR_BYTES_PER_PIXEL;
use gnoblin_render_frame::identity::{RendererIdentity, gles_driver_info};
use gnoblin_render_frame::image::{Image, READBACK_FORMAT};
use gnoblin_render_frame::mesh::Cell;
use gnoblin_render_frame::shader::Stage;
use gnoblin_render_frame::shader::uniforms::{BLOCK_BYTES, Uniforms};

use crate::log;
use crate::timing::{Gpu, QueryState};

/// A driver failure, before it is known which line of a source it came from.
pub(crate) struct CompileFailure {
    /// The stage that failed.
    pub stage: Stage,
    /// The driver's log.
    pub log: String,
}

impl fmt::Debug for CompileFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CompileFailure")
            .field("stage", &self.stage)
            .field("log", &self.log)
            .finish()
    }
}

/// The binding the shared uniform block is uploaded to.
const UNIFORM_BINDING: u32 = 0;

/// The binding of a user shader's own uniform block (`gnoblin_user`, group 0 binding 1).
const USER_BINDING: u32 = 1;

/// The texture unit every pass samples its layer's pixels from.
const TEXTURE_UNIT: u32 = 0;

/// The texture unit a user shader's backdrop is bound to (group 2 binding 0).
const BACKDROP_UNIT: u32 = 1;

/// What `naga` is told about the module's resources, so the GLSL it writes says which block and which unit each is on.
///
/// WGSL names a resource by group and binding and GLSL ES 3.10 by one number, so the map is the whole agreement
/// between the shader sources and the draw calls above: the shared block at 0, a user shader's block at 1, the
/// layer's own pixels on unit 0 and the backdrop on unit 1.
pub(crate) fn binding_map() -> naga::back::glsl::BindingMap {
    use naga::ResourceBinding;
    let mut map = naga::back::glsl::BindingMap::default();
    map.insert(ResourceBinding { group: 0, binding: 0 }, UNIFORM_BINDING as u8);
    map.insert(ResourceBinding { group: 0, binding: 1 }, USER_BINDING as u8);
    map.insert(ResourceBinding { group: 1, binding: 0 }, TEXTURE_UNIT as u8);
    map.insert(ResourceBinding { group: 2, binding: 0 }, BACKDROP_UNIT as u8);
    map
}

/// The floats one quad vertex carries: the unit position, the destination rectangle and the
/// target's size, then the three columns of the placement's clip matrix, then the placement's
/// parameters, then the cell of the quad it belongs to and how the cell's corners move (`quad.wgsl`).
const VERTEX_FLOATS: usize = 36;

/// The bytes per pixel of an output target's `DEPTH_COMPONENT24` buffer (a driver stores 24 bits in four bytes).
const DEPTH_BYTES_PER_PIXEL: u64 = 4;

/// How many targets [`GlContext::give_back`] keeps: a few backdrops and intermediate pictures of the sizes a session's
/// shader layers have, so a frame that needs them again does not make them again.
const SPARE_TARGETS: usize = 8;

/// The bytes per pixel of a View target's `STENCIL_INDEX8` buffer.
const STENCIL_BYTES_PER_PIXEL: u64 = 1;

/// How a quad takes part in the depth test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Depth {
    /// No depth test and no depth write: painter's order, the flat path.
    Off,
    /// Tested and written: an opaque surface, drawn front to back.
    Opaque,
    /// Tested but not written: a transparent surface, drawn back to front after the opaque ones.
    Transparent,
}

/// How a quad takes part in the stencil test a View's clipping ancestors use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stencil {
    /// No stencil test: the quad is drawn wherever it lands.
    Off,
    /// Drawn only where the stencil holds this clip depth, which is where every clip of the chain covers.
    Test(u8),
    /// The rectangle of a clip that begins at this depth: it raises the stencil by one where the chain before it
    /// covered, and draws no colour.
    Push(u8),
    /// The rectangle of the clip that ends at this depth: it lowers the stencil by one where the chain covers, and
    /// draws no colour.
    Pop(u8),
}

/// Where a quad sits in a frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct QuadPlacement {
    /// Columns 0, 1 and 3 of the output's clip matrix, applied to the unit quad point `(x, y, 0, 1)`.
    /// `None` draws the quad flat, in the output's logical pixels.
    pub(crate) clip: Option<[[f32; 4]; 3]>,
    /// The rectangle, in the target's physical pixels, whose unit square `clip` places: the layer a matrix places. A quad
    /// drawn on the layer's plane that is not the layer's own (a shadow grown past it, a border, a background over its
    /// frame) is placed on the same plane where it lies against this rectangle ([`Self::columns_for`]). `None` places
    /// every quad drawn with the placement where `clip` says, whatever its rectangle.
    pub(crate) anchor: Option<Rect>,
    /// The quad's normalised device depth when it is flat. A projected quad takes its depth from `clip`.
    pub(crate) depth_value: f32,
    /// How the quad takes part in the depth test.
    pub(crate) depth: Depth,
    /// How the quad takes part in the stencil test of a View's clipping ancestors.
    pub(crate) stencil: Stencil,
}

impl QuadPlacement {
    /// The flat path: painter's order, no depth test.
    pub(crate) const FLAT: Self = Self {
        clip: None,
        anchor: None,
        depth_value: 0.0,
        depth: Depth::Off,
        stencil: Stencil::Off,
    };

    /// A quad drawn through `columns`, the clip matrix's columns 0, 1 and 3, with the given depth
    /// behaviour.
    pub(crate) const fn projected(columns: [[f32; 4]; 3], depth: Depth) -> Self {
        Self {
            clip: Some(columns),
            anchor: None,
            depth_value: 0.0,
            depth,
            stencil: Stencil::Off,
        }
    }

    /// The placement with `clip` stated for the unit square of `layer`, so a quad of the layer's plane is placed where it
    /// lies against the layer.
    pub(crate) const fn anchored(self, layer: Rect) -> Self {
        Self {
            anchor: Some(layer),
            ..self
        }
    }

    /// The clip columns that place `quad`'s unit square: `clip` itself for an unanchored placement, else `clip` moved and
    /// stretched from the anchor's square to where `quad` lies against the anchor. `None` for a flat placement.
    pub(crate) fn columns_for(&self, quad: Rect) -> Option<[[f32; 4]; 3]> {
        let [c0, c1, c3] = self.clip?;
        let Some(anchor) = self.anchor.filter(|anchor| anchor.width > 0 && anchor.height > 0) else {
            return Some([c0, c1, c3]);
        };
        let (aw, ah) = (anchor.width as f32, anchor.height as f32);
        let sx = quad.width as f32 / aw;
        let sy = quad.height as f32 / ah;
        let ox = (quad.x - anchor.x) as f32 / aw;
        let oy = (quad.y - anchor.y) as f32 / ah;
        let mut out = [[0.0f32; 4]; 3];
        for row in 0..4 {
            out[0][row] = c0[row] * sx;
            out[1][row] = c1[row] * sy;
            out[2][row] = c3[row] + c0[row] * ox + c1[row] * oy;
        }
        Some(out)
    }
}

/// The GL context and the calls every pass is made of.
pub(crate) struct GlContext {
    /// The Smithay renderer that owns the EGL context and imports client buffers.
    renderer: GlowRenderer,
    /// The one-pixel white texture a pass binds when it has no layer texture.
    ///
    /// A solid layer carries no pixels, but every pass declares `gnoblin_tex`, so it needs a bound texture;
    /// white is the identity for a multiply, so the pass's own colour is the only
    /// thing that shows.
    white: Texture,
    /// A one-pixel texture holding the colour of the solid layer a user shader is shading, rewritten for each such
    /// draw: the shader reads a node's colour from a texture, and a solid has none of its own.
    swatch: Texture,
    /// The size of the target last bound, which the vertex stage needs as an attribute.
    viewport: (i32, i32),
    /// The one framebuffer a copy into, or a read of, a client's texture attaches that texture to, made on
    /// first use. Framebuffers are not freed one by one (see the module docs), so a copy cannot make one per
    /// call.
    scratch: Option<glow::Framebuffer>,
    /// The targets a frame leased and gave back, for the next frame that needs one of the same size.
    spare: Vec<Framebuffer>,
    /// How many times a call blocked on the GPU: `blocking_waits`.
    waits: u64,
    /// Whether the context offers `GL_EXT_disjoint_timer_query`.
    timer_queries: bool,
    /// `glGetGraphicsResetStatus` of a context that reports a GPU reset ([`crate::egl::is_robust`] and
    /// `GL_KHR_robustness` or `GL_EXT_robustness`); `None` for one that never does.
    reset_status: Option<ResetStatus>,
    /// Whether a GPU reset lost the context. Sticky: nothing the context made can be used again, so every call
    /// [`GlContext::check_reset`] guards answers [`RenderError::Lost`] until the renderer is made again.
    lost: bool,
    /// The storage of the output's target and of every picture drawn in its working space: [`Storage::Rgba8`] for an
    /// SDR output, [`Storage::Rgba16F`] for an HDR one.
    working: Storage,
    /// What the driver says draws: read once, when the context is made.
    identity: RendererIdentity,
}

/// `glGetGraphicsResetStatus{KHR,EXT}`.
type ResetStatus = unsafe extern "system" fn() -> u32;

/// The entry point of the reset query `gl` offers, by the extension that names it.
fn reset_status_of(gl: &glow::Context) -> Option<ResetStatus> {
    let extensions = gl.supported_extensions();
    let name = if extensions.contains("GL_KHR_robustness") {
        c"glGetGraphicsResetStatusKHR"
    } else if extensions.contains("GL_EXT_robustness") {
        c"glGetGraphicsResetStatusEXT"
    } else {
        return None;
    };
    let address = crate::egl::gl_entry_point(name)?;
    // SAFETY: the driver returned this address for `name`, whose signature both extensions define as
    // `GLenum (void)`, which `ResetStatus` states.
    Some(unsafe { std::mem::transmute::<*const std::ffi::c_void, ResetStatus>(address) })
}

/// The name of a `glGetGraphicsResetStatus` answer, for the log.
fn reset_name(status: u32) -> &'static str {
    match status {
        glow::GUILTY_CONTEXT_RESET => "guilty",
        glow::INNOCENT_CONTEXT_RESET => "innocent",
        glow::UNKNOWN_CONTEXT_RESET => "unknown",
        _ => "unnamed",
    }
}

/// What the driver of `renderer`'s context says draws: `GL_RENDERER`, the version from `GL_MAJOR_VERSION` and
/// `GL_MINOR_VERSION`, the vendor part of `GL_VERSION` and the EGL display's driver name. A query the context cannot
/// answer leaves its value empty.
fn identity_of(renderer: &mut GlowRenderer) -> RendererIdentity {
    let driver = crate::egl::driver_name(renderer.egl_context()).unwrap_or_default();
    let read = renderer.with_context(|gl| unsafe {
        // SAFETY: reading parameters needs only a current context, which `with_context` establishes, and changes no
        // state.
        (
            gl.get_parameter_string(glow::RENDERER),
            gl.get_parameter_string(glow::VERSION),
            gl.get_parameter_i32(glow::MAJOR_VERSION),
            gl.get_parameter_i32(glow::MINOR_VERSION),
        )
    });
    let Ok((device, version, major, minor)) = read else {
        return RendererIdentity {
            kind: "gles",
            driver,
            ..RendererIdentity::default()
        };
    };
    RendererIdentity {
        kind: "gles",
        api_version: if major > 0 {
            format!("{major}.{minor}")
        } else {
            String::new()
        },
        device,
        driver,
        driver_info: gles_driver_info(&version).to_owned(),
    }
}

/// What [`GlContext::pretend_reset`] makes the reset query answer.
#[cfg(any(test, feature = "test-support"))]
extern "system" fn pretend_guilty() -> u32 {
    glow::GUILTY_CONTEXT_RESET
}

impl GlContext {
    /// The device on `renderer`'s context, which the caller has made current or will have
    /// made current by the time this returns.
    ///
    /// # Errors
    ///
    /// [`RenderError::Unavailable`] when the context cannot draw a 1×1 texture.
    pub(crate) fn on(mut renderer: GlowRenderer) -> Result<Self, RenderError> {
        let (white, swatch) = renderer
            .with_context(|gl| unsafe {
                // SAFETY: the context is current (that is what `with_context` establishes)
                // and the names created here are stored in `GlContext`, which the context
                // outlives.
                let one_pixel = || {
                    let name = gl.create_texture().map_err(|error| {
                        log::debug!(area = "render", %error, "no one-pixel texture for the GLES renderer");
                        RenderError::Unavailable
                    })?;
                    gl.bind_texture(glow::TEXTURE_2D, Some(name));
                    gl.tex_image_2d(
                        glow::TEXTURE_2D,
                        0,
                        glow::RGBA8 as i32,
                        1,
                        1,
                        0,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelUnpackData::Slice(Some(&[255, 255, 255, 255])),
                    );
                    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
                    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::NEAREST as i32);
                    gl.bind_texture(glow::TEXTURE_2D, None);
                    Ok::<_, RenderError>(Texture {
                        handle: name,
                        size: (1, 1),
                    })
                };
                Ok::<_, RenderError>((one_pixel()?, one_pixel()?))
            })
            .map_err(context_lost)??;
        let timer_queries = renderer
            .with_context(|gl| gl.supported_extensions().contains("GL_EXT_disjoint_timer_query"))
            .unwrap_or(false);
        let reset_status = if crate::egl::is_robust(renderer.egl_context()) {
            renderer.with_context(|gl| reset_status_of(gl)).ok().flatten()
        } else {
            None
        };
        let identity = identity_of(&mut renderer);
        Ok(Self {
            renderer,
            white,
            swatch,
            viewport: (0, 0),
            scratch: None,
            spare: Vec::new(),
            waits: 0,
            timer_queries,
            reset_status,
            lost: false,
            working: Storage::Rgba8,
            identity,
        })
    }

    /// What the driver says draws, read when the context was made.
    pub(crate) fn identity(&self) -> &RendererIdentity {
        &self.identity
    }

    /// The one-pixel texture holding `rgba` (premultiplied), for a user shader to read a solid layer's colour from.
    pub(crate) fn swatch(&mut self, rgba: [u8; 4]) -> Result<Texture, RenderError> {
        let swatch = self.swatch;
        self.write_texture(swatch, Rect::new(0, 0, 1, 1), &rgba)?;
        Ok(swatch)
    }

    /// The Smithay renderer, for the client-buffer import only.
    pub(crate) fn renderer(&mut self) -> &mut GlowRenderer {
        &mut self.renderer
    }

    /// The renderer the driver reports.
    pub(crate) fn renderer_name(&mut self) -> String {
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: reading a string parameter needs only a current context, which
                // `with_context` establishes, and changes no state.
                gl.get_parameter_string(glow::RENDERER)
            })
            .unwrap_or_else(|_| "unknown".to_owned())
    }

    /// Whether a GPU reset is reported to this context: [`GlContext::check_reset`] can answer
    /// [`RenderError::Lost`]. A context that does not report one keeps drawing into whatever the driver left.
    pub(crate) fn reports_resets(&self) -> bool {
        self.reset_status.is_some()
    }

    /// Whether [`GlContext::check_reset`] found the context lost.
    pub(crate) fn is_lost(&self) -> bool {
        self.lost
    }

    /// [`RenderError::Lost`] once a GPU reset lost the context, and from then on without asking the driver again.
    ///
    /// The driver is asked through `glGetGraphicsResetStatus`; a context that cannot be made current because EGL says
    /// it was lost (`EGL_CONTEXT_LOST`) is lost too. Any other failure to make it current is not a reset and is left to
    /// the call that needed the context.
    pub(crate) fn check_reset(&mut self) -> Result<(), RenderError> {
        if self.lost {
            return Err(RenderError::Lost);
        }
        let Some(reset_status) = self.reset_status else {
            return Ok(());
        };
        // SAFETY: the query takes no arguments, needs only a current context, which `with_context` establishes, and
        // changes no state.
        let status = match self.renderer.with_context(|_| unsafe { reset_status() }) {
            Ok(status) => status,
            Err(error) => {
                let detail = format!("{error:?}");
                if !matches!(
                    smithay::backend::SwapBuffersError::from(error),
                    smithay::backend::SwapBuffersError::ContextLost(_)
                ) {
                    return Ok(());
                }
                log::warn!(
                    area = "render",
                    error = detail,
                    "the GLES context was lost: EGL cannot make it current"
                );
                self.lost = true;
                return Err(RenderError::Lost);
            }
        };
        if status == glow::NO_ERROR {
            return Ok(());
        }
        log::warn!(
            area = "render",
            reset = reset_name(status),
            "the GPU was reset and the GLES context lost; the renderer is made again"
        );
        self.lost = true;
        Err(RenderError::Lost)
    }

    /// Makes the driver's next reset answer "this context caused a reset", for the tests: no test can reset a GPU.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn pretend_reset(&mut self) {
        self.reset_status = Some(pretend_guilty);
    }

    /// Puts an EGL fence after every command sent so far and flushes, so it can signal without a later call. Where no
    /// fence can be made the commands are waited for with `glFinish` instead, and the fence's error is returned: either
    /// way nothing sent before is counted as finished early. `Err` when the context cannot be made current, in which case
    /// no command can be left to run on it.
    pub(crate) fn fence(&mut self) -> Result<Result<EGLFence, smithay::backend::egl::Error>, GlesError> {
        let display = self.renderer.egl_context().display().clone();
        self.renderer.with_context(|gl| {
            let fence = EGLFence::create(&display);
            // SAFETY: both calls need only a current context, which `with_context` establishes, take no pointers and
            // change no state the renderer keeps.
            unsafe {
                if fence.is_ok() {
                    gl.flush();
                } else {
                    gl.finish();
                }
            }
            fence
        })
    }

    /// The largest texture edge the driver accepts, in pixels. A context that cannot answer reports the minimum
    /// GLES 3 guarantees, 2048, so a limit check errs towards refusing.
    pub(crate) fn max_texture_size(&mut self) -> u32 {
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: reading an integer parameter needs only a current context, which `with_context`
                // establishes, and changes no state.
                gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE)
            })
            .ok()
            .and_then(|size| u32::try_from(size).ok())
            .filter(|size| *size > 0)
            .unwrap_or(2048)
    }

    /// Whether the driver is a software rasteriser.
    pub(crate) fn is_software(&mut self) -> bool {
        let name = self.renderer_name().to_ascii_lowercase();
        name.contains("llvmpipe") || name.contains("softpipe") || name.contains("swrast")
    }

    /// Links a program from GLSL sources.
    ///
    /// # Errors
    ///
    /// [`CompileFailure`] with the driver's log.
    pub(crate) fn program(&mut self, vertex: &str, fragment: &str, blocks: i32) -> Result<Program, CompileFailure> {
        let built = self.renderer.with_context(|gl| unsafe {
            // SAFETY: compiling and linking only create and destroy names this closure owns;
            // nothing outside it refers to them until `Program` takes ownership of the linked
            // program and its buffers.
            let vertex_shader = compile(gl, true, vertex)?;
            let fragment_shader = match compile(gl, false, fragment) {
                Ok(shader) => shader,
                Err(failure) => {
                    gl.delete_shader(vertex_shader);
                    return Err(failure);
                }
            };
            let program = gl.create_program().map_err(|log| CompileFailure {
                stage: Stage::Link,
                log,
            })?;
            gl.attach_shader(program, vertex_shader);
            gl.attach_shader(program, fragment_shader);
            gl.link_program(program);
            let linked = gl.get_program_link_status(program);
            let log = gl.get_program_info_log(program);
            gl.detach_shader(program, vertex_shader);
            gl.detach_shader(program, fragment_shader);
            gl.delete_shader(vertex_shader);
            gl.delete_shader(fragment_shader);
            if !linked {
                return Err(CompileFailure {
                    stage: Stage::Link,
                    log,
                });
            }
            // The blocks and the texture units are bound by the `layout(binding = N)` that `binding_map` makes `naga`
            // write, so a draw only uploads its bytes. A program that declares another number of blocks than the
            // caller's module has is one whose uniforms the draw would silently leave out.
            let declared = gl.get_program_parameter_i32(program, glow::ACTIVE_UNIFORM_BLOCKS);
            if declared != blocks {
                log::debug!(
                    area = "render",
                    declared,
                    blocks,
                    "a pass declares an unexpected number of uniform blocks"
                );
                gl.delete_program(program);
                return Err(CompileFailure {
                    stage: Stage::Link,
                    log: format!("the shader declares {declared} uniform blocks, not {blocks}"),
                });
            }
            let buffer = gl.create_buffer().map_err(|log| CompileFailure {
                stage: Stage::Link,
                log,
            })?;
            let user = if blocks > 1 {
                Some(gl.create_buffer().map_err(|log| CompileFailure {
                    stage: Stage::Link,
                    log,
                })?)
            } else {
                None
            };
            let geometry = gl.create_buffer().map_err(|log| CompileFailure {
                stage: Stage::Link,
                log,
            })?;
            Ok((program, buffer, user, geometry))
        });
        let (program, buffer, user, geometry) = match built {
            Ok(Ok(built)) => built,
            Ok(Err(failure)) => return Err(failure),
            Err(error) => return Err(context_compile_lost(error)),
        };
        Ok(Program {
            program,
            buffer,
            user,
            geometry,
        })
    }

    /// Frees a program the user shader cache let go of: the program and its three buffers. A context that is not
    /// current frees nothing, because it has freed them itself.
    pub(crate) fn delete_program(&mut self, program: Program) {
        let _ = self.renderer.with_context(|gl| unsafe {
            // SAFETY: the names belong to this context and are not used again, because `program` is consumed.
            gl.delete_program(program.program);
            gl.delete_buffer(program.buffer);
            if let Some(user) = program.user {
                gl.delete_buffer(user);
            }
            gl.delete_buffer(program.geometry);
        });
    }

    /// A target of `size` physical pixels in the working storage ([`Self::set_working`]), holding no defined pixel.
    pub(crate) fn target(&mut self, size: Size) -> Result<Framebuffer, RenderError> {
        let storage = self.working;
        let (internal, format, kind) = storage.gl();
        let (width, height) = (size.width as i32, size.height as i32);
        if width <= 0 || height <= 0 {
            return Err(RenderError::Degenerate {
                width: size.width,
                height: size.height,
            });
        }
        let texture = self
            .renderer
            .with_context(|gl| unsafe {
                // SAFETY: the name created here belongs to this context and is stored in the
                // framebuffer that `framebuffer` builds over it, which the context outlives.
                let texture = gl.create_texture().map_err(|error| {
                    log::debug!(area = "render", %error, "no target texture");
                    RenderError::Unavailable
                })?;
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    internal,
                    width,
                    height,
                    0,
                    format,
                    kind,
                    glow::PixelUnpackData::Slice(None),
                );
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
                // A blur at the output's boundary repeats the boundary pixel instead of
                // reading whatever lies outside the target.
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
                gl.bind_texture(glow::TEXTURE_2D, None);
                Ok(texture)
            })
            .map_err(context_lost)??;
        self.framebuffer(texture, width, height, storage)
    }

    /// A target that draws into `texture`, an imported dmabuf: the scan-out buffer of an output.
    ///
    /// The caller keeps `texture` alive for as long as the framebuffer is used.
    ///
    /// # Errors
    ///
    /// [`RenderError::Unavailable`] when the texture has no GL name or the framebuffer is
    /// incomplete.
    pub(crate) fn framebuffer_over(&mut self, texture: &GlesTexture) -> Result<Framebuffer, RenderError> {
        let handle = Texture::from_smithay(texture).ok_or(RenderError::Unavailable)?;
        let (width, height) = handle.size;
        self.framebuffer(handle.handle, width, height, Storage::Rgba8)
    }

    /// A depth-backed framebuffer over `texture`, cleared once.
    fn framebuffer(
        &mut self,
        texture: glow::Texture,
        width: i32,
        height: i32,
        storage: Storage,
    ) -> Result<Framebuffer, RenderError> {
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: every name created here belongs to this context and is stored in the
                // returned `Framebuffer`, which the context outlives.
                let framebuffer = gl.create_framebuffer().map_err(|error| {
                    log::debug!(area = "render", %error, "no target framebuffer");
                    RenderError::Unavailable
                })?;
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(texture),
                    0,
                );
                // The depth buffer is read only by a frame that draws in three dimensions; a flat
                // frame never enables the depth test.
                let depth = gl.create_renderbuffer().map_err(|error| {
                    log::debug!(area = "render", %error, "no target depth buffer");
                    RenderError::Unavailable
                })?;
                gl.bind_renderbuffer(glow::RENDERBUFFER, Some(depth));
                gl.renderbuffer_storage(glow::RENDERBUFFER, glow::DEPTH_COMPONENT24, width, height);
                gl.framebuffer_renderbuffer(
                    glow::FRAMEBUFFER,
                    glow::DEPTH_ATTACHMENT,
                    glow::RENDERBUFFER,
                    Some(depth),
                );
                gl.bind_renderbuffer(glow::RENDERBUFFER, None);
                let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
                gl.clear_color(0.0, 0.0, 0.0, 0.0);
                gl.depth_mask(true);
                gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT);
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                if status != glow::FRAMEBUFFER_COMPLETE {
                    log::debug!(area = "render", width, height, "the target framebuffer is incomplete");
                    return Err(RenderError::Unavailable);
                }
                Ok(Framebuffer {
                    framebuffer,
                    texture: Texture {
                        handle: texture,
                        size: (width, height),
                    },
                    renderbuffer: Some(depth),
                    attachment_bytes: DEPTH_BYTES_PER_PIXEL,
                    storage,
                })
            })
            .map_err(context_lost)?
    }

    /// A target for a View's subtree: an `RGBA8` texture the renderer owns, cleared to opaque black, with a stencil
    /// buffer for the clipping ancestors and no depth buffer, because a View is drawn in painter's order. A View is
    /// SDR on every output: its picture is read back as eight-bit pixels, and HDR highlights in it are clipped.
    ///
    /// Unlike the output's target it is given back with [`Self::release`] when its View goes away, because Views come
    /// and go for as long as the session runs and the context outlives all of them.
    ///
    /// # Errors
    ///
    /// [`RenderError::Degenerate`] for a size with no pixels, [`RenderError::Unavailable`] when the driver refuses the
    /// texture, the stencil buffer or the framebuffer (a size past the driver's limit is such a refusal), and
    /// [`RenderError::Failed`] when the context is not current.
    pub(crate) fn subtree_target(&mut self, size: Size) -> Result<Framebuffer, RenderError> {
        self.owned_target(size, true, Storage::Rgba8)
    }

    /// A target for a picture the renderer keeps (a YUV buffer's RGBA conversion, a surface's picture in its output's
    /// working space, an HDR output's signal): a texture of `storage` and the framebuffer over it, with no depth or
    /// stencil buffer. Given back with [`Self::release`].
    ///
    /// # Errors
    ///
    /// As [`Self::subtree_target`].
    pub(crate) fn picture_target(&mut self, size: Size, storage: Storage) -> Result<Framebuffer, RenderError> {
        self.owned_target(size, false, storage)
    }

    /// The body of [`Self::subtree_target`] and [`Self::picture_target`]: the stencil buffer only when `stencil`.
    fn owned_target(&mut self, size: Size, stencil: bool, storage: Storage) -> Result<Framebuffer, RenderError> {
        let (internal, format, kind) = storage.gl();
        let (width, height) = (size.width as i32, size.height as i32);
        if width <= 0 || height <= 0 {
            return Err(RenderError::Degenerate {
                width: size.width,
                height: size.height,
            });
        }
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: every name created here belongs to this context. A name made before a failure is deleted
                // before returning, so a refused target leaks nothing; a name that is kept is stored in the returned
                // `Framebuffer`, which `release` deletes.
                let texture = gl.create_texture().map_err(|error| {
                    log::debug!(area = "render", %error, "no subtree texture");
                    RenderError::Unavailable
                })?;
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    internal,
                    width,
                    height,
                    0,
                    format,
                    kind,
                    glow::PixelUnpackData::Slice(None),
                );
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
                gl.bind_texture(glow::TEXTURE_2D, None);
                let framebuffer = gl.create_framebuffer().ok();
                let attachment = if stencil { gl.create_renderbuffer().ok() } else { None };
                let (Some(framebuffer), true) = (framebuffer, attachment.is_some() == stencil) else {
                    gl.delete_texture(texture);
                    if let Some(framebuffer) = framebuffer {
                        gl.delete_framebuffer(framebuffer);
                    }
                    if let Some(attachment) = attachment {
                        gl.delete_renderbuffer(attachment);
                    }
                    log::debug!(area = "render", "no owned framebuffer");
                    return Err(RenderError::Unavailable);
                };
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(texture),
                    0,
                );
                if let Some(attachment) = attachment {
                    gl.bind_renderbuffer(glow::RENDERBUFFER, Some(attachment));
                    gl.renderbuffer_storage(glow::RENDERBUFFER, glow::STENCIL_INDEX8, width, height);
                    gl.framebuffer_renderbuffer(
                        glow::FRAMEBUFFER,
                        glow::STENCIL_ATTACHMENT,
                        glow::RENDERBUFFER,
                        Some(attachment),
                    );
                    gl.bind_renderbuffer(glow::RENDERBUFFER, None);
                }
                let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                if status != glow::FRAMEBUFFER_COMPLETE {
                    gl.delete_framebuffer(framebuffer);
                    if let Some(attachment) = attachment {
                        gl.delete_renderbuffer(attachment);
                    }
                    gl.delete_texture(texture);
                    log::debug!(area = "render", width, height, "an owned framebuffer is incomplete");
                    return Err(RenderError::Unavailable);
                }
                Ok(Framebuffer {
                    framebuffer,
                    texture: Texture {
                        handle: texture,
                        size: (width, height),
                    },
                    renderbuffer: attachment,
                    attachment_bytes: if stencil { STENCIL_BYTES_PER_PIXEL } else { 0 },
                    storage,
                })
            })
            .map_err(context_lost)?
    }

    /// Deletes a target made by [`Self::subtree_target`] or [`Self::picture_target`]: its framebuffer, texture and
    /// stencil buffer.
    ///
    /// When the context is not current the names are dropped without a GL call, which is what a lost context has done
    /// to them already: the driver freed every object the context made.
    pub(crate) fn release(&mut self, target: Framebuffer) {
        let _ = self.renderer.with_context(|gl| unsafe {
            // SAFETY: the three names belong to this context and are not used again, because `target` is consumed.
            gl.delete_framebuffer(target.framebuffer);
            if let Some(attachment) = target.renderbuffer {
                gl.delete_renderbuffer(attachment);
            }
            gl.delete_texture(target.texture.handle);
        });
    }

    /// A target of `size` for a pass that needs one for the length of a frame (a backdrop, a shader's intermediate
    /// picture), taken from the targets earlier frames gave back when one has that size, and made otherwise. It holds
    /// no defined pixel; give it back with [`Self::give_back`].
    ///
    /// # Errors
    ///
    /// As [`Self::target`].
    pub(crate) fn lease(&mut self, size: Size) -> Result<Framebuffer, RenderError> {
        match self.spare.iter().position(|spare| spare.size() == size) {
            Some(index) => Ok(self.spare.swap_remove(index)),
            None => self.target(size),
        }
    }

    /// Keeps a leased target for the next frame that asks for its size. The pool holds [`SPARE_TARGETS`]; the target
    /// that no longer fits is deleted.
    pub(crate) fn give_back(&mut self, target: Framebuffer) {
        self.spare.push(target);
        if self.spare.len() > SPARE_TARGETS {
            let oldest = self.spare.remove(0);
            self.release(oldest);
        }
    }

    /// The nominal bytes the pool of leased targets holds.
    pub(crate) fn spare_bytes(&self) -> u64 {
        self.spare.iter().map(Framebuffer::bytes).fold(0, u64::saturating_add)
    }

    /// Deletes every target in the pool.
    pub(crate) fn release_spare(&mut self) {
        for target in std::mem::take(&mut self.spare) {
            self.release(target);
        }
    }

    /// The storage the output's target and its working-space pictures are made in.
    pub(crate) fn working(&self) -> Storage {
        self.working
    }

    /// Makes later targets in `storage`. The pool of leased targets is given back, because a target of the old storage
    /// would hold the wrong values; the caller replaces the output's target and its kept pictures.
    pub(crate) fn set_working(&mut self, storage: Storage) {
        if self.working != storage {
            self.working = storage;
            self.release_spare();
        }
    }

    /// Waits for every command issued so far, and counts the wait: `blocking_waits`. Only a path that has to
    /// hand pixels to another process, or read them back, waits; a frame's own passes never do.
    pub(crate) fn wait(&mut self) {
        self.waits += 1;
        let _ = self.renderer.with_context(|gl| unsafe {
            // SAFETY: `finish` blocks until the commands issued are complete and changes no state.
            gl.finish();
        });
    }

    /// How many times this context has blocked on the GPU: a `glFinish`, a readback. A test reads it before and after a
    /// frame to prove the frame did not wait.
    #[cfg(test)]
    pub(crate) fn blocking_waits(&self) -> u64 {
        self.waits
    }

    /// Whether the context offers timer queries, which decides how a shader draw is measured ([`crate::timing`]).
    pub(crate) fn has_timer_queries(&self) -> bool {
        self.timer_queries
    }

    /// Deletes the GL names of every texture the frame imported and has now let go of.
    ///
    /// Smithay does not delete a texture when its owner drops it: the drop queues the name, and the queue is emptied
    /// by `cleanup_texture_cache` (its own frames do that when they finish). This renderer draws with its own passes
    /// and so never ends a Smithay frame, which is why nothing emptied the queue and every client buffer, overlay and
    /// cursor imported for a frame stayed in the driver for the life of the context.
    pub(crate) fn collect_textures(&mut self) {
        if let Err(error) = self.renderer.cleanup_texture_cache() {
            log::warn!(
                area = "render",
                ?error,
                "the textures of a frame could not be given back"
            );
        }
    }

    /// How many of the texture names `1..=upto` are live in this context: the textures the renderer holds, whoever
    /// made them. A test counts them to see whether a frame's imports are given back.
    #[cfg(test)]
    pub(crate) fn live_textures(&mut self, upto: u32) -> usize {
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: `is_texture` reads a name's state and changes nothing; every name is checked against this context.
                (1..=upto)
                    .filter(|name| NonZeroU32::new(*name).is_some_and(|name| gl.is_texture(glow::NativeTexture(name))))
                    .count()
            })
            .unwrap_or(0)
    }

    /// Binds `target` and clears it to opaque black, or to transparent when `transparent`, and its stencil to zero, the
    /// picture a View starts from.
    pub(crate) fn clear_subtree(&mut self, target: &Framebuffer, transparent: bool) -> Result<(), RenderError> {
        let alpha = if transparent { 0.0 } else { 1.0 };
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: the framebuffer belongs to this context. The scissor is lifted first so the clear covers
                // the whole target.
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target.framebuffer));
                gl.disable(glow::SCISSOR_TEST);
                gl.color_mask(true, true, true, true);
                gl.stencil_mask(0xff);
                gl.clear_color(0.0, 0.0, 0.0, alpha);
                gl.clear_stencil(0);
                gl.clear(glow::COLOR_BUFFER_BIT | glow::STENCIL_BUFFER_BIT);
            })
            .map_err(context_lost)
    }

    /// Draws into `rect` of the bound target from now on, top-left first: the viewport maps the clip volume onto
    /// the rectangle and the scissor keeps every pass inside it. [`Self::begin`] sets the whole target again.
    pub(crate) fn eye(&mut self, rect: Rect) {
        let (_, height) = self.viewport;
        let _ = self.renderer.with_context(|gl| unsafe {
            // SAFETY: both calls only set rasteriser state of the current context, in framebuffer coordinates, which
            // is why the y axis is flipped here exactly as `scissor` flips it.
            let y = (height - (rect.y + rect.height as i32)).max(0);
            gl.viewport(rect.x, y, rect.width as i32, rect.height as i32);
            gl.enable(glow::SCISSOR_TEST);
            gl.scissor(rect.x, y, rect.width as i32, rect.height as i32);
        });
    }

    /// Binds a target and sets the state a frame starts from.
    ///
    /// Setting the state here rather than per pass is what makes "a frame does not inherit
    /// the last frame's state" true: whatever a pass left behind, the next frame begins
    /// from this.
    pub(crate) fn begin(&mut self, target: &Framebuffer) -> Result<(), RenderError> {
        let (width, height) = target.texture.size;
        self.viewport = (width, height);
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: the framebuffer belongs to this context and outlives the frame. The
                // state set here is the state every pass expects.
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target.framebuffer));
                gl.viewport(0, 0, width, height);
                gl.disable(glow::SCISSOR_TEST);
                gl.enable(glow::BLEND);
                // Every pass outputs premultiplied colour, which is the only blend that agrees
                // with the software path's premultiplied compositing.
                gl.blend_func_separate(
                    glow::ONE,
                    glow::ONE_MINUS_SRC_ALPHA,
                    glow::ONE,
                    glow::ONE_MINUS_SRC_ALPHA,
                );
            })
            .map_err(context_lost)
    }

    /// Binds `target` again after a call that read it, which leaves the default framebuffer bound, so the passes that
    /// follow draw into the target and not into nothing.
    pub(crate) fn bind(&mut self, target: &Framebuffer) -> Result<(), RenderError> {
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: the framebuffer belongs to this context and outlives the frame; binding changes no other
                // state, so the scissor and the blend the frame set are kept.
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target.framebuffer));
            })
            .map_err(context_lost)
    }

    /// Ends the frame: sends the passes to the driver so a readback sees them.
    pub(crate) fn end(&mut self) -> Result<(), RenderError> {
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: flushing sends the commands already issued and changes no state.
                gl.flush();
            })
            .map_err(context_lost)
    }

    /// Replaces the destination rather than blending over it: the next pass writes its colour and
    /// alpha as they are. [`Self::blend_premultiplied`] restores the blend every pass expects.
    pub(crate) fn blend_replace(&mut self) -> Result<(), RenderError> {
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: the blend state belongs to this context; the caller restores it with
                // `blend_premultiplied` before the next pass.
                gl.blend_func_separate(glow::ONE, glow::ZERO, glow::ONE, glow::ZERO);
            })
            .map_err(context_lost)
    }

    /// Restores the premultiplied blend every pass expects after [`Self::blend_replace`].
    pub(crate) fn blend_premultiplied(&mut self) -> Result<(), RenderError> {
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: restores the blend state `begin` sets, changing nothing else.
                gl.blend_func_separate(
                    glow::ONE,
                    glow::ONE_MINUS_SRC_ALPHA,
                    glow::ONE,
                    glow::ONE_MINUS_SRC_ALPHA,
                );
            })
            .map_err(context_lost)
    }

    /// Restricts every following pass to `rect`, or lifts the restriction.
    ///
    /// A frame's damage is enforced here rather than by intersecting each quad, so a pass
    /// that draws outside its own rectangle — a shadow's falloff, a blur's taps — still
    /// cannot touch a pixel the frame did not damage.
    pub(crate) fn scissor(&mut self, rect: Option<Rect>) {
        let (_, height) = self.viewport;
        let _ = self.renderer.with_context(|gl| unsafe {
            // SAFETY: the scissor rectangle is stated in framebuffer coordinates, which is why
            // the y axis is flipped here: the compositor counts from the top, GL from the
            // bottom. A disabled scissor is also the state the next `begin` sets.
            match rect {
                Some(rect) => {
                    gl.enable(glow::SCISSOR_TEST);
                    let y = height - (rect.y + rect.height as i32);
                    gl.scissor(rect.x, y.max(0), rect.width as i32, rect.height as i32);
                }
                None => gl.disable(glow::SCISSOR_TEST),
            }
        });
    }

    /// Clears a whole target to `colour`.
    pub(crate) fn clear(&mut self, target: &Framebuffer, colour: Color) {
        let _ = self.renderer.with_context(|gl| unsafe {
            // SAFETY: the target belongs to this context; the clear is unrestricted because
            // the scissor is disabled first.
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target.framebuffer));
            gl.disable(glow::SCISSOR_TEST);
            gl.clear_color(colour.r, colour.g, colour.b, colour.a);
            gl.clear(glow::COLOR_BUFFER_BIT);
        });
    }

    /// Clears the depth buffer of `target` to the far plane, within the current scissor.
    pub(crate) fn clear_depth(&mut self, target: &Framebuffer) {
        let _ = self.renderer.with_context(|gl| unsafe {
            // SAFETY: the target belongs to this context; the clear honours the scissor the caller
            // set, so a damage-limited frame clears only its damage rectangles.
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target.framebuffer));
            gl.depth_mask(true);
            gl.clear_depth_f32(1.0);
            gl.clear(glow::DEPTH_BUFFER_BIT);
        });
    }

    /// Copies `rect` of `from` into the same rectangle of `to`.
    pub(crate) fn copy(&mut self, from: &Framebuffer, to: &Framebuffer, rect: Rect) -> Result<(), RenderError> {
        let (_, height) = from.texture.size;
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: both framebuffers belong to this context and are ordinary colour
                // attachments of the same size, which is the requirement `glBlitFramebuffer`
                // states. The y axis is flipped here exactly as `scissor` flips it.
                let top = height - (rect.y + rect.height as i32);
                let bottom = top + rect.height as i32;
                let left = rect.x;
                let right = left + rect.width as i32;
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(from.framebuffer));
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(to.framebuffer));
                gl.blit_framebuffer(
                    left,
                    top,
                    right,
                    bottom,
                    left,
                    top,
                    right,
                    bottom,
                    glow::COLOR_BUFFER_BIT,
                    glow::NEAREST,
                );
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            })
            .map_err(context_lost)
    }

    /// Queues a copy of `src` of `from` into `dst` of `to`, a texture the caller owns. The caller waits for it
    /// ([`Self::wait`]) or fences it ([`Self::native_fence`]) before another process reads `to`.
    ///
    /// `src` is in the pixels of `from` as an output is described, top-left first. `dst` is in the rows of
    /// `to` as GL counts them: row 0 is the first row of the texture's storage, which for a client's dmabuf is its
    /// first memory row. `reverse` flips the copy vertically, which is what turns the top-first rows of a frame into
    /// the top-first memory rows of a buffer, because a framebuffer's own row 0 is the bottom of the picture it holds.
    ///
    /// # Errors
    ///
    /// [`RenderError::Unavailable`] when `to` cannot be a framebuffer's colour attachment, and
    /// [`RenderError::Failed`] when the context is lost.
    pub(crate) fn queue_blit_into(
        &mut self,
        from: &Framebuffer,
        to: Texture,
        src: Rect,
        dst: Rect,
        reverse: bool,
    ) -> Result<(), RenderError> {
        let (_, source_height) = from.texture.size;
        let Self { renderer, scratch, .. } = self;
        renderer
            .with_context(|gl| unsafe {
                // SAFETY: `from` and `to` belong to this context, `to` is kept alive by the caller for the whole
                // call, and the scratch framebuffer is made here and kept. The scissor test is disabled because
                // it limits a blit as it limits a draw; the framebuffer bindings are restored before returning.
                let framebuffer = scratch_over(gl, scratch, to)?;
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(from.framebuffer));
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(framebuffer));
                blit_rows(gl, source_height, src, dst, reverse);
                gl.framebuffer_texture_2d(
                    glow::DRAW_FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    None,
                    0,
                );
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                Ok(())
            })
            .map_err(context_lost)?
    }

    /// A sync file that signals once every command issued so far is complete: an `EGL_ANDROID_native_fence_sync` fence,
    /// which another process can wait on. A driver that makes no native fence has the commands waited for here instead,
    /// and the answer is `None`.
    ///
    /// # Errors
    ///
    /// [`RenderError::Failed`] when the context is lost.
    pub(crate) fn native_fence(&mut self) -> Result<Option<OwnedFd>, RenderError> {
        // A fence that cannot be made at all has had the commands finished by `fence`.
        let Ok(fence) = self.fence().map_err(context_lost)? else {
            return Ok(None);
        };
        match fence.is_native().then(|| fence.export()) {
            Some(Ok(file)) => Ok(Some(file)),
            Some(Err(error)) => {
                log::debug!(area = "render", %error, "a native fence could not be exported; the copy was waited for");
                self.wait();
                Ok(None)
            }
            None => {
                self.wait();
                Ok(None)
            }
        }
    }

    /// Copies `src` of `from` into `dst` of the target `to`, like [`Self::queue_blit_into`] but into a target of this
    /// renderer's own and without waiting: the next pass that samples `to` is ordered after the copy by the driver.
    ///
    /// # Errors
    ///
    /// [`RenderError::Failed`] when the context is lost.
    pub(crate) fn blit_between(
        &mut self,
        from: &Framebuffer,
        to: &Framebuffer,
        src: Rect,
        dst: Rect,
        reverse: bool,
    ) -> Result<(), RenderError> {
        let (_, source_height) = from.texture.size;
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: both framebuffers belong to this context and outlive the call; the bindings are restored
                // before returning.
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(from.framebuffer));
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(to.framebuffer));
                blit_rows(gl, source_height, src, dst, reverse);
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            })
            .map_err(context_lost)
    }

    /// Writes `bytes`, `rect.height` rows of `rect.width` RGBA pixels, into `rect` of `to`, and waits for the write.
    ///
    /// `rect` is in the rows of `to` as GL counts them, and the first row of `bytes` is written to `rect.y`.
    pub(crate) fn upload_into(&mut self, to: Texture, rect: Rect, bytes: &[u8]) -> Result<(), RenderError> {
        self.write_texture(to, rect, bytes)?;
        self.wait();
        Ok(())
    }

    /// [`Self::upload_into`] without the wait: the write is queued behind the commands before it and ahead of the ones
    /// after, which is all a pass that samples the texture next needs.
    pub(crate) fn write_texture(&mut self, to: Texture, rect: Rect, bytes: &[u8]) -> Result<(), RenderError> {
        let wanted = rect.width as usize * rect.height as usize * 4;
        if bytes.len() < wanted {
            return Err(RenderError::Failed);
        }
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: `to` belongs to this context and is kept alive by the caller; `bytes` holds at least the
                // `width * height * 4` bytes the upload reads, which is checked above, and the unpack alignment
                // (four bytes by default) is what an RGBA8 row satisfies.
                gl.bind_texture(glow::TEXTURE_2D, Some(to.handle));
                gl.tex_sub_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    rect.x,
                    rect.y,
                    rect.width as i32,
                    rect.height as i32,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(&bytes[..wanted])),
                );
                gl.bind_texture(glow::TEXTURE_2D, None);
            })
            .map_err(context_lost)
    }

    /// Writes the rectangles `rects` of a client's shared-memory buffer into `texture`, which holds an earlier picture of
    /// the same size and layout (Smithay's import of a buffer of the surface). The rows are read from the client's pool
    /// where they lie, as Smithay's own import reads them, so nothing is copied on the way. The rectangles are in the
    /// buffer's pixels and are clipped to it.
    ///
    /// # Errors
    ///
    /// [`RenderError::Failed`] when the buffer is not shared memory, its layout has no texture format, its size is not
    /// the texture's, its rows do not fit its pool, or the context is lost. Nothing was written then.
    pub(crate) fn write_shm(
        &mut self,
        texture: &GlesTexture,
        buffer: &WlBuffer,
        rects: &[Rect],
    ) -> Result<(), RenderError> {
        let size = texture.size();
        let renderer: &mut GlesRenderer = self.renderer.borrow_mut();
        with_buffer_contents(buffer, |pointer, length, data| {
            let fourcc = shm_format_to_fourcc(data.format).ok_or(RenderError::Failed)?;
            let (_, format, kind) = fourcc_to_gl_formats(fourcc).ok_or(RenderError::Failed)?;
            let pixel = gl_bpp(format, kind).ok_or(RenderError::Failed)? / 8;
            let (Ok(offset), Ok(stride), Ok(width), Ok(height)) = (
                usize::try_from(data.offset),
                usize::try_from(data.stride),
                u32::try_from(data.width),
                u32::try_from(data.height),
            ) else {
                return Err(RenderError::Failed);
            };
            let fits = (height as usize)
                .checked_sub(1)
                .and_then(|rows| rows.checked_mul(stride))
                .and_then(|bytes| bytes.checked_add(offset)?.checked_add(width as usize * pixel))
                .is_some_and(|end| end <= length);
            if pointer.is_null() || (data.width, data.height) != (size.w, size.h) || stride % pixel != 0 || !fits {
                return Err(RenderError::Failed);
            }
            let buffer_rect = Rect::new(0, 0, width, height);
            renderer
                .with_context(|gl| unsafe {
                    // SAFETY: `texture` belongs to this context and the caller keeps it alive. Smithay keeps the pool
                    // mapped while this closure runs and turns a client that shrank it into an error. Every rectangle
                    // is clipped to the buffer, whose rows were checked above to lie inside the mapping, and the row
                    // length and skips make the driver read only those rows; it reads them before the call returns.
                    gl.BindTexture(ffi::TEXTURE_2D, texture.tex_id());
                    gl.PixelStorei(ffi::UNPACK_ROW_LENGTH, (stride / pixel) as i32);
                    for rect in rects.iter().filter_map(|rect| rect.intersection(buffer_rect)) {
                        gl.PixelStorei(ffi::UNPACK_SKIP_PIXELS, rect.x);
                        gl.PixelStorei(ffi::UNPACK_SKIP_ROWS, rect.y);
                        gl.TexSubImage2D(
                            ffi::TEXTURE_2D,
                            0,
                            rect.x,
                            rect.y,
                            rect.width as i32,
                            rect.height as i32,
                            format,
                            kind,
                            pointer.add(offset).cast(),
                        );
                    }
                    gl.PixelStorei(ffi::UNPACK_SKIP_PIXELS, 0);
                    gl.PixelStorei(ffi::UNPACK_SKIP_ROWS, 0);
                    gl.PixelStorei(ffi::UNPACK_ROW_LENGTH, 0);
                    gl.BindTexture(ffi::TEXTURE_2D, 0);
                })
                .map_err(context_lost)
        })
        .map_err(|error| {
            log::debug!(area = "render", ?error, "a client buffer's pool could not be read");
            RenderError::Failed
        })?
    }

    /// Writes the `rects` of `image` into `texture`, which holds the picture before and has the image's size. The
    /// rectangles are in the picture's pixels and are clipped to it.
    ///
    /// # Errors
    ///
    /// [`RenderError::Failed`] when the image's size is not the texture's, its rows do not fit its bytes, or the context
    /// is lost. Nothing was written then.
    pub(crate) fn write_picture(
        &mut self,
        texture: &GlesTexture,
        image: &Image,
        rects: &[Rect],
    ) -> Result<(), RenderError> {
        let size = texture.size();
        let (width, height) = (image.size().width, image.size().height);
        let stride = image.stride();
        let fits = (height as usize)
            .checked_sub(1)
            .and_then(|rows| rows.checked_mul(stride))
            .and_then(|bytes| bytes.checked_add(width as usize * 4))
            .is_some_and(|end| end <= image.data().len());
        if (width as i32, height as i32) != (size.w, size.h) || !stride.is_multiple_of(4) || !fits {
            return Err(RenderError::Failed);
        }
        let (_, format, kind) = fourcc_to_gl_formats(READBACK_FORMAT).ok_or(RenderError::Failed)?;
        let renderer: &mut GlesRenderer = self.renderer.borrow_mut();
        let buffer_rect = Rect::new(0, 0, width, height);
        let data = image.data();
        renderer
            .with_context(|gl| unsafe {
                // SAFETY: `texture` belongs to this context and the caller keeps it alive. The image's rows were checked
                // above to lie inside its bytes, every rectangle is clipped to the picture, and the row length and skips
                // make the driver read only those rows; it reads them before the call returns.
                gl.BindTexture(ffi::TEXTURE_2D, texture.tex_id());
                gl.PixelStorei(ffi::UNPACK_ROW_LENGTH, (stride / 4) as i32);
                for rect in rects.iter().filter_map(|rect| rect.intersection(buffer_rect)) {
                    gl.PixelStorei(ffi::UNPACK_SKIP_PIXELS, rect.x);
                    gl.PixelStorei(ffi::UNPACK_SKIP_ROWS, rect.y);
                    gl.TexSubImage2D(
                        ffi::TEXTURE_2D,
                        0,
                        rect.x,
                        rect.y,
                        rect.width as i32,
                        rect.height as i32,
                        format,
                        kind,
                        data.as_ptr().cast(),
                    );
                }
                gl.PixelStorei(ffi::UNPACK_SKIP_PIXELS, 0);
                gl.PixelStorei(ffi::UNPACK_SKIP_ROWS, 0);
                gl.PixelStorei(ffi::UNPACK_ROW_LENGTH, 0);
                gl.BindTexture(ffi::TEXTURE_2D, 0);
            })
            .map_err(context_lost)
    }

    /// Reads a whole texture back as RGBA8, first storage row first.
    ///
    /// # Errors
    ///
    /// [`RenderError::Unavailable`] when `from` cannot be a framebuffer's colour attachment, and
    /// [`RenderError::Failed`] when the context is lost.
    pub(crate) fn read_texture(&mut self, from: Texture) -> Result<Vec<u8>, RenderError> {
        self.waits += 1;
        let (width, height) = from.size;
        let mut bytes = vec![0u8; width.max(0) as usize * 4 * height.max(0) as usize];
        let Self { renderer, scratch, .. } = self;
        renderer
            .with_context(|gl| unsafe {
                // SAFETY: `from` belongs to this context and is kept alive by the caller; the buffer is exactly
                // the size the read needs, and the pack alignment is what an RGBA8 row satisfies. The texture is
                // detached again, so the scratch framebuffer holds no reference to a client's buffer.
                let framebuffer = scratch_over(gl, scratch, from)?;
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(framebuffer));
                gl.read_pixels(
                    0,
                    0,
                    width,
                    height,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::Slice(Some(bytes.as_mut_slice())),
                );
                gl.framebuffer_texture_2d(
                    glow::READ_FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    None,
                    0,
                );
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                Ok(())
            })
            .map_err(context_lost)??;
        Ok(bytes)
    }

    /// Draws one quad with `program`.
    ///
    /// The caller has already packed the program's uniforms, so this is the whole of a
    /// pass: upload the geometry and the uniforms, draw six vertices, and leave nothing
    /// enabled that the next pass does not expect.
    pub(crate) fn draw(
        &mut self,
        program: &Program,
        bytes: &[u8],
        quad: Rect,
        texture: Option<Texture>,
        placement: QuadPlacement,
    ) -> Result<(), RenderError> {
        self.draw_with(program, bytes, None, quad, texture, placement)
    }

    /// [`Self::draw`] for a user shader's program, which has a second uniform block and may sample a backdrop.
    ///
    /// `user.block` is the packed `gnoblin_user` block, and `user.backdrop` the texture on the backdrop's unit, which
    /// the program reads only when its source calls `backdrop`.
    ///
    /// # Errors
    ///
    /// [`RenderError::Failed`] when the program's blocks and the inputs do not agree, or the context is lost.
    pub(crate) fn draw_with(
        &mut self,
        program: &Program,
        bytes: &[u8],
        user: Option<UserInputs<'_>>,
        quad: Rect,
        texture: Option<Texture>,
        placement: QuadPlacement,
    ) -> Result<(), RenderError> {
        self.draw_cells(program, bytes, user, quad, texture, placement, &[Cell::WHOLE])
    }

    /// [`Self::draw_with`] for a quad drawn as `cells` ([`gnoblin_render_frame::mesh`]): two triangles a cell, each corner
    /// moved as its cell says. A quad of a bent layer is drawn this way.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_cells(
        &mut self,
        program: &Program,
        bytes: &[u8],
        user: Option<UserInputs<'_>>,
        quad: Rect,
        texture: Option<Texture>,
        placement: QuadPlacement,
        cells: &[Cell],
    ) -> Result<(), RenderError> {
        if program.user.is_some() != user.is_some() {
            log::debug!(
                area = "render",
                "a program was drawn with the wrong number of uniform blocks"
            );
            return Err(RenderError::Failed);
        }
        let user_block = user.as_ref().map(|inputs| inputs.block);
        let backdrop = user.as_ref().and_then(|inputs| inputs.backdrop);
        let (width, height) = self.viewport;
        let texture = texture.unwrap_or(self.white);
        // Two triangles a cell, each vertex carrying the unit position, the destination, the viewport,
        // the clip columns, the parameters and its cell. Per-vertex rather than a uniform so the fragment
        // stage is the only stage with a uniform block. A flat quad sends zero columns and a
        // clear `projected` flag, so the vertex stage keeps the flat formula.
        let (projected, columns) = match placement.columns_for(quad) {
            Some(columns) => (1.0f32, columns),
            None => (0.0, [[0.0f32; 4]; 3]),
        };
        let mut geometry: Vec<u8> = Vec::with_capacity(cells.len() * 6 * VERTEX_FLOATS * 4);
        for cell in cells {
            let cell = cell.floats();
            for (x, y) in [
                (0.0f32, 0.0f32),
                (1.0, 0.0),
                (0.0, 1.0),
                (0.0, 1.0),
                (1.0, 0.0),
                (1.0, 1.0),
            ] {
                let head = [
                    x,
                    y,
                    quad.x as f32,
                    quad.y as f32,
                    quad.width as f32,
                    quad.height as f32,
                    width as f32,
                    height as f32,
                ];
                let tail = [projected, placement.depth_value, 0.0, 0.0];
                for value in head
                    .into_iter()
                    .chain(columns.iter().flatten().copied())
                    .chain(tail)
                    .chain(cell)
                {
                    geometry.extend_from_slice(&value.to_ne_bytes());
                }
            }
        }
        let vertices = (cells.len() * 6) as i32;
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: every name used here belongs to this context. The attribute pointers
                // are set with the stride and offsets of the geometry just built, and every
                // attribute and buffer this changes is reset before returning, so the next
                // pass — whatever program it uses — starts from the same state.
                gl.use_program(Some(program.program));
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(program.geometry));
                gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &geometry, glow::DYNAMIC_DRAW);
                let stride = (VERTEX_FLOATS * 4) as i32;
                // Attribute offsets in floats: position 0, quad 2, viewport 6, the clip columns
                // 8, 12 and 16, the parameters 20, and the cell 24 with its corners' moves 28 and 32.
                for (index, size, offset) in [
                    (0u32, 2i32, 0i32),
                    (1, 4, 2),
                    (2, 2, 6),
                    (3, 4, 8),
                    (4, 4, 12),
                    (5, 4, 16),
                    (6, 4, 20),
                    (7, 4, 24),
                    (8, 4, 28),
                    (9, 4, 32),
                ] {
                    gl.enable_vertex_attrib_array(index);
                    gl.vertex_attrib_pointer_f32(index, size, glow::FLOAT, false, stride, offset * 4);
                }

                gl.bind_buffer(glow::UNIFORM_BUFFER, Some(program.buffer));
                gl.buffer_data_u8_slice(glow::UNIFORM_BUFFER, bytes, glow::DYNAMIC_DRAW);
                gl.bind_buffer_base(glow::UNIFORM_BUFFER, UNIFORM_BINDING, Some(program.buffer));
                if let (Some(buffer), Some(block)) = (program.user, user_block) {
                    gl.bind_buffer(glow::UNIFORM_BUFFER, Some(buffer));
                    gl.buffer_data_u8_slice(glow::UNIFORM_BUFFER, block, glow::DYNAMIC_DRAW);
                    gl.bind_buffer_base(glow::UNIFORM_BUFFER, USER_BINDING, Some(buffer));
                }

                gl.active_texture(glow::TEXTURE0 + TEXTURE_UNIT);
                gl.bind_texture(glow::TEXTURE_2D, Some(texture.handle));
                // The filter is set per draw rather than once per texture: a texture this
                // renderer did not create — a client's imported buffer — keeps GL's default
                // `NEAREST_MIPMAP_LINEAR`, and a texture without mipmaps sampled with a
                // mipmap filter is *incomplete*, which samples as opaque black. Setting it
                // here is the same thing Smithay's own texture draw does, and it is why a
                // client's pixels show.
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
                if let Some(backdrop) = backdrop {
                    gl.active_texture(glow::TEXTURE0 + BACKDROP_UNIT);
                    gl.bind_texture(glow::TEXTURE_2D, Some(backdrop.handle));
                    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
                    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
                    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
                    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
                    gl.active_texture(glow::TEXTURE0 + TEXTURE_UNIT);
                }
                match placement.stencil {
                    Stencil::Off => gl.disable(glow::STENCIL_TEST),
                    Stencil::Test(depth) => {
                        gl.enable(glow::STENCIL_TEST);
                        gl.stencil_func(glow::EQUAL, i32::from(depth), 0xff);
                        gl.stencil_op(glow::KEEP, glow::KEEP, glow::KEEP);
                    }
                    Stencil::Push(depth) => {
                        gl.enable(glow::STENCIL_TEST);
                        gl.stencil_func(glow::EQUAL, i32::from(depth) - 1, 0xff);
                        gl.stencil_op(glow::KEEP, glow::KEEP, glow::INCR);
                        gl.color_mask(false, false, false, false);
                    }
                    Stencil::Pop(depth) => {
                        gl.enable(glow::STENCIL_TEST);
                        gl.stencil_func(glow::EQUAL, i32::from(depth), 0xff);
                        gl.stencil_op(glow::KEEP, glow::KEEP, glow::DECR);
                        gl.color_mask(false, false, false, false);
                    }
                }
                match placement.depth {
                    Depth::Off => gl.disable(glow::DEPTH_TEST),
                    Depth::Opaque => {
                        gl.enable(glow::DEPTH_TEST);
                        gl.depth_func(glow::LESS);
                        gl.depth_mask(true);
                    }
                    Depth::Transparent => {
                        gl.enable(glow::DEPTH_TEST);
                        gl.depth_func(glow::LEQUAL);
                        gl.depth_mask(false);
                    }
                }
                gl.draw_arrays(glow::TRIANGLES, 0, vertices);
                gl.color_mask(true, true, true, true);

                gl.bind_texture(glow::TEXTURE_2D, None);
                if backdrop.is_some() {
                    gl.active_texture(glow::TEXTURE0 + BACKDROP_UNIT);
                    gl.bind_texture(glow::TEXTURE_2D, None);
                    gl.active_texture(glow::TEXTURE0 + TEXTURE_UNIT);
                }
                gl.bind_buffer(glow::ARRAY_BUFFER, None);
                gl.bind_buffer(glow::UNIFORM_BUFFER, None);
                gl.disable_vertex_attrib_array(0);
                gl.disable_vertex_attrib_array(1);
                gl.disable_vertex_attrib_array(2);
                for index in 3..=9 {
                    gl.disable_vertex_attrib_array(index);
                }
            })
            .map_err(context_lost)
    }

    /// Reads a whole target back, bottom row first, as RGBA8.
    ///
    /// A half-float target (an HDR output's working space, sRGB-encoded with values past 1.0) is read as floats and
    /// clamped to eight bits: a capture of an HDR output is its SDR picture, with highlights brighter than SDR white
    /// clipped to it. The HDR10 signal is never read.
    pub(crate) fn read(&mut self, target: &Framebuffer) -> Result<Vec<u8>, RenderError> {
        if target.storage == Storage::Rgba16F {
            return self.read_floats(target);
        }
        if target.storage != Storage::Rgba8 {
            return Err(RenderError::Failed);
        }
        self.waits += 1;
        let (width, height) = target.texture.size;
        let mut bytes = vec![0u8; width as usize * 4 * height as usize];
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: the framebuffer belongs to this context; the buffer is exactly the size
                // the read needs, and the pack alignment (four bytes by default) is what an RGBA8
                // row always satisfies.
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target.framebuffer));
                gl.read_pixels(
                    0,
                    0,
                    width,
                    height,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::Slice(Some(bytes.as_mut_slice())),
                );
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            })
            .map_err(context_lost)?;
        Ok(bytes)
    }

    /// [`Self::read`] of a half-float target: [`Self::read_working`], each channel clamped to 0..1 and rounded to eight
    /// bits.
    fn read_floats(&mut self, target: &Framebuffer) -> Result<Vec<u8>, RenderError> {
        Ok(self
            .read_working(target)?
            .into_iter()
            .map(|value| (value.clamp(0.0, 1.0) * 255.0).round() as u8)
            .collect())
    }

    /// Every channel of a half-float target as it is, bottom row first: read as `RGBA`/`FLOAT`, which GLES 3 reads
    /// from a float colour buffer.
    pub(crate) fn read_working(&mut self, target: &Framebuffer) -> Result<Vec<f32>, RenderError> {
        self.waits += 1;
        let (width, height) = target.texture.size;
        let mut floats = vec![0u8; width as usize * 16 * height as usize];
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: the framebuffer belongs to this context; the buffer is exactly the size an RGBA float read of
                // it needs, and a 16-byte row of one pixel satisfies the default pack alignment.
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target.framebuffer));
                gl.read_pixels(
                    0,
                    0,
                    width,
                    height,
                    glow::RGBA,
                    glow::FLOAT,
                    glow::PixelPackData::Slice(Some(floats.as_mut_slice())),
                );
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            })
            .map_err(context_lost)?;
        Ok(floats
            .as_chunks::<4>()
            .0
            .iter()
            .map(|channel| f32::from_ne_bytes(*channel))
            .collect())
    }

    /// The codes of a ten-bit target's pixel `(x, y)` (GL's rows: `y` 0 is the bottom), red, green, blue and alpha: what
    /// a test reads of an HDR output's signal.
    #[cfg(test)]
    pub(crate) fn read_ten_bit(&mut self, target: &Framebuffer, (x, y): (i32, i32)) -> Result<[u16; 4], RenderError> {
        let mut word = [0u8; 4];
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: the framebuffer belongs to this context, and one packed pixel is four bytes, which GLES 3
                // reads from an `RGB10_A2` colour buffer as `RGBA`/`UNSIGNED_INT_2_10_10_10_REV`.
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target.framebuffer));
                gl.read_pixels(
                    x,
                    y,
                    1,
                    1,
                    glow::RGBA,
                    glow::UNSIGNED_INT_2_10_10_10_REV,
                    glow::PixelPackData::Slice(Some(&mut word)),
                );
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            })
            .map_err(context_lost)?;
        let packed = u32::from_ne_bytes(word);
        Ok([
            (packed & 0x3ff) as u16,
            ((packed >> 10) & 0x3ff) as u16,
            ((packed >> 20) & 0x3ff) as u16,
            (packed >> 30) as u16,
        ])
    }

    /// A texture with known pixels, so a test can exercise a sample without a Wayland
    /// client.
    #[cfg(test)]
    pub(crate) fn texture(&mut self, size: (i32, i32), pixels: &[u8]) -> Result<Texture, RenderError> {
        let (width, height) = size;
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: the name belongs to this context and is stored in the returned texture;
                // the slice is `width * height * 4` bytes, which the caller guarantees.
                let name = gl.create_texture().map_err(|error| {
                    log::debug!(area = "render", %error, "no test texture");
                    RenderError::Unavailable
                })?;
                gl.bind_texture(glow::TEXTURE_2D, Some(name));
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RGBA8 as i32,
                    width,
                    height,
                    0,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(pixels)),
                );
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::NEAREST as i32);
                gl.bind_texture(glow::TEXTURE_2D, None);
                Ok(Texture { handle: name, size })
            })
            .map_err(context_lost)?
    }
}

/// Attaches `texture` to the scratch framebuffer, making the framebuffer first when there is none yet, and answers
/// it bound as both the read and the draw target.
///
/// # Safety
///
/// `gl` is the current context and `texture` is one of its textures.
unsafe fn scratch_over(
    gl: &glow::Context,
    scratch: &mut Option<glow::Framebuffer>,
    texture: Texture,
) -> Result<glow::Framebuffer, RenderError> {
    let framebuffer = match *scratch {
        Some(framebuffer) => framebuffer,
        None => {
            // SAFETY: the name belongs to the current context, which frees it with the context.
            let created = unsafe { gl.create_framebuffer() }.map_err(|error| {
                log::debug!(area = "render", %error, "no scratch framebuffer");
                RenderError::Unavailable
            })?;
            *scratch = Some(created);
            created
        }
    };
    // SAFETY: both names belong to the current context, as the caller promises.
    let status = unsafe {
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(texture.handle),
            0,
        );
        gl.check_framebuffer_status(glow::FRAMEBUFFER)
    };
    if status != glow::FRAMEBUFFER_COMPLETE {
        log::debug!(area = "render", "a client's texture cannot be a framebuffer attachment");
        // SAFETY: as above.
        unsafe {
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, None, 0);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
        return Err(RenderError::Unavailable);
    }
    Ok(framebuffer)
}

/// The blit of [`GlContext::queue_blit_into`] and [`GlContext::blit_between`], between the framebuffers already bound: `src` of
/// the source, whose rows count from the bottom, into `dst` of the destination, in GL's row order, flipped when `reverse`.
///
/// # Safety
///
/// The read and draw framebuffers must be bound and belong to the current context.
unsafe fn blit_rows(gl: &glow::Context, source_height: i32, src: Rect, dst: Rect, reverse: bool) {
    // SAFETY: the caller's contract; the scissor test is disabled because it limits a blit as it limits a draw.
    unsafe {
        gl.disable(glow::SCISSOR_TEST);
        let source_top = source_height - src.y;
        let source_bottom = source_top - src.height as i32;
        let (first, last) = (dst.y, dst.y + dst.height as i32);
        let (destination_start, destination_end) = if reverse { (last, first) } else { (first, last) };
        gl.blit_framebuffer(
            src.x,
            source_bottom,
            src.x + src.width as i32,
            source_top,
            dst.x,
            destination_start,
            dst.x + dst.width as i32,
            destination_end,
            glow::COLOR_BUFFER_BIT,
            glow::NEAREST,
        );
    }
}

/// `GL_TIME_ELAPSED_EXT`.
const TIME_ELAPSED: u32 = 0x88BF;
/// `GL_GPU_DISJOINT_EXT`.
const GPU_DISJOINT: u32 = 0x8FBB;

impl Gpu for GlContext {
    type Query = glow::Query;
    type Fence = glow::Fence;

    fn begin_query(&mut self) -> Option<glow::Query> {
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: the query is made and started on this context, and ended by `end_query` before any other
                // query starts: shader draws do not nest.
                let query = gl.create_query().ok()?;
                gl.begin_query(TIME_ELAPSED, query);
                Some(query)
            })
            .ok()
            .flatten()
    }

    fn end_query(&mut self) {
        let _ = self.renderer.with_context(|gl| unsafe {
            // SAFETY: ends the query `begin_query` started on this context.
            gl.end_query(TIME_ELAPSED);
        });
    }

    fn query_state(&mut self, query: glow::Query) -> QueryState {
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: the query belongs to this context. `QUERY_RESULT_AVAILABLE` never blocks, and the result is
                // only read when it says the result is there.
                if gl.get_query_parameter_u32(query, glow::QUERY_RESULT_AVAILABLE) == 0 {
                    return QueryState::Pending;
                }
                let nanoseconds = gl.get_query_parameter_u32(query, glow::QUERY_RESULT);
                QueryState::Done(Duration::from_nanos(u64::from(nanoseconds)))
            })
            .unwrap_or(QueryState::Pending)
    }

    fn take_disjoint(&mut self) -> bool {
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: reading an integer parameter needs only a current context; the driver clears the flag.
                gl.get_parameter_i32(GPU_DISJOINT) != 0
            })
            .unwrap_or(true)
    }

    fn delete_query(&mut self, query: glow::Query) {
        let _ = self.renderer.with_context(|gl| unsafe {
            // SAFETY: the query belongs to this context and is not used again.
            gl.delete_query(query);
        });
    }

    fn fence(&mut self) -> Option<glow::Fence> {
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: a fence after the commands issued so far, on this context. The flush sends them to the driver so
                // the fence can signal without another call, and does not wait.
                let fence = gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0).ok()?;
                gl.flush();
                Some(fence)
            })
            .ok()
            .flatten()
    }

    fn fence_signalled(&mut self, fence: glow::Fence) -> bool {
        self.renderer
            .with_context(|gl| unsafe {
                // SAFETY: the fence belongs to this context; `glGetSynciv` reads its status and never blocks.
                gl.get_sync_status(fence) == glow::SIGNALED
            })
            .unwrap_or(true)
    }

    fn delete_fence(&mut self, fence: glow::Fence) {
        let _ = self.renderer.with_context(|gl| unsafe {
            // SAFETY: the fence belongs to this context and is not used again.
            gl.delete_sync(fence);
        });
    }
}

/// One GLSL stage, compiled.
fn compile(gl: &glow::Context, vertex: bool, source: &str) -> Result<glow::Shader, CompileFailure> {
    let stage = if vertex { Stage::Vertex } else { Stage::Fragment };
    unsafe {
        // SAFETY: `source` is a complete GLSL stage; the name created here is deleted by the
        // caller once it is linked or its sibling fails, so no shader object outlives the link.
        let shader = gl.create_shader(if vertex {
            glow::VERTEX_SHADER
        } else {
            glow::FRAGMENT_SHADER
        });
        let shader = match shader {
            Ok(shader) => shader,
            Err(log) => return Err(CompileFailure { stage, log }),
        };
        gl.shader_source(shader, source);
        gl.compile_shader(shader);
        if gl.get_shader_compile_status(shader) {
            return Ok(shader);
        }
        let log = gl.get_shader_info_log(shader);
        gl.delete_shader(shader);
        Err(CompileFailure { stage, log })
    }
}

/// The one render failure for a lost context, logged where it happened.
fn context_lost(error: GlesError) -> RenderError {
    log::debug!(area = "render", ?error, "the GLES context is not current");
    RenderError::Failed
}

/// A lost context while compiling, which is a link failure with nothing to point at.
fn context_compile_lost(error: GlesError) -> CompileFailure {
    log::debug!(area = "render", ?error, "the GLES context is not current");
    CompileFailure {
        stage: Stage::Link,
        log: "the GLES context is not current".to_owned(),
    }
}

/// What a user shader's draw uploads and binds beyond the shared block: see [`GlContext::draw_with`].
pub(crate) struct UserInputs<'a> {
    /// The packed `gnoblin_user` block.
    pub block: &'a [u8],
    /// The backdrop texture, top row first, when the pass reads it.
    pub backdrop: Option<Texture>,
}

/// A program: the linked GLSL and its uniform buffers.
pub(crate) struct Program {
    program: glow::Program,
    /// The shared uniform block's buffer.
    buffer: glow::Buffer,
    /// The buffer of a user shader's own block, which only a user shader's program has.
    user: Option<glow::Buffer>,
    /// The geometry buffer this program's draws upload their vertices to.
    geometry: glow::Buffer,
}

impl std::fmt::Debug for Program {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Program")
            .field("bytes", &BLOCK_BYTES)
            .finish_non_exhaustive()
    }
}

impl Program {
    /// Packs the uniforms of the next draw. Every pass shares one fixed block, so it cannot fail.
    pub(crate) fn pack(&self, uniforms: &Uniforms, out: &mut Vec<u8>) {
        uniforms.pack(out);
    }
}

/// A texture a pass can sample.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Texture {
    handle: glow::Texture,
    size: (i32, i32),
}

impl Texture {
    /// The texture a client buffer was imported into, if Smithay made one.
    pub(crate) fn from_smithay(texture: &GlesTexture) -> Option<Self> {
        let handle = NonZeroU32::new(texture.tex_id())?;
        Some(Self {
            handle: glow::NativeTexture(handle),
            size: texture.size().into(),
        })
    }

    /// The texture's size in pixels.
    pub(crate) fn size(self) -> (i32, i32) {
        self.size
    }
}

/// The storage of a target's colour texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Storage {
    /// Eight bits a channel: an SDR output's working space, and every picture of one.
    Rgba8,
    /// A half float a channel: an HDR output's working space ([`gnoblin_render_frame::colour::HdrLevels::working`]),
    /// whose values reach past 1.0 and below 0.0.
    Rgba16F,
    /// Ten bits a colour channel: the HDR10 signal an HDR output's scan-out buffers are copied from.
    Rgb10A2,
}

impl Storage {
    /// The internal format, format and type `glTexImage2D` takes for it.
    fn gl(self) -> (i32, u32, u32) {
        match self {
            Self::Rgba8 => (glow::RGBA8 as i32, glow::RGBA, glow::UNSIGNED_BYTE),
            Self::Rgba16F => (glow::RGBA16F as i32, glow::RGBA, glow::HALF_FLOAT),
            Self::Rgb10A2 => (glow::RGB10_A2 as i32, glow::RGBA, glow::UNSIGNED_INT_2_10_10_10_REV),
        }
    }

    /// The bytes one pixel of it holds.
    fn bytes_per_pixel(self) -> u64 {
        match self {
            Self::Rgba8 | Self::Rgb10A2 => COLOUR_BYTES_PER_PIXEL,
            Self::Rgba16F => 2 * COLOUR_BYTES_PER_PIXEL,
        }
    }
}

/// An offscreen target: a colour texture, a depth or stencil buffer and the framebuffer that draws into them.
pub(crate) struct Framebuffer {
    framebuffer: glow::Framebuffer,
    texture: Texture,
    /// The depth buffer of an output's target, or the stencil buffer of a View's; a kept picture has none.
    renderbuffer: Option<glow::Renderbuffer>,
    /// The bytes per pixel the depth or stencil buffer was asked for, so [`Framebuffer::bytes`] counts it.
    attachment_bytes: u64,
    /// The storage of the colour texture; a scan-out buffer's is counted as eight bits a channel.
    storage: Storage,
}

impl Framebuffer {
    /// The target's texture, for a pass that samples what it holds.
    pub(crate) fn texture(&self) -> Texture {
        self.texture
    }

    /// The target's size in pixels.
    pub(crate) fn size(&self) -> Size {
        Size::new(self.texture.size.0 as u32, self.texture.size.1 as u32)
    }

    /// The storage of the colour texture.
    pub(crate) fn storage(&self) -> Storage {
        self.storage
    }

    /// The nominal bytes the target holds: the colour texture and its depth or stencil buffer. A driver may pad or tile
    /// storage, so this is what was asked for and not a promise about what the driver holds.
    pub(crate) fn bytes(&self) -> u64 {
        let size = self.size();
        u64::from(size.width)
            .saturating_mul(u64::from(size.height))
            .saturating_mul(self.storage.bytes_per_pixel().saturating_add(self.attachment_bytes))
    }
}
