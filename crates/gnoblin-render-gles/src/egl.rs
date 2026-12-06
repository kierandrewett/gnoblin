//! The EGL bootstrap: a GLES 3 context on a surfaceless display or on a GBM device.
//!
//! This module is the crate's second FFI shim, and part of the reason the crate opts out
//! of `unsafe_code = "forbid"`: every way to make an EGL display in Smithay is `unsafe`,
//! because Smithay cannot check that the native display a caller names is valid and
//! because it tracks displays process-wide — a second `eglTerminate` on a display this
//! process does not own would invalidate every context on it. The rest of the crate
//! never names this module: [`super::Gles::new`] and [`super::Gles::new_on`] are the only
//! callers, so a session that runs the software path never touches EGL.
//!
//! # Why surfaceless, and why GBM on the hardware path
//!
//! A headless session has no window and no DRM device, and the GLES renderer draws into
//! its own offscreen target — so the context needs no surface, only a display. Mesa's
//! `EGL_MESA_platform_surfaceless` is exactly that: a display not tied to X11, Wayland, a
//! GPU node or a seat, which is why a CI machine with llvmpipe and a developer's machine
//! with a real GPU both work with no configuration.
//!
//! The hardware path is different: its scan-out buffers are allocated by GBM on the DRM
//! node, so the context must be made on that same device or the buffers cannot be drawn
//! into. [`gbm_display`] names that device, and [`context_on`] makes a context on any
//! display the caller holds.
#![allow(unsafe_code)]

use std::sync::Mutex;

use smithay::backend::allocator::gbm::GbmDevice;
use smithay::backend::drm::DrmDeviceFd;
use smithay::backend::egl::context::{GlAttributes, PixelFormatRequirements};
use smithay::backend::egl::ffi;
use smithay::backend::egl::native::EGLSurfacelessDisplay;
use smithay::backend::egl::{EGLContext, EGLDisplay};
use smithay::backend::renderer::glow::GlowRenderer;

use gnoblin_render_frame::error::RenderError;

use crate::log;

/// The surfaceless display, made once and never dropped.
///
/// Smithay terminates a display when the last handle to it drops, and Mesa hands every
/// caller the same surfaceless display. Two renderers made on different threads therefore
/// share one display, and one dropping its handle while the other is still in
/// `EGLDisplay::new` makes Smithay panic (its registry entry is dead before it can be
/// upgraded) or terminates the display under the other renderer's context, which is a
/// segmentation fault. Keeping one handle for the life of the process means the display
/// is never terminated, so neither can happen. The mutex also makes creation itself
/// serial; a failure is not cached, so a later call tries again.
static SURFACELESS: Mutex<Option<EGLDisplay>> = Mutex::new(None);

/// A GLES 3 context on a surfaceless EGL display, wrapped in Smithay's Glow renderer.
///
/// # Errors
///
/// [`RenderError::Unavailable`] when no EGL library, no surfaceless platform or no GLES 3
/// context is available. The reason is logged where it happened, which is what a caller
/// reporting "this machine cannot run the GLES path" needs.
pub(super) fn context() -> Result<GlowRenderer, RenderError> {
    let display = {
        let mut held = SURFACELESS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(display) = held.as_ref() {
            display.clone()
        } else {
            // SAFETY: Smithay's `EGLDisplay::new` is unsafe for two reasons, and neither
            // applies here. It cannot check the native display it is given, and
            // `EGLSurfacelessDisplay` names no pointer at all: it asks the driver for its own
            // surfaceless platform display. Its other caveat is a process that mixes this
            // with its own `eglGetPlatformDisplay`/`eglTerminate` on the same display — this
            // process reaches EGL through Smithay alone, so the display's lifetime is
            // Smithay's to track.
            let display = unsafe { EGLDisplay::new(EGLSurfacelessDisplay) }.map_err(|error| {
                log::debug!(area = "render", ?error, "no surfaceless EGL display");
                RenderError::Unavailable
            })?;
            held.insert(display).clone()
        }
    };
    context_on(&display)
}

