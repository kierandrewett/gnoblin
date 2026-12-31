//! What one output draws this frame, described without naming a renderer.
//!
//! A [`OutputFrame`] is the whole contract between the compositor and a renderer: the
//! colour behind everything, the layers in paint order, the cursor, and the
//! region that changed. It carries numbers, colours and client buffers only, so
//! the Pixman path of this slice and the GLES path of a later one read the same
//! description and cannot disagree about what a frame is.
//!
//! Coordinates are the ones every other crate states geometry in: output-local
//! logical pixels, origin at the output's top-left corner, y downwards. A layer's
//! `dst` places its content; the renderer multiplies by the output scale when it
//! needs physical pixels, so a description does not have to know which output it
//! is drawn on.
//!
//! Paint order is the order of [`OutputFrame::layers`], bottom first. The last layer is
//! on top, and the cursor is above all of them because a pointer a window could
//! cover would be unusable.
//!
//! # Failure modes
//!
//! 1. **A frame is drawn although nothing changed.** [`OutputFrame::is_empty`] answers
//!    whether there is damage, and a backend that respects it draws nothing for an
//!    idle iteration: `gnoblin_render_software::tests::an_empty_frame_draws_nothing` and
//!    the loop's `frame::tests::an_idle_iteration_draws_no_frame`.
//! 2. **A layer is drawn outside the damage.** Every layer is clipped to the
//!    frame's damage, so a rectangle that did not change is never repainted:
//!    `gnoblin_render_software::tests::damage_limits_what_is_repainted`.
//! 3. **An empty or inverted rectangle reaches the renderer.** A zero-width layer,
//!    a zero-area damage rectangle and a non-finite opacity are dropped by
//!    [`OutputFrame::push_layer`] and [`OutputFrame::push_damage`] instead of dividing by zero
//!    inside pixman: `gnoblin_render_software::tests::a_degenerate_layer_draws_nothing`.
//! 4. **A corner radius a shader cannot use reaches it.** A radius that is negative or
//!    not finite is dropped with the layer, the same way a non-finite opacity is, so a
//!    signed distance field never sees one: `tests::an_unusable_corner_radius_is_dropped`.
//! 5. **A shader reads a secure window.** A shader pass that samples the backdrop never samples the frame being drawn,
//!    which shows secure layers: it samples [`OutputFrame::backdrop_input`], the layers below it with every secure layer
//!    drawn black: `backdrop_tests::a_shaders_backdrop_has_the_layers_below_it_and_a_secure_one_is_black`.
//!
//! # What a layer carries besides its pixels
//!
//! A layer names the visual properties the scene's [`VisualTransform`] and effect chain
//! hold: opacity, tint, corner radius and the passes of [`Effects`]. A renderer that
//! cannot draw a pass ignores it (the software path does: see
//! `gnoblin-render-software`), and the GPU path draws it. Keeping
//! them in one description is what lets the two paths be compared pixel for pixel on
//! the properties they both implement.
//!
//! [`VisualTransform`]: gnoblin_animation::VisualTransform

use std::sync::Arc;

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::utils::Transform;
use smithay::wayland::dmabuf::get_dmabuf;

use gnoblin_render::{Effects, Mat4, Pass, PassInput, ShaderKey};
use gnoblin_types::{Color, Rect, RectF};

use super::colour::{HdrLevels, ImageDescription};
use super::image::Image;
use super::shader::ShaderTimings;
use super::view_scene::{SharedScene, ViewTexture};
use super::yuv::YuvEncoding;

/// How far past a program's `pad`, in logical pixels, a change still reaches its glass: a pass drawn at `1 / n` of full
/// resolution reads a block of `n` pixels as one, so the program's coarsest pass sets the margin.
fn program_block_margin(program: &gnoblin_render::Program) -> i32 {
    program
        .passes()
        .iter()
        .map(|pass| i32::try_from(pass.downscale()).unwrap_or(i32::MAX))
        .max()
        .unwrap_or(1)
}

/// One thing a frame paints.
#[derive(Clone, Debug)]
pub enum Layer {
    /// A client's buffer, cropped and placed.
    Surface(Surface),
    /// A rectangle of one colour, for the desktop background, an overlay flash or
    /// the built-in pointer.
    Solid(Solid),
    /// The screen overlay, above the layers before it and below the cursor. It is one
    /// entry in the list, so paint order is a single sequence. The caller pushes at most
    /// one, last, so it stays on top.
    Overlay(Overlay),
}

/// What a capture draws in place of a secure layer.
///
/// It changes only the pixels a capture reads. The display still shows the layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SecureTreatment {
    /// A neutral rectangle over the layer's place, so a viewer can see that something is hidden.
    #[default]
    Mask,
    /// Nothing for the layer, so the capture shows whatever lies beneath it.
    Omit,
}

impl Layer {
    /// Whether the layer is secure, so a capture replaces it.
    fn is_secure(&self) -> bool {
        match self {
            Self::Surface(surface) => surface.secure,
            Self::Solid(solid) => solid.secure,
            Self::Overlay(overlay) => overlay.secure,
        }
    }

    /// The neutral rectangle a capture draws in place of this secure layer.
    ///
    /// It keeps the layer's place, corners and perspective, so a masked window takes the shape
    /// the display showed. It drops the effects, which act on the content the mask hides.
    fn mask(&self) -> Solid {
        self.mask_with(Color::new(0.5, 0.5, 0.5, 1.0))
    }

    /// A rectangle of `grey` in the layer's place, corners and perspective: the mask of a capture, or the black of a backdrop.
    fn mask_with(&self, grey: Color) -> Solid {
        match self {
            Self::Surface(surface) => Solid {
                corner_radius: surface.corner_radius,
                silhouette: surface.silhouette,
                model: surface.model,
                ..Solid::new(surface.dst, grey)
            },
            Self::Solid(solid) => Solid {
                corner_radius: solid.corner_radius,
                silhouette: solid.silhouette,
                model: solid.model,
                ..Solid::new(solid.dst, grey)
            },
            Self::Overlay(overlay) => Solid::new(overlay.dst(), grey),
        }
    }

    /// The destination rectangle of the layer, in the output's logical space.
    fn dst(&self) -> Rect {
        match self {
            Self::Surface(surface) => surface.dst,
            Self::Solid(solid) => solid.dst,
            Self::Overlay(overlay) => overlay.dst(),
        }
    }

    /// The effect chain the layer carries, if it can carry one.
    fn effects(&self) -> Option<&Effects> {
        match self {
            Self::Surface(surface) => Some(&surface.effects),
            Self::Solid(solid) => Some(&solid.effects),
            Self::Overlay(_) => None,
        }
    }
}

/// What a shader pass that samples the backdrop reads: see [`OutputFrame::backdrop_input`].
#[derive(Clone, Debug)]
pub struct BackdropInput {
    /// The layers below the shader's layer, secure ones drawn black, damaged over [`Self::region`].
    pub frame: OutputFrame,
    /// The rectangle of the output the shader's layer covers, in the output's logical space. The backdrop texture is this
    /// rectangle: `backdrop(uv)` at `(0, 0)` is its top-left pixel and at `(1, 1)` its bottom-right.
    pub region: Rect,
}

