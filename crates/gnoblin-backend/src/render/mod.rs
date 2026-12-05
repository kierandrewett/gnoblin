//! The render path of the backend: the session scene's composition into a frame, and the
//! choice of renderer that draws it.
//!
//! This is the renderer at the mechanism layer: Pixman for software, GLES and Vulkan. The parts live in their own
//! crates, so each renderer's external libraries stay out of the others:
//!
//! | Crate                      | Owns                                                                |
//! | -------------------------- | ------------------------------------------------------------------- |
//! | `gnoblin-render-frame`     | the renderer-neutral seam: `OutputFrame`, layers, overlays, `Image`, geometry, what a layer's effects mean in pixels, what a renderer draws (`Draws`), shared WGSL shaders, `RenderError`, `wl_shm` writer |
//! | `gnoblin-render-software`  | Pixman: the frame into an offscreen buffer, damage-only             |
//! | `gnoblin-render-gles`      | Smithay's GLES renderer: the same frame with effects (`gles` feature) |
//! | `gnoblin-render-vulkan`    | `ash`: the same frame on a GPU or lavapipe (`vulkan` feature)        |
//!
//! This module keeps what needs the scene and the choice of renderer:
//!
//! | Module        | Owns                                                                |
//! | ------------- | ------------------------------------------------------------------- |
//! | [`compose`]   | the session's `gnoblin_render::Scene` and the frame it produces     |
//! | [`renderer`]  | `RendererKind`, the choice, and `AnyRenderer`, the choice made      |
//!
//! # Why the frame is a value
//!
//! An `OutputFrame` (in `gnoblin-render-frame`) is the seam between the compositor and a
//! renderer, and it names no renderer API: a GLES path reads the same value a Pixman path
//! does. That is what lets every effect be written once (what it means in pixels in
//! `gnoblin_render_frame::effect`, its shader in `gnoblin_render_frame::shader`), and it is why
//! the scene-to-frame step ([`compose::Composer`]) can be unit-tested without a device.
//!
//! # Choosing a renderer
//!
//! The three renderers share the calls an offscreen output needs (`new`, `draw`, `capture`, `resize`, and the
//! client-buffer and View questions) over an `OutputFrame`, and the choice is `RendererKind`. What
//! `compositor.renderer = auto` means is stated once per backend: `RendererKind::AUTO` (software) for the headless
//! backend, `RendererKind::NESTED_AUTO` (GLES, then Vulkan, then software) for the nested one, and GLES for DRM. Each
//! backend picks its renderer in one place:
//!
//! | Backend  | Picks                                                                                                   |
//! | -------- | ------------------------------------------------------------------------------------------------------- |
//! | headless | `HeadlessConfig::renderer`, any kind, built by `AnyRenderer::new_sharing`                               |
//! | nested   | `NestedConfig::renderer`, any setting, built by `AnyRenderer::new_sharing` and drawn offscreen          |
//! | DRM      | GLES or Vulkan, drawn into the GBM scan-out buffers by `gnoblin-backend-drm`'s `scanout` module          |
//!
//! DRM's scan-out does not go through `AnyRenderer`: it draws into a buffer the device owns, which the offscreen
//! constructor does not offer, so `scanout.rs` holds its own GLES or Vulkan renderer per output and an `AnyRenderer`
//! (Vulkan) or GLES probe that answers the client-buffer questions.
//!
//! What a renderer draws (the effect kinds, whether it draws Views on the GPU) is stated by the renderer crate itself
//! (`DRAWS` for its code, `device_draws()` for one renderer on its device), and a backend hands the host that answer with the
//! rest of the renderer's in one value, `Backend::capabilities`.
//!
//! ## Why an enum and not a trait
//!
//! `AnyRenderer` is an enum with one `match` per call, the common ones written once by a macro. A trait
//! would name the same calls, but they are all the three renderers have in common:
//! GLES alone has an EGL display and context, a scan-out buffer and a
//! draw counter; Vulkan owns its device and target; Pixman has neither. Every
//! caller that wants one of those would have to downcast out of a `Box<dyn ...>`, or the
//! trait would grow methods two of the three implement as no-ops. The set is closed and
//! chosen at build time, so an enum costs nothing a trait buys: adding a renderer is a
//! compile error at every `match` instead of a silent default.
//!
//! # Contract with the backend
//!
//! `Backend::render` asks the `Host` to fill a frame for one output and hands it to that
//! output's `Target`. The host takes the scene's damage once per iteration
//! (`Host::begin_frame`) and a target that has nothing to draw draws nothing, which is
//! what makes an idle iteration free.
//!
//! # Colour
//!
//! Every colour crosses this boundary in one form: `gnoblin_types::Color`, linear
//! components from 0 to 1 where the stored values are display sRGB. A renderer clamps at
//! draw time, so an overshooting animation cannot produce an invalid colour, and nothing
//! here applies a transfer function: colour management is Gnoblin's own pipeline, which
//! is left for later.

/// The scene and the drawing of one output's frame from it. See [`compose::Composer`].
pub mod compose;
/// What an output does after its renderer's GPU device is lost. See [`recovery::Recovery`].
pub mod recovery;
/// Which renderer draws an output, and the one type that holds it.
pub mod renderer;