/// The EGL display of a GBM device: the display scan-out buffers are allocated for, and the
/// one a context drawing into them must be made on.
///
/// The caller keeps the display for as long as any context made on it lives.
///
/// # Errors
///
/// [`RenderError::Unavailable`] when EGL cannot open the device. The reason is logged.
pub fn gbm_display(device: &GbmDevice<DrmDeviceFd>) -> Result<EGLDisplay, RenderError> {
    // SAFETY: `GbmDevice` names the DRM node this process holds as master, which the seat
    // lent it and which outlives every context on this display because the backend holds
    // the device and the display together and drops the contexts first. Nothing else in the
    // process terminates this display: it is reached through Smithay alone.
    unsafe { EGLDisplay::new(device.clone()) }.map_err(|error| {
        log::debug!(area = "render", ?error, "no EGL display on the GBM device");
        RenderError::Unavailable
    })
}

/// A GLES 3 context on `display`, wrapped in Smithay's Glow renderer.
///
/// The context reports a GPU reset (`EGL_EXT_create_context_robustness`, lose the context on reset) where the display
/// can make one that does; see [`robust_context`].
///
/// # Errors
///
/// [`RenderError::Unavailable`] when the display offers no GLES 3 context. The reason is
/// logged.
pub(super) fn context_on(display: &EGLDisplay) -> Result<GlowRenderer, RenderError> {
    let context = match robust_context(display) {
        Ok(context) => context,
        Err(reason) => {
            log::debug!(
                area = "render",
                reason,
                "no GLES 3 context that reports a GPU reset; making one that does not"
            );
            plain_context(display)?
        }
    };
    log::info!(
        area = "render",
        resets_reported = is_robust(&context),
        "the GLES context is ready"
    );
    // SAFETY: `GlowRenderer::new` is unsafe because a context active on another thread
    // would be undefined behaviour. This context was created by this call on this thread,
    // is shared with nothing, and nothing else in the process makes a context current.
    unsafe { GlowRenderer::new(context) }.map_err(|error| {
        log::debug!(area = "render", ?error, "the GLES renderer could not be created");
        RenderError::Unavailable
    })
}

/// A GLES 3 context made the way Smithay makes one. It never reports a GPU reset: `glGetGraphicsResetStatus` of a
/// context made without a reset notification strategy answers "no reset" whatever happened.
fn plain_context(display: &EGLDisplay) -> Result<EGLContext, RenderError> {
    match EGLContext::new_with_config(display, gl_attributes(), requirements()) {
        Ok(context) => Ok(context),
        Err(error) => {
            // A driver without a renderable RGBA8 config may still offer a configless
            // context, which is enough here: every draw goes into a framebuffer object,
            // so no surface and no config are needed beyond colour depth on the texture.
            log::debug!(
                area = "render",
                ?error,
                "no configured GLES 3 context; trying a configless one"
            );
            EGLContext::new(display).map_err(|error| {
                log::debug!(area = "render", ?error, "no GLES 3 context");
                RenderError::Unavailable
            })
        }
    }
}