/// What a [`Surface`] draws its pixels from.
#[derive(Clone, Debug)]
pub enum SurfaceSource {
    /// The client's buffer, held by a handle so a client that destroys it mid-frame keeps
    /// the object alive until the frame is done. The renderer reads it through Smithay,
    /// which is the only safe way to touch memory the client can also write.
    Buffer(ClientBuffer),
    /// A copy of a buffer's pixels taken earlier, while the client still had it.
    ///
    /// A window that is closing outlives its buffer: the client may destroy the `wl_buffer`
    /// at once, but the fade needs the last picture the window showed. The copy is the
    /// buffer's raw pixels, full size and in the buffer's own orientation, so the
    /// layer's `src` and `transform` apply to it exactly as they did to the buffer. Its
    /// alpha is premultiplied, the way the renderer samples a buffer, so the bytes can
    /// be drawn again without a conversion. This is the same convention the overlay
    /// bitmap uses, and it is why the copy is not straight-alpha like a readback.
    Snapshot(Arc<Image>),
    /// The picture of a `buffer` node: pixels a plugin made, premultiplied like a [`SurfaceSource::Snapshot`], stretched
    /// over the node's rectangle.
    ///
    /// A plugin may hand a picture smaller than its node and let it be stretched: one opaque pixel for a flash that covers
    /// the output, a one-pixel-wide column for a bar. Every renderer samples it with its edge pixels repeated beyond its
    /// edges, so it covers the node's rectangle at full strength up to sharp edges, and an edge pixel that is
    /// transparent stays transparent. The GPU renderers sample every texture that way; the software renderer, whose
    /// Pixman draw reads transparent beyond a texture's edge, imports a picture with a one-pixel border repeating its
    /// edge. A client's buffer and a snapshot keep the sampling they had.
    Picture(Arc<Image>),
    /// A GPU buffer a client shared through `zwp_linux_dmabuf_v1`.
    ///
    /// The handle owns the plane file descriptors, so the picture outlives the client's
    /// `wl_buffer` the way a [`SurfaceSource::Snapshot`] outlives it, and the GLES renderer keys
    /// its imported texture on the handle's identity, so a buffer that is drawn again is not
    /// imported again. Only a renderer that can import a dmabuf draws it: the software renderer
    /// skips the layer with a log line, and it is never offered one in a session that serves the
    /// protocol, because the compositor advertises `zwp_linux_dmabuf_v1` only when its backend
    /// reports a renderer that can import (see `Capabilities::dmabuf`). A two-plane YUV buffer
    /// (NV12, P010) is converted to RGBA on the GPU once per commit ([`crate::yuv`]).
    Dmabuf(ClientDmabuf),
    /// The picture of a View, drawn by the renderer itself from the [`ViewScene`] the frame carries: a texture on the
    /// GPU, never copied to the CPU for the frame that shows it.
    ///
    /// `src` of the layer is in the picture's own pixels, top-left first. The GLES renderer draws one, and so does the
    /// Vulkan renderer on a device with a depth-stencil format. The others do not, and the composer never offers one to
    /// them, because it asks the backend whether its renderer draws a View's subtree before it emits anything of the
    /// kind (`Capabilities::draws`, the renderer's [`crate::capabilities::Draws::views`]).
    View(ViewTexture),
}

impl SurfaceSource {
    /// The source of a client's committed buffer: its dmabuf when it is one, read as `encoding` says when it is YUV,
    /// the `wl_buffer` otherwise (shared memory or a single colour); either meaning `colour` (`None` for sRGB).
    #[must_use]
    pub fn of_buffer(buffer: WlBuffer, encoding: YuvEncoding, colour: Option<ImageDescription>) -> Self {
        match get_dmabuf(&buffer) {
            Ok(dmabuf) => Self::Dmabuf(ClientDmabuf::new(dmabuf.clone(), encoding).with_colour(colour)),
            Err(_) => Self::Buffer(ClientBuffer::new(buffer).with_colour(colour)),
        }
    }

    /// What the pixels mean: a client buffer's description, `None` (sRGB) for everything else. A renderer converts a
    /// layer whose pixels mean something other than its output's working space ([`OutputFrame::working_space`]) once
    /// per commit ([`crate::colour::ColourTransform`]). The composer converts the snapshot of a closing window's
    /// described buffer to sRGB when it takes it, and a View is drawn in its output's working space.
    #[must_use]
    pub fn colour(&self) -> Option<&ImageDescription> {
        match self {
            Self::Buffer(buffer) => buffer.colour.as_deref(),
            Self::Dmabuf(dmabuf) => dmabuf.colour.as_deref(),
            Self::Snapshot(_) | Self::Picture(_) | Self::View(_) => None,
        }
    }
}

/// A client's `wl_buffer` and what its pixels mean.
///
/// The description is the surface's `wp_color_management_surface_v1` state at the commit that attached the buffer,
/// `None` when it set none (sRGB), so a change of it is a change of the pixels. It derefs to the [`WlBuffer`].
#[derive(Clone, Debug, PartialEq)]
pub struct ClientBuffer {
    /// The buffer.
    pub buffer: WlBuffer,
    /// What its pixels mean, `None` for sRGB. Shared, so a layer stays small and a frame's copies of it are cheap.
    pub colour: Option<std::sync::Arc<ImageDescription>>,
}

impl ClientBuffer {
    /// `buffer`, its pixels sRGB.
    #[must_use]
    pub fn new(buffer: WlBuffer) -> Self {
        Self { buffer, colour: None }
    }

    /// The same buffer, its pixels meaning `colour`.
    #[must_use]
    pub fn with_colour(self, colour: Option<ImageDescription>) -> Self {
        Self {
            colour: colour.map(std::sync::Arc::new),
            ..self
        }
    }
}

impl From<WlBuffer> for ClientBuffer {
    fn from(buffer: WlBuffer) -> Self {
        Self::new(buffer)
    }
}

impl std::ops::Deref for ClientBuffer {
    type Target = WlBuffer;

    fn deref(&self) -> &WlBuffer {
        &self.buffer
    }
}

/// A client's dmabuf, how its samples are to be read when it is a YUV buffer, and what they mean.
///
/// The encoding is the surface's `wp_color_representation_surface_v1` state at the commit that attached the buffer
/// ([`YuvEncoding::default`], BT.601 narrow range, when it set none), so a change of it is a change of the pixels. A
/// packed RGB buffer ignores it. The description is as [`ClientBuffer`]'s. It derefs to the [`Dmabuf`], which is what
/// most readers need.
#[derive(Clone, Debug, PartialEq)]
pub struct ClientDmabuf {
    /// The buffer.
    pub dmabuf: Dmabuf,
    /// How its YUV samples become RGB.
    pub encoding: YuvEncoding,
    /// What its pixels mean, `None` for sRGB, shared as [`ClientBuffer`]'s is.
    pub colour: Option<std::sync::Arc<ImageDescription>>,
}

impl ClientDmabuf {
    /// `dmabuf`, read with `encoding`, its pixels sRGB.
    #[must_use]
    pub fn new(dmabuf: Dmabuf, encoding: YuvEncoding) -> Self {
        Self {
            dmabuf,
            encoding,
            colour: None,
        }
    }

    /// The same buffer, its pixels meaning `colour`.
    #[must_use]
    pub fn with_colour(self, colour: Option<ImageDescription>) -> Self {
        Self {
            colour: colour.map(std::sync::Arc::new),
            ..self
        }
    }
}

impl std::ops::Deref for ClientDmabuf {
    type Target = Dmabuf;

    fn deref(&self) -> &Dmabuf {
        &self.dmabuf
    }
}

/// Names a surface's current pixels so a renderer can keep a texture of them across frames.
///
/// A frame carries no history, so without a key a renderer uploads every client buffer whole, every frame it is drawn.
/// The composer sets one on each layer whose pixels it tracks (a client's buffer, a snapshot of a closing window, a
/// buffer node's picture), and a renderer that caches textures keys the cache by [`ContentKey::surface`]:
///
/// - the same `commit` as the texture holds: nothing to upload;
/// - the commit after it, at the same size, with `damage` listed: upload those rectangles only;
/// - any other commit, a new size, or `damage` of `None`: upload the whole buffer.
///
/// The key is of the surface and not of its buffer, because damage is relative to the surface's previous content. A client
/// that swaps between two buffers damages only what changed, so the texture keeps what the damage did not touch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentKey {
    /// Identifies the surface for as long as it lives. Unique among the surfaces of the process, so a surface that is
    /// destroyed never shares a key with a later one.
    pub surface: u64,
    /// Increases by one each time the surface's pixels change: a commit that attaches or damages, a closing window's
    /// snapshot (which never changes again), a buffer node given a new picture. A renderer that sees a jump of more than one did not
    /// draw the commits between, and uploads the whole buffer.
    pub commit: u64,
    /// What this commit changed, in the buffer's own pixels, since the previous commit. `None` when that is not known:
    /// the surface's first commit, a change of buffer with no damage recorded, or damage older than the client tracks.
    /// An empty list is a commit that changed no pixels.
    pub damage: Option<Arc<[Rect]>>,
}

