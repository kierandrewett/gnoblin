//! The renderer-neutral frame: the description of one output's frame that every renderer
//! draws, the one rounding rule they convert logical rectangles with, the shader sources
//! they share, the renderer error type, the readback image, and the writer that copies a
//! readback into a client's `wl_shm` buffer.
//!
//! This crate is the seam of the render path: a renderer depends on this
//! crate and on nothing else in the render path, so a GLES, Vulkan or Pixman renderer is
//! one crate that reads the same value. It names no GPU API. The modules are:
//!
//! | Module       | Owns                                                                   |
//! | ------------ | ---------------------------------------------------------------------- |
//! | [`frame`]    | what an output draws, in numbers and client buffers, no renderer        |
//! | [`geometry`] | the one rule that turns a logical rectangle into pixels                 |
//! | [`effect`]   | what a layer's effects mean in pixels: grade, shadow and border quads, blur reach |
//! | [`capabilities`] | what a renderer draws, as the renderer states it: its effect kinds and whether it draws Views |
//! | [`shader`]   | the WGSL passes and the uniform block: written once, no GPU API         |
//! | [`view_scene`] | a View's source subtree, for a renderer that draws it into a texture    |
//! | [`image`]    | the RGBA8 readback a screenshot, capture and the pixel probes use       |
//! | [`dmabuf`]   | whether each plane of a client's dmabuf is a dma-buf the renderer may map |
//! | [`yuv`]      | how a two-plane YUV buffer's samples become RGB in the renderers' conversion passes |
//! | [`error`]    | [`error::RenderError`], the small `Copy` reason a renderer could not draw |
//! | [`shm`]      | the one writer of a client's `wl_shm` pool                              |
//! | [`footprint`] | the bytes a renderer holds for one output, by what holds them          |
//!
//! Items are named through their module (`gnoblin_render_frame::frame::OutputFrame`): the
//! crate re-exports nothing, so every caller states where a type lives.
//!
//! # Where this crate has to use unsafe
//!
//! The workspace forbids `unsafe`, and this crate opts out with the table `Cargo.toml`
//! declares. The only `unsafe` is in [`shm`], which maps a client's pool to copy pixels
//! into it; that module opens with `#[allow(unsafe_code)]` and a `SAFETY:` comment per
//! block. Nothing else in the crate contains `unsafe`.

/// What a renderer draws, as the renderer states it.
pub mod capabilities;
/// What a surface's colours mean and how they become an output's: transfer functions, primaries, HDR.
pub mod colour;
/// The kernel's answer on a client's dmabuf planes, asked before a renderer maps one.
pub mod dmabuf;
/// What a layer's effects mean in physical pixels, read by every renderer.
pub mod effect;
/// Why a renderer could not draw.
pub mod error;
/// The bytes a renderer holds for one output, by what holds them.
pub mod footprint;
/// The description of one output's frame that a renderer draws.
pub mod frame;
/// The one rule every renderer converts logical rectangles to pixels with.
pub mod geometry;
/// The golden scenes both GPU renderers draw and are compared with.
#[cfg(feature = "test-support")]
pub mod golden;
/// The colour grade and the grain, on the CPU, twins of the shaders'.
pub mod grade;
/// What draws an output, as its driver names it.
pub mod identity;
/// A frame's pixels, copied out of a renderer.
pub mod image;
/// The cells a quad of a bent layer is drawn as.
pub mod mesh;
/// A renderer's request for another frame, for work that finishes after `draw` returned.
pub mod redraw;
/// How far the GPU has got through what a renderer submitted, read before a client's buffer is released.
pub mod retire;
/// The renderer-neutral half of the shader pipeline.
pub mod shader;
/// Writes rendered pixels into a client's `wl_shm` buffer.
pub mod shm;
/// A real client's `wl_shm` buffers in process, for the renderers' tests.
#[cfg(feature = "test-support")]
pub mod shm_client;
/// A View's source subtree, described for a renderer that draws it on the GPU.
pub mod view_scene;
/// How a two-plane YUV buffer's samples become RGB.
pub mod yuv;