/// A GLES 3 context that loses itself on a GPU reset and says so through `glGetGraphicsResetStatus`, or why the display
/// cannot make one (no `EGL_EXT_create_context_robustness`, no RGBA8 config, or a driver without robustness refusing
/// the attribute). The caller then makes a plain context.
///
/// Smithay's `EGLContext` constructors take no robustness attributes, so the context is made here with
/// `eglCreateContext` and handed to Smithay with [`EGLContext::from_raw`], which does not destroy what it did not
/// make: the context's [`RobustContext`], kept in its user data, destroys it when the last handle to it drops,
/// after Smithay's renderer has deleted its objects on it.
pub(crate) fn robust_context(display: &EGLDisplay) -> Result<EGLContext, String> {
    if !display
        .extensions()
        .iter()
        .any(|extension| extension == "EGL_EXT_create_context_robustness")
    {
        return Err("the display has no EGL_EXT_create_context_robustness".to_owned());
    }
    let handle = display.get_display_handle();
    // Smithay's choice wants a window-capable RGBA8 config, which a surfaceless display (llvmpipe in CI) does not have;
    // every draw here goes into a framebuffer object, so any config of a GLES 3 context will do.
    let config = match display.choose_config(gl_attributes(), requirements()) {
        Ok((_, config)) => config,
        Err(error) => any_gles3_config(&handle).ok_or_else(|| format!("no GLES 3 config: {error}"))?,
    };
    let attributes = [
        ffi::egl::CONTEXT_CLIENT_VERSION as i32,
        3,
        ffi::egl::CONTEXT_OPENGL_RESET_NOTIFICATION_STRATEGY_EXT as i32,
        ffi::egl::LOSE_CONTEXT_ON_RESET_EXT as i32,
        ffi::egl::NONE as i32,
    ];
    // SAFETY: the display handle and the config come from `display`, which is initialised and outlives the call; the
    // attribute list is a NONE-terminated array that lives across it; no context is shared.
    let raw = unsafe { ffi::egl::CreateContext(**handle, config, ffi::egl::NO_CONTEXT, attributes.as_ptr()) };
    if raw.is_null() {
        // SAFETY: reading the calling thread's EGL error takes no arguments.
        let error = unsafe { ffi::egl::GetError() };
        return Err(format!(
            "eglCreateContext refused the reset strategy: EGL error {error:#x}"
        ));
    }
    let owner = RobustContext {
        display: handle.clone(),
        context: raw,
    };
    // SAFETY: Smithay loaded the system's libEGL to make `display`, and this context was made through the same
    // library; the display, the config and the context are valid for as long as the returned context lives, because
    // `owner` (moved into its user data below, or dropped here on failure) holds the display handle and destroys the
    // context only after the last handle to it is gone.
    let context = unsafe { EGLContext::from_raw(**handle, config, raw) }
        .map_err(|error| format!("Smithay refused the context: {error}"))?;
    context.user_data().insert_if_missing_threadsafe(move || owner);
    Ok(context)
}

/// The first config of `display` that makes a GLES 3 context, whatever surfaces it draws to.
fn any_gles3_config(display: &smithay::backend::egl::display::EGLDisplayHandle) -> Option<ffi::egl::types::EGLConfig> {
    let attributes = [
        ffi::egl::RENDERABLE_TYPE as i32,
        ffi::egl::OPENGL_ES3_BIT as i32,
        // A mask of no surface types matches every config: no surface is ever made on it.
        ffi::egl::SURFACE_TYPE as i32,
        0,
        ffi::egl::NONE as i32,
    ];
    let mut config: ffi::egl::types::EGLConfig = std::ptr::null();
    let mut found = 0;
    // SAFETY: the display is initialised, the attribute list is NONE-terminated, and the call writes at most one config
    // and its count into the two locals it is given.
    let chosen = unsafe { ffi::egl::ChooseConfig(**display, attributes.as_ptr(), &mut config, 1, &mut found) };
    (chosen == ffi::egl::TRUE && found > 0 && !config.is_null()).then_some(config)
}

/// Whether `context` reports a GPU reset: made by [`robust_context`].
pub(crate) fn is_robust(context: &EGLContext) -> bool {
    context.user_data().get::<RobustContext>().is_some()
}

/// The address of the GL entry point `name` (NUL-terminated), or `None` when the driver has none.
pub(crate) fn gl_entry_point(name: &std::ffi::CStr) -> Option<*const std::ffi::c_void> {
    // SAFETY: `eglGetProcAddress` reads a NUL-terminated name, which a `CStr` is, and has no other requirement.
    let address = unsafe { ffi::egl::GetProcAddress(name.as_ptr()) };
    (!address.is_null()).then_some(address.cast())
}