/// A client buffer on the output.
#[derive(Clone, Debug)]
pub struct Surface {
    /// The pixels to draw: a live client buffer or a snapshot of one.
    pub source: SurfaceSource,
    /// The crop to draw, in the buffer's own pixels.
    ///
    /// It is fractional because a viewported surface's source rectangle is stated
    /// in buffer coordinates divided by the buffer scale, which is not necessarily
    /// a whole pixel.
    pub src: RectF,
    /// Where the crop lands, in the output's logical space.
    pub dst: Rect,
    /// The buffer's `wl_surface.set_buffer_transform` orientation.
    pub transform: Transform,
    /// Group opacity, 0 to 1.
    pub opacity: f32,
    /// Multiplicative colour, white for none.
    pub tint: Color,
    /// Corner radius in logical pixels, 0 for square corners.
    ///
    /// It comes from the node's [`VisualTransform`](gnoblin_animation::VisualTransform) and
    /// is a *clip*: the renderer draws the corner as background, the same way a rounded
    /// window reveals what is behind it.
    pub corner_radius: f32,
    /// The rounded rectangle the corner radius rounds, the shadow follows when it asks for
    /// the frame, and the content is clipped to, in the output's logical space. `None` is
    /// the layer's own `dst`.
    ///
    /// A decorated window is several layers (its content, its titlebar) that must look like
    /// one rounded shape. Each carries the same silhouette, the union of the lot, so the
    /// corner is cut from the frame's corner and not from each layer's own.
    pub silhouette: Option<Rect>,
    /// The effect chain drawn with the layer, in application order.
    ///
    /// The passes are the scene's own [`Effects`], so the values a shader reads here are
    /// the values the script that set them was checked against.
    pub effects: Effects,
    /// How the layer sits in three dimensions, `None` when it is drawn flat.
    pub model: Option<Model>,
    /// Whether a capture replaces this layer; the display still shows it.
    pub secure: bool,
    /// Names the pixels of `source` so a renderer can keep its texture between frames; see [`ContentKey`]. `None` for a
    /// source nobody tracks (a View's capture mask, a layer a test builds), which a renderer uploads whole when it draws.
    /// The key is shared, so a layer clones a pointer and the composer makes a key when the pixels change.
    pub content: Option<Arc<ContentKey>>,
}

/// A solid rectangle on the output.
///
/// It is not `Copy` because it can carry an effect chain, which owns its passes.
#[derive(Clone, Debug)]
pub struct Solid {
    /// Where it lands, in the output's logical space.
    pub dst: Rect,
    /// Its colour, alpha included.
    pub colour: Color,
    /// Multiplicative colour, white for none.
    ///
    /// A solid carries a tint for the same reason a surface does: a script that dims a
    /// window dims whatever the window is made of, and the frame description should not
    /// have two rules for one property.
    pub tint: Color,
    /// Corner radius in logical pixels, 0 for square corners.
    pub corner_radius: f32,
    /// The rounded rectangle the corner radius rounds, as on [`Surface::silhouette`]. `None`
    /// is `dst`.
    pub silhouette: Option<Rect>,
    /// The effect chain drawn with the rectangle, in application order.
    pub effects: Effects,
    /// How the rectangle sits in three dimensions, `None` when it is drawn flat.
    pub model: Option<Model>,
    /// Whether a capture replaces this layer; the display still shows it.
    pub secure: bool,
}

impl Solid {
    /// A rectangle of one colour with square corners and no effects.
    ///
    /// This is the shape the desktop background, an overlay flash and the built-in
    /// pointer have, and the one every caller means unless it says otherwise.
    #[must_use]
    pub fn new(dst: Rect, colour: Color) -> Self {
        Self {
            dst,
            colour,
            tint: Color::WHITE,
            corner_radius: 0.0,
            silhouette: None,
            effects: Effects::new(),
            model: None,
            secure: false,
        }
    }
}

/// How a layer sits in three dimensions.
///
/// A layer carries one when its node is tilted, moved in depth or drawn under a perspective
/// camera. The GLES renderer then draws the layer's plane through `matrix`, depth-tested
/// against the rest of the frame. A layer without one is drawn flat, in paint order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Model {
    /// Maps the layer's own plane, whose origin is its top-left corner and whose size is
    /// its `dst`, to the output's logical space before the perspective divide.
    pub matrix: Mat4,
    /// Whether the layer covers its plane with opaque pixels. An opaque layer is drawn
    /// front to back and writes depth; a transparent one is blended back to front after
    /// the opaque layers and does not write depth.
    pub opaque: bool,
}

/// A compositor-drawn image on top of every layer: the portal dialog.
///
/// Unlike a [`Surface`] it has no client buffer, so it is not tied to a
/// `wl_buffer` and survives the client that asked for it. The pixels are
/// premultiplied at construction, because both renderers blend premultiplied
/// colour and a straight-alpha edge would brighten. It is drawn above every
/// layer and below the cursor. A capture leaves it in unless the overlay is secure;
/// then the capture replaces it with the frame's [`SecureTreatment`].
#[derive(Clone, Debug)]
pub struct Overlay {
    /// Where the image lands, in the output's logical space.
    dst: Rect,
    /// The premultiplied RGBA8 pixels, rows packed.
    image: Arc<Image>,
    /// Whether a capture replaces the overlay; the display still shows it.
    secure: bool,
}

impl Overlay {
    /// An overlay of `image`, drawn at `dst`.
    ///
    /// Returns [`None`] when `dst` is empty. The image's own size is the source
    /// rectangle, so a `dst` of another size scales it.
    #[must_use]
    pub fn new(dst: Rect, image: &Image) -> Option<Self> {
        if dst.is_empty() {
            return None;
        }
        let size = image.size();
        let width = size.width as usize;
        let height = size.height as usize;
        let packed = width.checked_mul(4)?;
        let mut data = Vec::with_capacity(packed.checked_mul(height)?);
        for row in image.data().chunks(image.stride()).take(height) {
            for pixel in row.get(..packed)?.as_chunks::<4>().0 {
                let alpha = u32::from(pixel[3]);
                let premultiply =
                    |channel: u8| u8::try_from((u32::from(channel) * alpha + 127) / 255).unwrap_or(u8::MAX);
                data.extend_from_slice(&[
                    premultiply(pixel[0]),
                    premultiply(pixel[1]),
                    premultiply(pixel[2]),
                    pixel[3],
                ]);
            }
        }
        let image = Image::new(size, packed, data)?;
        Some(Self {
            dst,
            image: Arc::new(image),
            secure: false,
        })
    }

    /// An overlay of `image`, whose pixels are premultiplied already, drawn at `dst`.
    ///
    /// A client's cursor surface is premultiplied, as every Wayland buffer is, and its picture is made once per commit
    /// and drawn every frame, so it is shared rather than copied. Returns [`None`] when `dst` is empty or the rows of
    /// `image` are not packed.
    #[must_use]
    pub fn premultiplied(dst: Rect, image: Arc<Image>) -> Option<Self> {
        let packed = (image.size().width as usize).checked_mul(4)?;
        if dst.is_empty() || image.stride() != packed {
            return None;
        }
        Some(Self {
            dst,
            image,
            secure: false,
        })
    }

    /// Where the image lands, in the output's logical space.
    #[must_use]
    pub fn dst(&self) -> Rect {
        self.dst
    }

    /// The premultiplied pixels.
    #[must_use]
    pub fn image(&self) -> &Image {
        &self.image
    }

    /// Marks the overlay secure, so a capture replaces it with the frame's secure treatment.
    #[must_use]
    pub fn with_secure(mut self, secure: bool) -> Self {
        self.secure = secure;
        self
    }

    /// Whether a capture replaces this overlay.
    #[must_use]
    pub fn is_secure(&self) -> bool {
        self.secure
    }
}

/// The smallest magnification a [`View`] may ask for: no magnification at all.
pub const MIN_ZOOM: f32 = 1.0;

/// The largest magnification a [`View`] may ask for.
///
/// Past this a source rectangle is a few pixels across and the picture is only blocks.
pub const MAX_ZOOM: f32 = 16.0;

/// A magnified view of the output, drawn in place of the whole frame.
///
/// The renderer shows the source rectangle of size `output / zoom` centred on
/// (`centre_x`, `centre_y`) in the output's logical space, clamped so it never leaves
/// the output. The view samples only the frame of its own output, so it can never show
/// another output, or a lock screen drawn on one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// The magnification, between [`MIN_ZOOM`] and [`MAX_ZOOM`].
    pub zoom: f32,
    /// The point of the output that stays at the middle of the view, x.
    pub centre_x: f32,
    /// The point of the output that stays at the middle of the view, y.
    pub centre_y: f32,
}

impl View {
    /// A view, or [`None`] when the zoom is outside the allowed range or a value is not finite.
    ///
    /// The range test is written so that `NaN` fails it.
    #[must_use]
    pub fn new(zoom: f32, centre_x: f32, centre_y: f32) -> Option<Self> {
        let valid = (MIN_ZOOM..=MAX_ZOOM).contains(&zoom) && centre_x.is_finite() && centre_y.is_finite();
        valid.then_some(Self {
            zoom,
            centre_x,
            centre_y,
        })
    }
}