/// `eglGetDisplayDriverName` (`EGL_MESA_query_driver`).
type DisplayDriverName = unsafe extern "system" fn(ffi::egl::types::EGLDisplay) -> *const std::ffi::c_char;

/// The name the driver of `context`'s display gives itself (`radeonsi`, `iris`, `swrast`), or `None` when the display
/// does not offer `EGL_MESA_query_driver` or the driver answers nothing.
pub(crate) fn driver_name(context: &EGLContext) -> Option<String> {
    let display = context.display();
    if !display.extensions().iter().any(|name| name == "EGL_MESA_query_driver") {
        return None;
    }
    let address = gl_entry_point(c"eglGetDisplayDriverName")?;
    // SAFETY: the driver returned this address for `eglGetDisplayDriverName`, whose signature the extension defines as
    // `const char *(EGLDisplay)`, which `DisplayDriverName` states.
    let query = unsafe { std::mem::transmute::<*const std::ffi::c_void, DisplayDriverName>(address) };
    let handle = display.get_display_handle();
    // SAFETY: the display is initialised and alive (`handle` holds it); the call only reads it.
    let name = unsafe { query(**handle) };
    if name.is_null() {
        return None;
    }
    // SAFETY: the driver answers a NUL-terminated string it owns for the display's lifetime, copied out here.
    let name = unsafe { std::ffi::CStr::from_ptr(name) }.to_string_lossy().into_owned();
    (!name.is_empty()).then_some(name)
}

/// The owner of a context [`robust_context`] made: destroys it when Smithay's last handle to it drops.
struct RobustContext {
    display: std::sync::Arc<smithay::backend::egl::display::EGLDisplayHandle>,
    context: ffi::egl::types::EGLContext,
}

// SAFETY: the two pointers are handles EGL accepts from any thread; the context is destroyed once, by `drop`, after
// every user of it is gone (it lives in the context's own user data).
unsafe impl Send for RobustContext {}
// SAFETY: as for `Send`: nothing reads through the pointers but EGL, in `drop`.
unsafe impl Sync for RobustContext {}

impl Drop for RobustContext {
    fn drop(&mut self) {
        // SAFETY: the display is alive (`self.display` holds it) and the context was made on it and not destroyed yet.
        // A context current on this thread is released first, because EGL defers the destroy of a current context.
        unsafe {
            if ffi::egl::GetCurrentContext() == self.context {
                ffi::egl::MakeCurrent(
                    **self.display,
                    ffi::egl::NO_SURFACE,
                    ffi::egl::NO_SURFACE,
                    ffi::egl::NO_CONTEXT,
                );
            }
            ffi::egl::DestroyContext(**self.display, self.context);
        }
    }
}

/// The context attributes: GLES 3.0 and nothing else.
///
/// 3.0 is the floor and the ceiling both: the shaders are compiled as GLSL ES 3.10
/// (`naga`'s lowest output), and asking for 3.0 on a driver that offers 3.2 means nothing
/// here can silently depend on newer behaviour.
fn gl_attributes() -> GlAttributes {
    GlAttributes {
        version: (3, 0),
        profile: None,
        debug: false,
        vsync: false,
    }
}

/// The pixel format: RGBA8, because the target is an RGBA8 texture and a config without
/// alpha cannot render into one.
fn requirements() -> PixelFormatRequirements {
    PixelFormatRequirements {
        // A surfaceless context renders into the renderer's own RGB8 texture, so a config
        // without depth, stencil or multisampling is all it needs; `hardware_accelerated`
        // stays unset because llvmpipe is a perfectly good answer in CI.
        hardware_accelerated: None,
        color_bits: Some(24),
        float_color_buffer: false,
        alpha_bits: Some(8),
        depth_bits: None,
        stencil_bits: None,
        multisampling: Some(0),
    }
}