/// A colour matrix applied to every pixel of the frame.
///
/// Row `i` gives output channel `i` (red, green, blue, alpha) as the sum of the four
/// input channels times `rows[i][0..4]`, plus the offset `rows[i][4]`. The matrix acts on
/// straight (unpremultiplied) colour, so a renderer that stores premultiplied pixels must
/// divide by alpha first. The presets (invert, greyscale, colour-blindness simulation)
/// are built from this type.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColourMatrix {
    /// The four rows, one per output channel, each with four weights and an offset.
    pub rows: [[f32; 5]; 4],
}

impl ColourMatrix {
    /// The matrix that leaves every colour unchanged.
    pub const IDENTITY: Self = Self {
        rows: [
            [1.0, 0.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 1.0, 0.0],
        ],
    };

    /// A matrix from its rows, or [`None`] when any entry is not finite.
    #[must_use]
    pub fn new(rows: [[f32; 5]; 4]) -> Option<Self> {
        rows.iter()
            .flatten()
            .all(|value| value.is_finite())
            .then_some(Self { rows })
    }
}

/// The frame an output draws.
///
/// A frame is reused across iterations: [`OutputFrame::clear`] drops the layers but
/// keeps their allocation, so a steady session renders a frame without allocating.
#[derive(Clone, Debug, Default)]
pub struct OutputFrame {
    background: Color,
    damage: Vec<Rect>,
    layers: Vec<Layer>,
    cursor: Option<Overlay>,
    /// The magnified view, `None` for the whole frame at its own scale.
    view: Option<View>,
    /// The colour matrix applied to the whole frame, `None` for the colours as drawn.
    colour_matrix: Option<ColourMatrix>,
    /// The View scenes a layer of the frame samples.
    view_scenes: Vec<SharedScene>,
    /// Every View alive on the GPU path.
    live_views: Vec<u64>,
    /// Where a renderer records what each user shader pass cost this draw. It is not part of the description: `clear` keeps
    /// it, a clone shares it, and whoever drew the frame takes the report.
    shader_timings: ShaderTimings,
    /// How the output is driven in HDR10, `None` for SDR. It is the output's, not the frame's: `clear` keeps it.
    hdr: Option<HdrLevels>,
}

impl OutputFrame {
    /// An empty frame with an opaque black background.
    ///
    /// Black rather than transparent because a frame with no layers must still
    /// leave defined pixels: a screenshot of an empty session is the background,
    /// not whatever the target held before.
    #[must_use]
    pub fn new() -> Self {
        Self {
            background: Color::BLACK,
            damage: Vec::new(),
            layers: Vec::new(),
            cursor: None,
            view: None,
            colour_matrix: None,
            view_scenes: Vec::new(),
            live_views: Vec::new(),
            shader_timings: ShaderTimings::default(),
            hdr: None,
        }
    }

    /// Every user shader source and program the frame draws, each once, in layer order: what the watchdog counts.
    #[must_use]
    pub fn shader_keys(&self) -> Vec<ShaderKey> {
        let mut keys = Vec::new();
        for effects in self.layers.iter().filter_map(Layer::effects) {
            for pass in effects.passes() {
                let key = match pass {
                    Pass::Shader(shader) => shader.key(),
                    Pass::Program(program) => program.key(),
                    _ => continue,
                };
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
        keys
    }

    /// Leaves out every shader pass and program whose key `dropped` accepts, so its layer is drawn without it. The watchdog's
    /// switched-off sources and programs are dropped here, before any renderer sees the frame.
    pub fn drop_shader_passes(&mut self, mut dropped: impl FnMut(ShaderKey) -> bool) {
        for layer in &mut self.layers {
            let effects = match layer {
                Layer::Surface(surface) => &mut surface.effects,
                Layer::Solid(solid) => &mut solid.effects,
                Layer::Overlay(_) => continue,
            };
            if effects.passes().iter().any(|pass| match pass {
                Pass::Shader(shader) => dropped(shader.key()),
                Pass::Program(program) => dropped(program.key()),
                _ => false,
            }) {
                *effects = effects.without_shaders(&mut dropped);
            }
        }
    }

    /// Where a renderer records what each user shader pass cost this draw (`ShaderTimings::record`), and where the host
    /// that built the frame reads it after the draw.
    #[must_use]
    pub fn shader_timings(&self) -> &ShaderTimings {
        &self.shader_timings
    }

    /// Empties the frame for the next description, keeping the allocation.
    pub fn clear(&mut self) {
        self.background = Color::BLACK;
        self.damage.clear();
        self.layers.clear();
        self.cursor = None;
        self.view = None;
        self.colour_matrix = None;
        self.view_scenes.clear();
        self.live_views.clear();
    }

    /// The colour behind every layer.
    #[must_use]
    pub fn background(&self) -> Color {
        self.background
    }

    /// Sets the colour behind every layer.
    ///
    /// A non-finite colour is ignored: a background of `NaN` would poison every
    /// pixel the output ever draws.
    pub fn set_background(&mut self, colour: Color) {
        if colour.is_finite() {
            self.background = colour;
        }
    }

    /// The rectangles to redraw, in the output's logical space.
    #[must_use]
    pub fn damage(&self) -> &[Rect] {
        &self.damage
    }

    /// Adds a rectangle to redraw, ignoring an empty one.
    ///
    /// Rectangles are not merged here: `gnoblin_render` already merges the scene's
    /// damage under its own budget, and a second merge would only hide which
    /// rectangle came from where.
    pub fn push_damage(&mut self, rect: Rect) {
        if !rect.is_empty() {
            self.damage.push(rect);
        }
    }

    /// Replaces the damage with its bounding rectangle when it holds more than `limit` rectangles, for a caller that
    /// carries the damage of several frames into one and must not let the list grow without end. Damage may be
    /// larger than what changed and never smaller, so the bound is safe.
    pub fn bound_damage(&mut self, limit: usize) {
        if self.damage.len() <= limit {
            return;
        }
        if let Some(bounds) = self.damage.iter().copied().reduce(Rect::union) {
            self.damage.clear();
            self.damage.push(bounds);
        }
    }

    /// Grows the damage so that a layer with a program is redrawn whole whenever anything near it is.
    ///
    /// A program that reads the backdrop (a blur) reads the pixels behind its layer, and a renderer redraws only the damage, so
    /// the pixels it reads outside the damage are the ones the last frame left there: the layer's own output, not the backdrop.
    /// Blurring those again seams the picture along the damage's edge. Such a layer is therefore damaged in full when the damage
    /// reaches the layer or the margin it reads around it, and since that can bring another such layer into reach, it repeats
    /// until none is left. The damage may be larger than what changed and never smaller.
    ///
    /// A program reads as far as its `pad` says, and a pass drawn at `1 / n` of full resolution a block of `n` pixels more:
    /// everything its glass shows depends on that margin, so a change there redraws the layer.
    pub fn expand_damage_for_blur(&mut self) {
        let blurred: Vec<(Rect, i32)> = self
            .layers
            .iter()
            .filter_map(|layer| {
                let (dst, effects) = match layer {
                    Layer::Surface(surface) => (surface.dst, &surface.effects),
                    Layer::Solid(solid) => (solid.dst, &solid.effects),
                    Layer::Overlay(_) => return None,
                };
                let reach = effects
                    .passes()
                    .iter()
                    .filter_map(|pass| match pass {
                        Pass::Program(program) => Some(program.pad().ceil() as i32 + program_block_margin(program)),
                        _ => None,
                    })
                    .max()?;
                Some((dst, reach))
            })
            .collect();
        if blurred.is_empty() {
            return;
        }
        loop {
            let mut grew = false;
            for (rect, reach) in &blurred {
                if self.damage.iter().any(|damaged| rect.is_inside(*damaged)) {
                    continue;
                }
                let reads = Rect::new(
                    rect.x.saturating_sub(*reach),
                    rect.y.saturating_sub(*reach),
                    rect.width.saturating_add(2 * *reach as u32),
                    rect.height.saturating_add(2 * *reach as u32),
                );
                if self.damage.iter().any(|damaged| damaged.intersects(reads)) {
                    self.damage.push(*rect);
                    grew = true;
                }
            }
            if !grew {
                return;
            }
        }
    }

    /// Whether nothing has to be drawn.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.damage.is_empty()
    }

    /// The layers, bottom first.
    #[must_use]
    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }

    /// The View scenes this frame shows, drawn into their textures before any layer is.
    #[must_use]
    pub fn view_scenes(&self) -> &[SharedScene] {
        &self.view_scenes
    }

    /// Adds the scene of a View a layer of this frame samples ([`SurfaceSource::View`]). The scene is shared, so a
    /// frame per output holds a pointer.
    pub fn push_view_scene(&mut self, scene: SharedScene) {
        self.view_scenes.push(scene);
    }

    /// Every View the scene holds on the GPU path, whether this frame shows it or not: the renderer keeps the
    /// texture of each of these and drops the textures of the Views that are not in the list, so a View that is
    /// destroyed gives its texture back on the next frame drawn.
    #[must_use]
    pub fn live_views(&self) -> &[u64] {
        &self.live_views
    }

    /// States the Views that are alive on the GPU path, replacing the list.
    pub fn set_live_views(&mut self, views: Vec<u64>) {
        self.live_views = views;
    }

    /// Adds a layer on top of the ones already described.
    ///
    /// A degenerate layer is dropped rather than drawn: a zero extent has nothing
    /// to show, a non-finite opacity would reach the blend as a division by zero, and a
    /// corner radius of `NaN` would reach a signed distance field as one. The effect
    /// chain itself needs no re-check here: [`Effects`] validates a pass as it is
    /// pushed, so an invalid pass cannot be inside a layer.
    pub fn push_layer(&mut self, layer: Layer) {
        match &layer {
            Layer::Surface(surface) => {
                if surface.dst.is_empty() || surface.src.width <= 0.0 || surface.src.height <= 0.0 {
                    return;
                }
                if !surface.opacity.is_finite() {
                    return;
                }
                if !(0.0..=1.0).contains(&surface.opacity) || !surface.tint.is_finite() {
                    return;
                }
                if !surface.corner_radius.is_finite()
                    || surface.corner_radius < 0.0
                    || surface.silhouette.is_some_and(|shape| shape.is_empty())
                {
                    return;
                }
            }
            Layer::Overlay(overlay) => {
                if overlay.dst().is_empty() {
                    return;
                }
            }
            Layer::Solid(solid) => {
                if solid.dst.is_empty() || !solid.colour.is_finite() || !solid.tint.is_finite() {
                    return;
                }
                // A transparent rectangle is nothing to draw — unless it carries effects,
                // which is how a layer that only *blurs what is behind it* is stated.
                if solid.colour.a <= 0.0 && solid.effects.is_empty() {
                    return;
                }
                if !solid.corner_radius.is_finite()
                    || solid.corner_radius < 0.0
                    || solid.silhouette.is_some_and(|shape| shape.is_empty())
                {
                    return;
                }
            }
        }
        self.layers.push(layer);
    }

    /// The cursor image, drawn above every layer and above any overlay.
    ///
    /// The image's destination already accounts for the hotspot, so the caller places
    /// the rectangle at the pointer minus the hotspot. Unlike the overlay, a capture
    /// does not leave the cursor out.
    #[must_use]
    pub fn cursor(&self) -> Option<&Overlay> {
        self.cursor.as_ref()
    }

    /// Sets the cursor image, or clears it with [`None`].
    pub fn set_cursor_image(&mut self, cursor: Option<Overlay>) {
        self.cursor = cursor;
    }

    /// The magnified view, if one is set.
    #[must_use]
    pub fn view(&self) -> Option<View> {
        self.view
    }

    /// Sets the magnified view, or removes it with [`None`].
    ///
    /// A view whose zoom is out of range, or whose centre is not finite, is dropped, so
    /// the frame is drawn unmagnified rather than with a value a renderer cannot use.
    pub fn set_view(&mut self, view: Option<View>) {
        self.view = view.filter(|view| View::new(view.zoom, view.centre_x, view.centre_y).is_some());
    }

    /// The colour matrix applied to the whole frame, if one is set.
    #[must_use]
    pub fn colour_matrix(&self) -> Option<ColourMatrix> {
        self.colour_matrix
    }

    /// Sets the colour matrix applied to the whole frame, or removes it with [`None`].
    ///
    /// A matrix with a non-finite entry is dropped, for the same reason as a view.
    pub fn set_colour_matrix(&mut self, matrix: Option<ColourMatrix>) {
        self.colour_matrix = matrix.filter(|matrix| ColourMatrix::new(matrix.rows).is_some());
    }

    /// How the output is driven in HDR10, `None` for SDR: an HDR output composes in
    /// [`HdrLevels::working`] in a half-float target and its scan-out encodes [`HdrLevels::signal`].
    #[must_use]
    pub fn hdr(&self) -> Option<HdrLevels> {
        self.hdr
    }

    /// Sets how the output is driven in HDR10, or SDR with [`None`].
    pub fn set_hdr(&mut self, hdr: Option<HdrLevels>) {
        self.hdr = hdr;
    }

    /// The space the output composes in: [`HdrLevels::working`] for an HDR output, [`ImageDescription::SRGB`]
    /// otherwise.
    #[must_use]
    pub fn working_space(&self) -> ImageDescription {
        self.hdr.map_or(ImageDescription::SRGB, |levels| levels.working())
    }

    /// Whether any layer is secure, so a capture has to replace something.
    #[must_use]
    pub fn has_secure(&self) -> bool {
        self.layers.iter().any(Layer::is_secure)
    }

    /// The same frame with all of `bounds` damaged, so a draw repaints the whole output.
    #[must_use]
    pub fn fully_damaged(&self, bounds: Rect) -> Self {
        let mut frame = self.clone();
        frame.damage.clear();
        frame.damage.push(bounds);
        // A redraw for a capture is not the frame's draw: what it costs is not the frame's report.
        frame.shader_timings = ShaderTimings::default();
        frame
    }

    /// The same frame with every secure layer replaced by `treatment`, damaging all of `bounds`.
    ///
    /// A capture draws this in place of the frame, then reads the target back. Full damage is
    /// what makes the replacement cover the whole output, not only the part that changed.
    #[must_use]
    pub fn redacted(&self, treatment: SecureTreatment, bounds: Rect) -> Self {
        let mut frame = self.fully_damaged(bounds);
        frame.layers.clear();
        for layer in &self.layers {
            match (layer.is_secure(), treatment) {
                (false, _) => frame.layers.push(layer.clone()),
                (true, SecureTreatment::Mask) => frame.layers.push(Layer::Solid(layer.mask())),
                (true, SecureTreatment::Omit) => {}
            }
        }
        frame
    }

    /// The picture a shader pass that samples the backdrop reads for the layer at `index`, or [`None`] when the layer has
    /// no such pass.
    ///
    /// It is the layers below `index`, as a frame, damaged over the layer's own rectangle: what is already in the target
    /// when the layer is drawn, with one difference that is the point of the function. A secure layer below (a window the
    /// plugin marked, a lock surface, a secret prompt, the lock card) is drawn as an opaque black rectangle in its own place
    /// and shape, whatever `capture.secure-treatment` says, so a shader sees what a screen capture would show and has no
    /// way to read a secure window's pixels. A renderer draws this frame into a scratch target of `region` and binds that
    /// as the shader's backdrop; it never samples the target of the frame it is drawing, which still shows the secure
    /// layers. The cursor, the view and the colour matrix are whole-output passes drawn above the layers, so they are not
    /// in it. A layer below that samples a backdrop itself is described as it is, and the renderer builds its backdrop in
    /// turn.
    #[must_use]
    pub fn backdrop_input(&self, index: usize) -> Option<BackdropInput> {
        let layer = self.layers.get(index)?;
        let reads_backdrop = layer.effects().is_some_and(|effects| {
            effects
                .passes()
                .iter()
                .any(|pass| matches!(pass, Pass::Shader(shader) if shader.backdrop()))
        });
        if !reads_backdrop {
            return None;
        }
        self.below(index, layer.dst())
    }

    /// The picture a program's passes read as their `backdrop` input for the layer at `index`, or [`None`] when the layer has
    /// no program that reads it.
    ///
    /// It is [`Self::backdrop_input`] over the program's area: the layer's rectangle grown by the program's `pad`, so a blur
    /// reads the pixels around the layer it spreads in. Secure layers below are black in it, as they are in a shader's.
    #[must_use]
    pub fn program_input(&self, index: usize) -> Option<BackdropInput> {
        let layer = self.layers.get(index)?;
        let program = layer
            .effects()
            .and_then(Effects::program)
            .filter(|program| program.reads(PassInput::Backdrop))?;
        let dst = layer.dst();
        let pad = program.pad().ceil() as i32;
        let region = Rect::new(
            dst.x.saturating_sub(pad),
            dst.y.saturating_sub(pad),
            dst.width.saturating_add(2 * pad.unsigned_abs()),
            dst.height.saturating_add(2 * pad.unsigned_abs()),
        );
        self.below(index, region)
    }

    /// The layers below `index` with every secure one black, as a frame damaged over `region`.
    fn below(&self, index: usize, region: Rect) -> Option<BackdropInput> {
        if region.is_empty() {
            return None;
        }
        let layers = self.layers[..index]
            .iter()
            .map(|below| {
                if below.is_secure() {
                    Layer::Solid(below.mask_with(Color::BLACK))
                } else {
                    below.clone()
                }
            })
            .collect();
        Some(BackdropInput {
            frame: Self {
                background: self.background,
                damage: vec![region],
                layers,
                cursor: None,
                view: None,
                colour_matrix: None,
                view_scenes: self.view_scenes.clone(),
                live_views: self.live_views.clone(),
                shader_timings: self.shader_timings.clone(),
                hdr: self.hdr,
            },
            region,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_degenerate_layer_draws_nothing() {
        let mut frame = OutputFrame::new();
        frame.push_layer(Layer::Solid(Solid::new(Rect::new(0, 0, 0, 10), Color::WHITE)));
        frame.push_layer(Layer::Solid(Solid::new(Rect::new(0, 0, 0, 10), Color::TRANSPARENT)));
        frame.push_layer(Layer::Solid(Solid::new(
            Rect::new(0, 0, 10, 10),
            Color::new(0.0, 0.0, 0.0, f32::NAN),
        )));
        assert!(frame.layers().is_empty(), "nothing to draw, nothing described");
    }

    #[test]
    fn a_premultiplied_overlay_keeps_its_pixels_and_refuses_padded_rows() {
        let half_red = [128, 0, 0, 128];
        let image = Arc::new(Image::new(gnoblin_types::Size::new(1, 1), 4, half_red.to_vec()).expect("an image"));
        let overlay = Overlay::premultiplied(Rect::new(0, 0, 1, 1), Arc::clone(&image)).expect("an overlay");
        assert_eq!(
            overlay.image().data(),
            half_red,
            "premultiplied pixels are not premultiplied again"
        );
        assert!(
            Overlay::premultiplied(Rect::new(0, 0, 0, 1), image).is_none(),
            "an empty place"
        );
        let padded = Arc::new(Image::new(gnoblin_types::Size::new(1, 1), 8, vec![0; 8]).expect("a padded image"));
        assert!(
            Overlay::premultiplied(Rect::new(0, 0, 1, 1), padded).is_none(),
            "padded rows"
        );
    }

    /// A layer whose program blurs what is behind it, reading 32 logical pixels around it.
    fn glass(rect: Rect) -> Layer {
        use gnoblin_render::{PassInput, Program, ProgramPass};
        let mut solid = Solid::new(rect, Color::TRANSPARENT);
        let pass = ProgramPass::new("fn draw() {}", PassInput::Backdrop, None, 2, &[]);
        solid
            .effects
            .push(Pass::Program(Program::new(vec![pass], 32.0)))
            .expect("a program");
        Layer::Solid(solid)
    }

    #[test]
    fn damage_that_touches_a_blurred_layer_grows_to_the_whole_layer() {
        let glass_rect = Rect::new(100, 100, 200, 120);
        let mut frame = OutputFrame::new();
        frame.push_layer(glass(glass_rect));
        frame.push_damage(Rect::new(150, 150, 4, 4));
        frame.expand_damage_for_blur();
        assert!(
            frame.damage().iter().any(|damaged| glass_rect.is_inside(*damaged)),
            "damage inside the layer becomes the layer: {:?}",
            frame.damage()
        );
        // Damage outside the layer but inside what its blur reads is just as stale.
        let mut near = OutputFrame::new();
        near.push_layer(glass(glass_rect));
        near.push_damage(Rect::new(90, 150, 4, 4));
        near.expand_damage_for_blur();
        assert!(near.damage().iter().any(|damaged| glass_rect.is_inside(*damaged)));
    }

    #[test]
    fn damage_out_of_reach_of_a_blurred_layer_is_left_alone() {
        let mut frame = OutputFrame::new();
        frame.push_layer(glass(Rect::new(100, 100, 200, 120)));
        frame.push_damage(Rect::new(600, 500, 4, 4));
        frame.expand_damage_for_blur();
        assert_eq!(frame.damage(), &[Rect::new(600, 500, 4, 4)]);
        let mut none = OutputFrame::new();
        none.push_layer(glass(Rect::new(100, 100, 200, 120)));
        none.expand_damage_for_blur();
        assert!(none.damage().is_empty(), "no damage stays none");
    }

    #[test]
    fn a_layer_the_growth_brings_into_reach_of_another_grows_too() {
        let (first, second) = (Rect::new(100, 100, 100, 100), Rect::new(230, 100, 100, 100));
        let mut frame = OutputFrame::new();
        frame.push_layer(glass(first));
        frame.push_layer(glass(second));
        frame.push_damage(Rect::new(110, 110, 2, 2));
        frame.expand_damage_for_blur();
        assert!(
            frame.damage().iter().any(|damaged| second.is_inside(*damaged)),
            "the second layer is within reach of the first: {:?}",
            frame.damage()
        );
    }

    #[test]
    fn a_layer_without_a_blur_does_not_grow_the_damage() {
        let mut frame = OutputFrame::new();
        frame.push_layer(Layer::Solid(Solid::new(Rect::new(0, 0, 100, 100), Color::WHITE)));
        frame.push_damage(Rect::new(10, 10, 4, 4));
        frame.expand_damage_for_blur();
        assert_eq!(frame.damage(), &[Rect::new(10, 10, 4, 4)]);
    }

    #[test]
    fn an_empty_rectangle_is_not_damage() {
        let mut frame = OutputFrame::new();
        frame.push_damage(Rect::new(0, 0, 0, 4));
        assert!(frame.is_empty(), "a rectangle with no pixels changed nothing");
        frame.push_damage(Rect::new(4, 4, 2, 2));
        assert!(!frame.is_empty());
        assert_eq!(frame.damage(), &[Rect::new(4, 4, 2, 2)]);
    }

    #[test]
    fn clearing_a_frame_keeps_its_allocation_and_drops_the_description() {
        let mut frame = OutputFrame::new();
        frame.set_background(Color::from_rgba8(1, 2, 3, 255));
        frame.push_layer(Layer::Solid(Solid::new(Rect::new(0, 0, 4, 4), Color::WHITE)));
        frame.push_damage(Rect::new(0, 0, 4, 4));
        let capacity = frame.layers.capacity();
        frame.clear();
        assert!(frame.layers().is_empty() && frame.damage().is_empty());
        assert!(frame.cursor().is_none());
        assert_eq!(frame.background(), Color::BLACK, "the default background is back");
        assert_eq!(frame.layers.capacity(), capacity, "the allocation is reused");
    }

    #[test]
    fn an_unusable_corner_radius_is_dropped() {
        // A corner radius reaches a signed distance field, which turns a NaN into a
        // coverage of NaN and a whole layer of garbage; a negative one rounds the
        // wrong way. Both are refused with the layer.
        let mut frame = OutputFrame::new();
        let mut solid = Solid::new(Rect::new(0, 0, 8, 8), Color::WHITE);
        solid.corner_radius = f32::NAN;
        frame.push_layer(Layer::Solid(solid));
        let mut solid = Solid::new(Rect::new(0, 0, 8, 8), Color::WHITE);
        solid.corner_radius = -2.0;
        frame.push_layer(Layer::Solid(solid));
        assert!(frame.layers().is_empty(), "neither radius is drawable");

        let mut solid = Solid::new(Rect::new(0, 0, 8, 8), Color::WHITE);
        solid.corner_radius = 3.0;
        frame.push_layer(Layer::Solid(solid));
        assert_eq!(frame.layers().len(), 1, "a radius a corner can hold is drawn");
    }

    #[test]
    fn an_empty_silhouette_is_dropped_with_the_layer() {
        let mut frame = OutputFrame::new();
        let mut solid = Solid::new(Rect::new(0, 0, 8, 8), Color::WHITE);
        solid.silhouette = Some(Rect::new(0, 0, 0, 8));
        frame.push_layer(Layer::Solid(solid));
        assert!(frame.layers().is_empty(), "a shape with no area rounds nothing");
        let mut solid = Solid::new(Rect::new(0, 0, 8, 8), Color::WHITE);
        solid.silhouette = Some(Rect::new(0, -4, 8, 12));
        frame.push_layer(Layer::Solid(solid));
        assert_eq!(frame.layers().len(), 1);
    }

    #[test]
    fn a_mask_keeps_the_silhouette_the_secure_layer_was_rounded_to() {
        let bounds = Rect::new(0, 0, 64, 64);
        let mut frame = OutputFrame::new();
        let mut secret = Solid::new(Rect::new(8, 16, 16, 16), Color::BLACK);
        secret.secure = true;
        secret.corner_radius = 4.0;
        secret.silhouette = Some(Rect::new(8, 8, 16, 24));
        frame.push_layer(Layer::Solid(secret));
        let masked = frame.redacted(SecureTreatment::Mask, bounds);
        match &masked.layers()[0] {
            Layer::Solid(mask) => {
                assert_eq!(mask.corner_radius, 4.0);
                assert_eq!(mask.silhouette, Some(Rect::new(8, 8, 16, 24)));
            }
            other => panic!("expected a solid mask, got {other:?}"),
        }
    }

    #[test]
    fn a_non_finite_background_is_ignored() {
        let mut frame = OutputFrame::new();
        frame.set_background(Color::new(f32::INFINITY, 0.0, 0.0, 1.0));
        assert_eq!(frame.background(), Color::BLACK);
    }

    #[test]
    fn a_secure_layer_is_masked_in_a_capture_and_the_frame_keeps_it() {
        let bounds = Rect::new(0, 0, 64, 64);
        let mut frame = OutputFrame::new();
        frame.push_layer(Layer::Solid(Solid::new(Rect::new(0, 0, 64, 64), Color::WHITE)));
        let mut secret = Solid::new(Rect::new(8, 8, 16, 16), Color::BLACK);
        secret.secure = true;
        frame.push_layer(Layer::Solid(secret));
        assert!(frame.has_secure());
        let masked = frame.redacted(SecureTreatment::Mask, bounds);
        assert_eq!(
            masked.layers().len(),
            2,
            "the mask keeps the layer's place in the stack"
        );
        match &masked.layers()[1] {
            Layer::Solid(mask) => assert_eq!(mask.dst, Rect::new(8, 8, 16, 16)),
            other => panic!("expected a solid mask, got {other:?}"),
        }
        assert_eq!(frame.layers().len(), 2, "the display's frame is not touched");
        assert!(matches!(&frame.layers()[1], Layer::Solid(solid) if solid.secure));
    }

    #[test]
    fn an_omitted_secure_layer_leaves_the_layers_beneath_it_visible() {
        let mut frame = OutputFrame::new();
        frame.push_layer(Layer::Solid(Solid::new(Rect::new(0, 0, 64, 64), Color::WHITE)));
        let mut secret = Solid::new(Rect::new(0, 0, 64, 64), Color::BLACK);
        secret.secure = true;
        frame.push_layer(Layer::Solid(secret));
        let omitted = frame.redacted(SecureTreatment::Omit, Rect::new(0, 0, 64, 64));
        assert_eq!(
            omitted.layers().len(),
            1,
            "the secure layer is gone, the one beneath stays"
        );
        assert!(matches!(&omitted.layers()[0], Layer::Solid(solid) if !solid.secure));
    }

    #[test]
    fn a_redacted_frame_repaints_the_whole_output() {
        let bounds = Rect::new(0, 0, 64, 64);
        let mut frame = OutputFrame::new();
        frame.push_damage(Rect::new(4, 4, 2, 2));
        let mut secret = Solid::new(Rect::new(0, 0, 8, 8), Color::BLACK);
        secret.secure = true;
        frame.push_layer(Layer::Solid(secret));
        assert_eq!(frame.redacted(SecureTreatment::Mask, bounds).damage(), &[bounds]);
    }

    #[test]
    fn a_secure_overlay_is_masked_and_a_plain_one_is_not() {
        let mut frame = OutputFrame::new();
        frame.push_layer(Layer::Overlay(overlay_at(0).with_secure(true)));
        assert!(frame.has_secure());
        frame.clear();
        frame.push_layer(Layer::Overlay(overlay_at(0)));
        assert!(!frame.has_secure(), "an overlay is captured unless it says otherwise");
    }

    #[test]
    fn a_view_is_limited_to_the_zoom_range_and_finite_centres() {
        assert!(View::new(MIN_ZOOM, 0.0, 0.0).is_some(), "no magnification is allowed");
        assert!(View::new(MAX_ZOOM, 10.0, 10.0).is_some(), "the largest zoom is allowed");
        assert!(View::new(0.99, 0.0, 0.0).is_none(), "below one is not a magnification");
        assert!(View::new(16.01, 0.0, 0.0).is_none(), "above sixteen is not allowed");
        assert!(View::new(f32::NAN, 0.0, 0.0).is_none(), "NaN zoom fails the range test");
        assert!(
            View::new(2.0, f32::INFINITY, 0.0).is_none(),
            "an infinite centre is refused"
        );
    }

    #[test]
    fn a_view_is_set_and_cleared_with_the_frame() {
        let mut frame = OutputFrame::new();
        let view = View::new(2.0, 100.0, 50.0);
        frame.set_view(view);
        assert_eq!(frame.view(), view);
        frame.clear();
        assert_eq!(frame.view(), None, "clearing a frame drops its view");
    }

    #[test]
    fn an_invalid_view_is_dropped_and_the_frame_is_not_magnified() {
        let mut frame = OutputFrame::new();
        frame.set_view(Some(View {
            zoom: 40.0,
            centre_x: 0.0,
            centre_y: 0.0,
        }));
        assert_eq!(frame.view(), None, "an out-of-range zoom is never stored");
    }

    #[test]
    fn a_colour_matrix_is_stored_only_when_every_entry_is_finite() {
        let mut frame = OutputFrame::new();
        frame.set_colour_matrix(ColourMatrix::new(ColourMatrix::IDENTITY.rows));
        assert_eq!(frame.colour_matrix(), Some(ColourMatrix::IDENTITY));
        let mut bad = ColourMatrix::IDENTITY;
        bad.rows[2][4] = f32::NAN;
        frame.set_colour_matrix(Some(bad));
        assert_eq!(frame.colour_matrix(), None, "a NaN offset drops the matrix");
    }

    /// A one-pixel overlay, enough to occupy an entry in the list.
    fn overlay_at(x: i32) -> Overlay {
        let image = Image::new(gnoblin_types::Size { width: 1, height: 1 }, 4, vec![0, 0, 0, 255])
            .expect("a one-pixel image is valid");
        Overlay::new(Rect::new(x, 0, 1, 1), &image).expect("a non-empty overlay is valid")
    }

    /// The left edge of every solid layer, bottom first, so the test reads paint order.
    fn solid_order(frame: &OutputFrame) -> Vec<i32> {
        frame
            .layers()
            .iter()
            .filter_map(|layer| match layer {
                Layer::Solid(solid) => Some(solid.dst.x),
                Layer::Surface(_) | Layer::Overlay(_) => None,
            })
            .collect()
    }

    #[test]
    fn layers_are_painted_in_the_order_they_are_pushed() {
        let mut frame = OutputFrame::new();
        for x in [3, 1, 2] {
            frame.push_layer(Layer::Solid(Solid::new(Rect::new(x, 0, 1, 1), Color::WHITE)));
        }
        assert_eq!(
            solid_order(&frame),
            vec![3, 1, 2],
            "the list is bottom first, never sorted"
        );
    }

    #[test]
    fn an_overlay_pushed_last_is_the_top_entry_of_the_list() {
        let mut frame = OutputFrame::new();
        frame.push_layer(Layer::Solid(Solid::new(Rect::new(0, 0, 1, 1), Color::WHITE)));
        frame.push_layer(Layer::Solid(Solid::new(Rect::new(1, 0, 1, 1), Color::WHITE)));
        frame.push_layer(Layer::Overlay(overlay_at(5)));
        assert!(
            matches!(frame.layers().last(), Some(Layer::Overlay(overlay)) if overlay.dst() == Rect::new(5, 0, 1, 1)),
            "the overlay is the top entry of the one list"
        );
        assert_eq!(solid_order(&frame), vec![0, 1]);
    }
}

#[cfg(test)]
mod backdrop_tests {
    use super::*;
    use gnoblin_render::{Pass, ShaderPass};

    fn shader_layer(backdrop: bool) -> Layer {
        let mut solid = Solid::new(Rect::new(10, 10, 20, 20), Color::new(0.0, 0.0, 1.0, 1.0));
        solid
            .effects
            .push(Pass::Shader(ShaderPass::new("fn effect() {}", &[], backdrop)))
            .expect("a shader pass");
        Layer::Solid(solid)
    }

    fn plain(dst: Rect, colour: Color, secure: bool) -> Layer {
        let mut solid = Solid::new(dst, colour);
        solid.secure = secure;
        Layer::Solid(solid)
    }

    #[test]
    fn a_shaders_backdrop_has_the_layers_below_it_and_a_secure_one_is_black() {
        let mut frame = OutputFrame::new();
        frame.push_layer(plain(Rect::new(0, 0, 64, 64), Color::WHITE, false));
        frame.push_layer(plain(Rect::new(8, 8, 16, 16), Color::new(1.0, 0.0, 0.0, 1.0), true));
        frame.push_layer(shader_layer(true));
        frame.push_layer(plain(Rect::new(0, 0, 8, 8), Color::new(0.0, 1.0, 0.0, 1.0), true));
        frame.push_damage(Rect::new(0, 0, 64, 64));

        let input = frame.backdrop_input(2).expect("the layer samples the backdrop");
        assert_eq!(input.region, Rect::new(10, 10, 20, 20));
        assert_eq!(
            input.frame.damage(),
            &[Rect::new(10, 10, 20, 20)],
            "only the layer's own rectangle is drawn"
        );
        let layers = input.frame.layers();
        assert_eq!(
            layers.len(),
            2,
            "the shader's layer and the ones above it are not behind it"
        );
        assert!(matches!(&layers[0], Layer::Solid(solid) if solid.colour == Color::WHITE && !solid.secure));
        match &layers[1] {
            Layer::Solid(solid) => {
                assert_eq!(
                    solid.colour,
                    Color::BLACK,
                    "a secure layer reads as black, whatever the capture setting"
                );
                assert_eq!(solid.dst, Rect::new(8, 8, 16, 16), "in its own place");
                assert!(!solid.secure, "the mask is a plain rectangle");
            }
            other => panic!("expected a black rectangle, got {other:?}"),
        }
        assert!(frame.has_secure(), "the frame itself still shows the secure layers");
    }

    #[test]
    fn a_secure_overlay_reads_as_black_too() {
        let image = Image::new(gnoblin_types::Size { width: 1, height: 1 }, 4, vec![255; 4])
            .expect("a one-pixel image is valid");
        let card = Overlay::new(Rect::new(0, 0, 4, 4), &image)
            .expect("a non-empty overlay is valid")
            .with_secure(true);
        let mut frame = OutputFrame::new();
        frame.push_layer(Layer::Overlay(card));
        frame.push_layer(shader_layer(true));
        let input = frame.backdrop_input(1).expect("the layer samples the backdrop");
        assert!(matches!(&input.frame.layers()[0], Layer::Solid(solid) if solid.colour == Color::BLACK));
    }

    fn program_layer(dst: Rect, pad: f32, first: PassInput) -> Layer {
        use gnoblin_render::{Program, ProgramPass};
        let mut solid = Solid::new(dst, Color::TRANSPARENT);
        let pass = ProgramPass::new("fn draw() {}", first, None, 2, &[]);
        solid
            .effects
            .push(Pass::Program(Program::new(vec![pass], pad)))
            .expect("a program");
        Layer::Solid(solid)
    }

    #[test]
    fn a_programs_backdrop_covers_its_pad_and_a_secure_layer_below_is_black() {
        let mut frame = OutputFrame::new();
        frame.push_layer(plain(Rect::new(0, 0, 64, 64), Color::WHITE, false));
        frame.push_layer(plain(Rect::new(8, 8, 16, 16), Color::new(1.0, 0.0, 0.0, 1.0), true));
        frame.push_layer(program_layer(Rect::new(20, 20, 10, 10), 6.5, PassInput::Backdrop));
        let input = frame.program_input(2).expect("the program reads the backdrop");
        assert_eq!(
            input.region,
            Rect::new(13, 13, 24, 24),
            "the layer grown by the pad, rounded up"
        );
        assert_eq!(input.frame.layers().len(), 2);
        assert!(
            matches!(&input.frame.layers()[1], Layer::Solid(solid) if solid.colour == Color::BLACK && !solid.secure)
        );
        assert!(
            frame.backdrop_input(2).is_none(),
            "a program's backdrop is not a shader's: the layer has no shader"
        );
    }

    #[test]
    fn a_program_that_reads_only_its_content_has_no_backdrop() {
        let mut frame = OutputFrame::new();
        frame.push_layer(plain(Rect::new(0, 0, 64, 64), Color::WHITE, false));
        frame.push_layer(program_layer(Rect::new(20, 20, 10, 10), 6.0, PassInput::Content));
        assert!(frame.program_input(1).is_none());
    }

    #[test]
    fn damage_within_a_programs_pad_redraws_the_whole_layer_and_damage_past_it_does_not() {
        let layer = Rect::new(100, 100, 50, 50);
        let mut near = OutputFrame::new();
        near.push_layer(program_layer(layer, 20.0, PassInput::Backdrop));
        // 20 of pad and 2 of block margin (the pass is drawn at a half): 21 pixels from the layer's edge is within reach.
        near.push_damage(Rect::new(150 + 21, 120, 4, 4));
        near.expand_damage_for_blur();
        assert!(near.damage().contains(&layer), "{:?}", near.damage());
        let mut far = OutputFrame::new();
        far.push_layer(program_layer(layer, 20.0, PassInput::Backdrop));
        far.push_damage(Rect::new(150 + 23, 120, 4, 4));
        far.expand_damage_for_blur();
        assert!(!far.damage().contains(&layer), "{:?}", far.damage());
    }

    #[test]
    fn a_switched_off_program_is_dropped_from_the_frame_and_its_key_is_counted() {
        let mut frame = OutputFrame::new();
        frame.push_layer(program_layer(Rect::new(0, 0, 10, 10), 0.0, PassInput::Backdrop));
        let keys = frame.shader_keys();
        assert_eq!(
            keys.len(),
            1,
            "the program is one key, its passes are not counted apart"
        );
        frame.drop_shader_passes(|key| key == keys[0]);
        assert!(frame.shader_keys().is_empty());
        assert!(matches!(&frame.layers()[0], Layer::Solid(solid) if solid.effects.is_empty()));
    }

    #[test]
    fn a_layer_that_does_not_sample_the_backdrop_has_no_backdrop_input() {
        let mut frame = OutputFrame::new();
        frame.push_layer(plain(Rect::new(0, 0, 64, 64), Color::WHITE, false));
        frame.push_layer(shader_layer(false));
        frame.push_layer(plain(Rect::new(0, 0, 8, 8), Color::WHITE, false));
        assert!(frame.backdrop_input(1).is_none(), "the shader does not read it");
        assert!(frame.backdrop_input(2).is_none(), "the layer has no shader");
        assert!(frame.backdrop_input(9).is_none(), "there is no such layer");
    }

    #[test]
    fn a_frame_names_its_shader_sources_once_and_drops_the_ones_it_is_told_to() {
        let mut frame = OutputFrame::new();
        frame.push_layer(shader_layer(false));
        frame.push_layer(plain(Rect::new(0, 0, 8, 8), Color::WHITE, false));
        let mut other = Solid::new(Rect::new(0, 0, 4, 4), Color::WHITE);
        let slow = ShaderPass::new("fn effect() { /* slow */ }", &[], false);
        let slow_key = slow.key();
        other.effects.push(Pass::Shader(slow)).expect("a shader pass");
        other
            .effects
            .push(Pass::Shader(ShaderPass::new("fn effect() {}", &[], false)))
            .expect("a shader pass");
        frame.push_layer(Layer::Solid(other));
        let shared = ShaderKey::of("fn effect() {}");
        assert_eq!(
            frame.shader_keys(),
            [shared, slow_key],
            "the source two layers share is named once"
        );

        frame.drop_shader_passes(|key| key == slow_key);
        assert_eq!(frame.shader_keys(), [shared]);
        let counts: Vec<usize> = frame
            .layers()
            .iter()
            .filter_map(Layer::effects)
            .map(Effects::len)
            .collect();
        assert_eq!(counts, [1, 0, 1], "only the dropped pass left its layer");
    }

    #[test]
    fn a_capture_redraw_does_not_report_to_the_frames_timings_and_a_backdrop_does() {
        let mut frame = OutputFrame::new();
        frame.push_layer(plain(Rect::new(0, 0, 64, 64), Color::WHITE, false));
        frame.push_layer(shader_layer(true));
        let key = ShaderKey::of("fn effect() {}");
        frame
            .backdrop_input(1)
            .expect("the layer samples the backdrop")
            .frame
            .shader_timings()
            .record(key, std::time::Duration::from_millis(7));
        frame
            .redacted(SecureTreatment::Mask, Rect::new(0, 0, 64, 64))
            .shader_timings()
            .record(key, std::time::Duration::from_millis(900));
        let report = frame.shader_timings().take();
        assert_eq!(report.costs.len(), 1, "{report:?}");
        assert_eq!(report.costs[0].elapsed, std::time::Duration::from_millis(7));
    }
}
