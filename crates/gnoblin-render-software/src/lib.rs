//! The software renderer: Smithay's Pixman renderer drawing into an offscreen
//! buffer.
//!
//! Gnoblin renders on GLES, with Pixman for software rendering, and this crate is the Pixman
//! half: it needs no GPU, no EGL and no session, so it runs in CI and it is what the
//! integration tests read pixels from. The GLES and Vulkan
//! renderers draw the same [`OutputFrame`] without changing it.
//!
//! # Why Pixman and not our own rasteriser
//!
//! Client pixels live in shared memory the client can write at any time, and
//! reading it safely means going through Smithay, which is where the protocol's
//! mapping rules and the `SIGPIPE` guard for a shrunk pool live. [`PixmanRenderer`]
//! is Smithay's answer for exactly that: `import_shm_buffer` takes a `wl_buffer`
//! and gives a texture, `render_texture_from_to` blends it with the alpha the
//! compositor asked for, and `copy_framebuffer` reads the result back. This module
//! therefore only decides *what* is drawn where, which is the compositor's job.
//!
//! # What the 2D subset draws
//!
//! - **Placement** is a translation, and a scale when the destination is bigger or
//!   smaller than the crop: a [`OutputFrame`] gives a rectangle and this renderer fits
//!   the source into it. Rotation is refused before a layer is described, because
//!   pixman's destination transform would rotate the whole target. Pixman's bilinear filter reads transparent beyond a
//!   texture's edge (Smithay draws with `Repeat::None`), so an upscaled client buffer fades at its edges. A buffer
//!   node's picture ([`SurfaceSource::Picture`]) is imported with a one-pixel border that repeats its edge pixels and
//!   drawn from inside it, so a picture stretched over its node covers it at full strength up to sharp edges.
//! - **A layer placed in depth** (a `model` matrix: a node tilted, moved in depth or drawn under a perspective camera)
//!   is drawn through its matrix, after the flat layers and with a depth test, by the GPU renderers' rules: the opaque
//!   layers nearest first, writing depth, then the transparent ones farthest first (`spatial.rs`). Its pixels are
//!   sampled with perspective, and it is cut to its rounded corners on its own plane.
//! - **Opacity** is the alpha a layer is blended with, so it is exact.
//! - **Tint** is a per-channel multiply of the layer's own colour. Pixman's mask
//!   path has no multiply operator, so a tinted layer is copied out of the client
//!   buffer, multiplied and imported back. White, the identity and the common case,
//!   costs nothing: the client's texture is drawn directly.
//! - **Damage** is the only region repainted. Every draw is clipped to the
//!   intersection of the frame's damage and the layer, so an unchanged pixel is
//!   never touched and a move cannot leave stale pixels behind.
//! - **Corner radius is drawn here**, with an anti-aliased edge: a layer is drawn square and the pixels outside its
//!   curve are put back as they were, weighted by the shader's own coverage (`raster::fade`). A layer that is one part of
//!   a larger frame (a window's content under its titlebar) rounds to the frame's rectangle, its `silhouette`, and not
//!   to its own.
//! - **Shadows (outer and inset), borders, a background and a filter's blur are computed on the CPU** (`layers.rs`,
//!   `raster.rs`, `blur.rs`). Pixman has no soft mask and no blur, so the pixels a layer's effects change are read back,
//!   computed in memory with the arithmetic of the GLES shaders and written over the damaged pixels. A shadow falls off
//!   by the shader's smoothstep (an inset one by its reflection), and a border's band is anti-aliased at both its edges
//!   and at a rounded corner. A `filter` grades each piece of the layer as it is drawn (`gnoblin_render_frame::grade`,
//!   the function the GPU shaders are checked against, so the colours agree), and one that blurs draws the pieces into
//!   a transparent picture of their own, blurs that with the blur program of `gnoblin_blur`, pass for pass (`blur.rs`), grades it and
//!   composes it over the frame, as the GLES renderer does (`layers.rs`, "The filter"). The shared goldens
//!   (`tests/golden.rs`) hold all of it to the GPU pictures.
//!
//! What it does not draw, and why:
//!
//! - **A user shader.** It is WGSL, and running it needs the compiler and the GPU of the other renderers; there is no
//!   CPU WGSL interpreter. A layer with a shader is drawn without it, the node's `skipped` list says
//!   `shader: unsupported-by-renderer`, and the log says why once. An effect `program` (the `blur` plugin's) is WGSL
//!   too: the layer is drawn without it and its `skipped` list says `program: unsupported-by-renderer`.
//! - **Effects on a layer placed in depth** (a `model` matrix): its shadows, background, borders and filter. The layer
//!   is drawn through its matrix without them, and its `skipped` list names them `unsupported-effect-on-3d`.
//! - **Four different corner radii**, which the node cannot state yet.
//!
//! # Failure modes
//!
//! 1. **Idle iterations cost a full repaint.** [`Software::draw`] draws only the
//!    damage and returns at once for an empty frame: `an_empty_frame_draws_nothing`.
//! 2. **A stale rectangle survives a move.** Only damaged pixels are painted, so
//!    the old and new rectangles the scene reported are what changes:
//!    `damage_limits_what_is_repainted`.
//! 3. **A client buffer is read after the client destroyed it.** The buffer is
//!    imported per frame and an import failure skips that layer instead of ending
//!    the frame: `frame::tests::a_degenerate_layer_draws_nothing` covers the shape,
//!    and `tests/render.rs::a_client_that_destroys_its_buffer_does_not_stop_the_frame`
//!    covers the destroyed buffer.
//! 4. **A readback is upside down or the wrong colour order.** The image comes out
//!    top-left first in RGBA8: `a_drawn_rectangle_is_where_a_probe_finds_it`.
//! 5. **A resize keeps the old buffer.** [`Software::resize`] replaces the buffer
//!    and the composer asks for full damage, so the next frame repaints everything:
//!    `a_resize_replaces_the_buffer`.

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::pixman::{PixmanRenderer, PixmanTarget, PixmanTexture};
use smithay::backend::renderer::{
    Bind, Color32F, ExportMem, Frame as _, ImportMem, ImportMemWl, Offscreen, Renderer, Texture, TextureFilter,
};
use smithay::reexports::pixman::Image as PixmanImage;
use smithay::utils::{Buffer as BufferCoords, Physical, Rectangle, Size as PhysicalSize, Transform};

use gnoblin_types::{Color, Scale, Size};

use gnoblin_render_frame::capabilities::Draws;
use gnoblin_render_frame::error::RenderError;
use gnoblin_render_frame::footprint::{COLOUR_BYTES_PER_PIXEL, Footprint, image_bytes};
use gnoblin_render_frame::frame::{ColourMatrix, Layer, OutputFrame, Overlay, Surface, SurfaceSource, View};
use gnoblin_render_frame::geometry::physical_rect;
use gnoblin_render_frame::grade::{self, Grade};
use gnoblin_render_frame::identity::RendererIdentity;
use gnoblin_render_frame::image::Image;
use gnoblin_render_frame::image::READBACK_FORMAT;

mod blur;
mod colour;
mod dress;
mod layers;
mod raster;
mod spatial;
mod stereo;
mod view;
pub use dress::{Dressing, ViewLook, dress};
pub use stereo::{Frustum, StereoRig, ViewRig, eye_sizes, render_rig, render_rig_dressed};
pub use view::{ViewCamera, ViewImage, ViewProjection, eye_pixel_matrix, pick_view, pixel_size, render_view};

gnoblin_log::logger!(log = "render");

/// The colour format of the offscreen buffer.
///
/// ARGB8888 is what Pixman composites fastest and what an `wl_shm` client hands
/// over, so a client buffer needs no conversion.
const TARGET_FORMAT: Fourcc = Fourcc::Argb8888;

/// A Pixman renderer and the offscreen buffer it draws into.
pub struct Software {
    renderer: PixmanRenderer,
    /// The offscreen buffer, replaced by [`Software::resize`].
    buffer: PixmanImage<'static, 'static>,
    /// The buffer's size in physical pixels.
    physical: Size,
    /// The client textures of the frame being drawn, one entry per layer in the
    /// same order, reused across frames so a steady frame allocates nothing.
    textures: Vec<Option<PixmanTexture>>,
    /// The cursor's texture for the frame being drawn, if it has one.
    cursor: Option<PixmanTexture>,
    /// The pixels under the cursor before it was drawn: packed rows of its visible rectangle.
    cursor_under: Vec<u8>,
    /// The cursor's visible rectangle in the last frame, or `None` when it had none.
    cursor_under_rect: Option<Rectangle<i32, Physical>>,
    /// The bytes of a tinted layer, reused for the same reason.
    scratch: Vec<u8>,
    /// The layers a matrix places, in the order they are drawn, the depth of each pixel the 3D pass draws on and the
    /// pixels of the layer it draws, all reused across frames (`spatial.rs`).
    placed: Vec<spatial::Placed>,
    depth: Vec<f32>,
    texels: Vec<u8>,
    /// The frame's damage and the current layer's share of it, in physical pixels,
    /// both reused for the same reason.
    damage: Vec<Rectangle<i32, Physical>>,
    clipped: Vec<Rectangle<i32, Physical>>,
    /// The colour matrix the buffer's pixels were last filtered with, or `None` when they were not.
    filter: Option<ColourMatrix>,
    /// Whether the next frame repaints the whole buffer: the last one magnified it, or failed part way.
    repaint: bool,
    /// The described surfaces' pixels converted into sRGB, kept per commit (`colour.rs`).
    conversions: colour::Conversions,
    /// What draws, for the output's screen node.
    identity: RendererIdentity,
}

/// What the software renderer draws.
///
/// A shadow (outer and inset), a border, a background and a filter (its grade and its blur), each computed on the CPU
/// (the `layers` module): the shadows' falloff, the border's edge and the filter's blur are the shaders' own arithmetic,
/// and a filter is drawn as GLES draws it. It has no WGSL interpreter, so a node's `shader` pass and its `program` are
/// named in its `skipped` list as `shader: unsupported-by-renderer` and `program: unsupported-by-renderer`. A View is
/// drawn on the CPU: this renderer is that path's reference.
impl Software {
    /// What this renderer's code draws, on any machine: it needs no device.
    pub const DRAWS: Draws = Draws {
        effect_kinds: &["shadow", "inset-shadow", "border", "background", "filter"],
        spatial_effects: &[],
        meshes: false,
        views: false,
    };

    /// What this renderer draws: [`Self::DRAWS`], because no device narrows it.
    #[must_use]
    pub fn device_draws(&self) -> Draws {
        Self::DRAWS
    }
}

impl Software {
    /// A renderer with a buffer of `physical` pixels.
    ///
    /// # Errors
    ///
    /// [`RenderError::Degenerate`] for a size with no pixels on an axis, and
    /// [`RenderError::Unavailable`] when pixman cannot create the buffer at all.
    pub fn new(physical: Size) -> Result<Self, RenderError> {
        if physical.is_empty() {
            return Err(RenderError::Degenerate {
                width: physical.width,
                height: physical.height,
            });
        }
        let mut renderer = PixmanRenderer::new().map_err(|error| {
            log::warn!(area = "render", ?error, "the pixman renderer could not be created");
            RenderError::Unavailable
        })?;
        let buffer = create_buffer(&mut renderer, physical)?;
        Ok(Self {
            renderer,
            buffer,
            physical,
            textures: Vec::new(),
            cursor: None,
            cursor_under: Vec::new(),
            cursor_under_rect: None,
            scratch: Vec::new(),
            placed: Vec::new(),
            depth: Vec::new(),
            texels: Vec::new(),
            damage: Vec::new(),
            clipped: Vec::new(),
            filter: None,
            repaint: false,
            conversions: colour::Conversions::default(),
            identity: RendererIdentity::software(),
        })
    }

    /// What draws: Pixman on the CPU ([`RendererIdentity::software`]).
    #[must_use]
    pub fn identity(&self) -> &RendererIdentity {
        &self.identity
    }

    /// The buffer's size in physical pixels.
    #[must_use]
    pub fn size(&self) -> Size {
        self.physical
    }

    /// The bytes this renderer holds: the output buffer, the two byte vectors it reuses between frames, and the
    /// client textures of the frame last drawn.
    ///
    /// The vectors only grow (a tinted layer's bytes, the pixels under the cursor), so their capacity shows the
    /// largest layer this output ever drew. The textures are Pixman's snapshot of every layer's buffer, made on each
    /// draw and kept until the next one, so they are what a window of a huge buffer costs this renderer; they are
    /// reported as `staging`, the upload copies, at their nominal `width * height * 4`.
    #[must_use]
    pub fn footprint(&self) -> Footprint {
        let textures = self
            .textures
            .iter()
            .flatten()
            .chain(self.cursor.as_ref())
            .map(|texture| {
                image_bytes(
                    Size::new(texture.size().w as u32, texture.size().h as u32),
                    COLOUR_BYTES_PER_PIXEL,
                )
            })
            .fold(0, u64::saturating_add);
        let scratch = (self.scratch.capacity() as u64)
            .saturating_add(self.texels.capacity() as u64)
            .saturating_add((self.depth.capacity() * std::mem::size_of::<f32>()) as u64);
        Footprint {
            target: image_bytes(self.physical, COLOUR_BYTES_PER_PIXEL),
            scratch: scratch
                .saturating_add(self.cursor_under.capacity() as u64)
                .saturating_add(self.conversions.bytes()),
            staging: textures,
            // `prepare` clears and imports every layer again at the start of each draw, so neither the snapshots
            // nor the tint bytes are read between frames, and the 3D pass starts its depth and its pixels again.
            releasable: textures.saturating_add(scratch),
            ..Footprint::default()
        }
    }

    /// Gives back what holds nothing between frames: the snapshot of each layer's buffer, the cursor's snapshot and
    /// the tint bytes, and the 3D pass's depth and pixels. The next draw makes them again, which is what it does every
    /// frame.
    pub fn release_scratch(&mut self) {
        self.textures = Vec::new();
        self.cursor = None;
        self.scratch = Vec::new();
        self.depth = Vec::new();
        self.texels = Vec::new();
    }

    /// Replaces the buffer with one of the given size.
    ///
    /// A new buffer holds no pixels, so the caller must damage the whole output
    /// afterwards; the composer does that from the scene's own resize path.
    ///
    /// # Errors
    ///
    /// The same two errors as [`Software::new`]. The old buffer is kept on failure,
    /// so a failed resize does not lose the frame that is on screen.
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
        self.buffer = create_buffer(&mut self.renderer, physical)?;
        self.physical = physical;
        Ok(())
    }

    /// Draws `frame`, repainting only what it damaged.
    ///
    /// `scale` is the output's compositing scale: a frame's rectangles are logical
    /// and the buffer is physical.
    ///
    /// # Errors
    ///
    /// [`RenderError::Failed`] when pixman refuses an operation. A layer whose
    /// texture cannot be imported is not an error: a client may destroy its buffer
    /// at any time, and the rest of the frame still has to appear.
    pub fn draw(&mut self, frame: &OutputFrame, scale: Scale) -> Result<(), RenderError> {
        if frame.is_empty() {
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
                damage.push(clipped);
            }
        }
        if damage.is_empty() {
            // Everything the frame wanted to redraw is outside the output.
            self.damage = damage;
            return Ok(());
        }

        // The magnifier reads and rewrites the whole buffer, so a frame drawn with it repaints all of it, and so does the
        // first frame after it: a pixel left alone would keep the magnified picture. The colour matrix is applied pixel by
        // pixel: a damaged pixel is painted plain and filtered once, and every other pixel keeps the colour the same matrix
        // gave it before. So a frame that keeps the last frame's matrix repaints only its damage; one that turns the matrix
        // on, changes it or turns it off repaints the whole buffer.
        let view = frame.view().filter(|view| view.zoom != 1.0);
        let matrix = frame.colour_matrix().filter(|matrix| *matrix != ColourMatrix::IDENTITY);
        if self.repaint || view.is_some() || matrix != self.filter {
            damage.clear();
            damage.push(bounds);
        }
        // Until the frame is finished, the buffer holds pixels no matrix was applied to: a frame that fails part way
        // leaves the next one to repaint everything.
        self.repaint = true;

        // Textures first: importing needs the renderer mutably, and the frame
        // borrows it for the whole of the draw.
        self.prepare(frame);
        let mut clipped = std::mem::take(&mut self.clipped);
        let result = self.paint(frame, scale, &damage, &mut clipped);
        self.clipped = clipped;
        let filtered = result.and_then(|()| match (view, matrix) {
            // The magnifier and the colour matrix act on painted pixels, so they run after the layers are painted. An
            // identity view or matrix changes nothing, so it is dropped above: running it would still round-trip every
            // pixel through a straight colour and could move its values by one.
            (Some(_), _) => self.final_pass(view, matrix),
            (None, Some(matrix)) => self.filter_damage(&damage, &matrix),
            (None, None) => Ok(()),
        });
        self.damage = damage;
        filtered?;
        self.filter = matrix;
        self.repaint = view.is_some();
        Ok(())
    }

    /// Applies the colour matrix to the pixels the frame painted, `damage`, and to the same pixels of what lies under the
    /// cursor, which [`Software::capture`] puts back.
    ///
    /// Each pixel is filtered once, however many rectangles of `damage` hold it: the rectangles are split into ones
    /// that do not overlap first.
    ///
    /// # Errors
    ///
    /// [`RenderError::Failed`] when pixman cannot read or write the buffer.
    fn filter_damage(&mut self, damage: &[Rectangle<i32, Physical>], matrix: &ColourMatrix) -> Result<(), RenderError> {
        let mut parts: Vec<Rectangle<i32, Physical>> = Vec::with_capacity(damage.len());
        for (index, rect) in damage.iter().enumerate() {
            parts.extend(rect.subtract_rects(damage[..index].iter().copied()));
        }
        let Self {
            renderer,
            buffer,
            physical,
            cursor_under,
            cursor_under_rect,
            ..
        } = self;
        let output = PhysicalSize::from((physical.width as i32, physical.height as i32));
        let mut target = renderer.bind(buffer).map_err(failed)?;
        let mut canvas = layers::LayerCanvas {
            renderer,
            target: &mut target,
            output,
            damage: &parts,
            scale: Scale::IDENTITY,
        };
        for part in &parts {
            let mut patch = canvas.read(*part)?;
            tint_pixels(&mut patch.bytes, matrix);
            canvas.write(&patch, *part)?;
        }
        // What lies under the cursor was read from the frame's damage before the cursor was drawn, so its damaged
        // pixels are as plain as the buffer's were; the rest were filtered in the frame that last painted them.
        if let Some(cursor) = *cursor_under_rect {
            let width = cursor.size.w as usize * 4;
            for part in parts.iter().filter_map(|part| part.intersection(cursor)) {
                let row = part.size.w as usize * 4;
                let x = (part.loc.x - cursor.loc.x) as usize * 4;
                for line in 0..part.size.h as usize {
                    let start = ((part.loc.y - cursor.loc.y) as usize + line) * width + x;
                    if let Some(pixels) = cursor_under.get_mut(start..start + row) {
                        tint_pixels(pixels, matrix);
                    }
                }
            }
        }
        Ok(())
    }

    /// Copies what a surface layer shows, as the renderer samples it: the raw pixels of its
    /// client buffer, before the layer's tint, opacity and transform.
    ///
    /// The copy is what a closing window keeps after its client has let go of the buffer, so
    /// it is taken from the same import the draw uses. A [`SurfaceSource::Snapshot`] is
    /// already such a copy and is returned as it is.
    ///
    /// # Errors
    ///
    /// [`RenderError::Failed`] when the buffer cannot be imported or read back, for example
    /// when the client has destroyed it. The caller then has nothing to fade and removes the
    /// window at once.
    pub fn snapshot(&mut self, surface: &Surface) -> Result<Image, RenderError> {
        let buffer = match &surface.source {
            SurfaceSource::Snapshot(image) | SurfaceSource::Picture(image) => return Ok(image.as_ref().clone()),
            // A single-pixel buffer is its colour, read without a pool.
            SurfaceSource::Buffer(buffer) if gnoblin_render_frame::shm::single_pixel(buffer).is_some() => {
                return gnoblin_render_frame::shm::readback(buffer).map_err(|_| RenderError::Failed);
            }
            SurfaceSource::Buffer(buffer) => buffer,
            // Pixman reads CPU memory only: a GPU buffer has no picture here.
            SurfaceSource::Dmabuf(_) | SurfaceSource::View(_) => return Err(RenderError::Unsupported),
        };
        let texture = self.renderer.import_shm_buffer(buffer, None, &[]).map_err(failed)?;
        read_texture(&mut self.renderer, &texture)
    }

    /// Reads the buffer back as an [`Image`], without the cursor.
    ///
    /// # Errors
    ///
    /// [`RenderError::Failed`] when pixman cannot copy the buffer out.
    pub fn screenshot(&mut self) -> Result<Image, RenderError> {
        self.capture(false)
    }

    /// Reads the buffer back as an [`Image`], with the cursor composed in when `with_cursor`.
    ///
    /// # Errors
    ///
    /// [`RenderError::Failed`] when pixman cannot copy the buffer out.
    pub fn capture(&mut self, with_cursor: bool) -> Result<Image, RenderError> {
        self.readback(with_cursor)
    }

    /// The buffer as drawn, overlay and cursor included. Exposed only to this crate's own
    /// tests and, with the `test-support` feature, to the Vulkan parity tests that compare a
    /// composed frame. Normal builds cannot reach it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn composed(&mut self) -> Result<Image, RenderError> {
        self.readback(true)
    }

    /// Reads the buffer back, with the cursor's pixels put back when `!with_cursor`.
    fn readback(&mut self, with_cursor: bool) -> Result<Image, RenderError> {
        let Self {
            renderer,
            buffer,
            physical,
            cursor_under,
            cursor_under_rect,
            ..
        } = self;
        let size = PhysicalSize::from((physical.width as i32, physical.height as i32));
        let target = renderer.bind(buffer).map_err(failed)?;
        let mapping = renderer
            .copy_framebuffer(&target, Rectangle::from_size(size), READBACK_FORMAT)
            .map_err(failed)?;
        let height = mapping.height() as usize;
        if height == 0 {
            return Err(RenderError::Failed);
        }
        let bytes = renderer.map_texture(&mapping).map_err(failed)?;
        // The mapping's stride is pixman's own and is not the packed width, so it
        // is measured from the slice rather than assumed.
        let stride = bytes.len() / height;
        let mut bytes = bytes.to_vec();
        // The cursor was drawn last, so its pixels go back first.
        if let (false, Some(rect)) = (with_cursor, *cursor_under_rect) {
            paste_under(&mut bytes, stride, rect, cursor_under);
        }
        Image::new(Size::new(mapping.width(), mapping.height()), stride, bytes).ok_or(RenderError::Failed)
    }

    /// Applies the magnifier view and the colour matrix to the whole buffer.
    ///
    /// Pixman cannot resample a buffer in place, so the buffer is read back with the
    /// cursor, transformed on the CPU, and uploaded over itself. The upload goes to a
    /// cleared target with an unblended copy, so nothing of the previous contents
    /// survives under transparent pixels.
    ///
    /// The cursor's saved under-pixels were taken before this pass, so they are replaced
    /// with the transformed pixels under the cursor. Without that, a capture without the
    /// cursor would paste untransformed colour back over the transformed frame.
    ///
    /// # Errors
    ///
    /// [`RenderError::Failed`] when pixman cannot read, upload or draw the buffer.
    fn final_pass(&mut self, view: Option<View>, matrix: Option<ColourMatrix>) -> Result<(), RenderError> {
        let image = self.readback(true)?;
        let size = image.size();
        let packed = transform_pixels(&image, view, matrix);
        if let Some(rect) = self.cursor_under_rect {
            let clean = self.readback(false)?;
            let clean = transform_pixels(&clean, view, matrix);
            let stride = size.width as usize * 4;
            let row = rect.size.w as usize * 4;
            let x = rect.loc.x as usize * 4;
            self.cursor_under.clear();
            for line in 0..rect.size.h as usize {
                let start = (rect.loc.y as usize + line) * stride + x;
                self.cursor_under.extend_from_slice(&clean[start..start + row]);
            }
        }
        let Self {
            renderer,
            buffer,
            physical,
            ..
        } = self;
        let output = PhysicalSize::from((physical.width as i32, physical.height as i32));
        let source_size = PhysicalSize::from((size.width as i32, size.height as i32));
        let texture = renderer
            .import_memory(&packed, READBACK_FORMAT, source_size, false)
            .map_err(failed)?;
        let full: Rectangle<i32, Physical> = Rectangle::from_size(output);
        let source: Rectangle<f64, BufferCoords> = Rectangle::new(
            (0.0, 0.0).into(),
            (f64::from(size.width), f64::from(size.height)).into(),
        );
        let mut target = renderer.bind(buffer).map_err(failed)?;
        let mut pixman_frame = renderer
            .render(&mut target, output, Transform::Normal)
            .map_err(failed)?;
        pixman_frame
            .clear(Color32F::new(0.0, 0.0, 0.0, 0.0), &[full])
            .map_err(failed)?;
        pixman_frame
            .render_texture_from_to(&texture, source, full, &[full], &[], Transform::Normal, 1.0)
            .map_err(failed)?;
        // The pass is closed like the paint pass: the copy that follows reads the buffer
        // and must see the transformed pixels, not a frame still queued.
        let _sync = pixman_frame.finish().map_err(failed)?;
        Ok(())
    }

    /// Paints the layers into the bound buffer.
    fn paint(
        &mut self,
        frame: &OutputFrame,
        scale: Scale,
        damage: &[Rectangle<i32, Physical>],
        clipped: &mut Vec<Rectangle<i32, Physical>>,
    ) -> Result<(), RenderError> {
        let Self {
            renderer,
            buffer,
            physical,
            textures,
            cursor,
            cursor_under,
            cursor_under_rect,
            placed,
            depth,
            texels,
            ..
        } = self;
        let output = PhysicalSize::from((physical.width as i32, physical.height as i32));
        let mut target = renderer.bind(buffer).map_err(failed)?;
        {
            let mut pixman_frame = renderer
                .render(&mut target, output, Transform::Normal)
                .map_err(failed)?;
            pixman_frame.clear(colour(frame.background()), damage).map_err(failed)?;
            // Pixman signals nothing: its sync point is already signalled, and the offscreen buffer is read on the
            // same thread. The value is dropped on purpose rather than waited on.
            let _sync = pixman_frame.finish().map_err(failed)?;
        }
        // Each layer opens and closes the frames it needs: a layer with a shadow, a blur, a border or a rounded corner
        // reads pixels back and writes them over, which a Pixman frame in progress would not allow. The flat layers come
        // first, in the order of the list; then the layers a matrix places, over them with a depth test; then the
        // overlay, as the GPU renderers draw them.
        let list = frame.layers();
        for (index, layer) in list.iter().enumerate() {
            if matches!(layer, Layer::Overlay(_)) || spatial::model_of(layer).is_some() {
                continue;
            }
            let texture = textures.get(index).and_then(Option::as_ref);
            let mut canvas = layers::LayerCanvas {
                renderer,
                target: &mut target,
                output,
                damage,
                scale,
            };
            layers::paint(&mut canvas, layer, texture, clipped)?;
        }
        spatial::order(list, placed);
        if !placed.is_empty() {
            let mut canvas = layers::LayerCanvas {
                renderer,
                target: &mut target,
                output,
                damage,
                scale,
            };
            draw_placed(&mut canvas, list, textures, placed, depth, texels)?;
        }
        for (index, layer) in list.iter().enumerate() {
            if let Layer::Overlay(overlay) = layer {
                // The overlay is a bitmap, drawn in a pass of its own with nearest-neighbour scaling.
                let texture = textures.get(index).and_then(Option::as_ref);
                draw_overlay_layer(renderer, &mut target, output, overlay, texture, scale, damage, clipped)?;
            }
        }
        *cursor_under_rect = None;
        if let (Some(cursor), Some(texture)) = (frame.cursor(), cursor.as_ref()) {
            // The cursor is drawn above the overlay, with the same nearest-neighbour scaling.
            // Its pixels are kept first, so a capture without the cursor can put them back.
            let bounds = Rectangle::new((0, 0).into(), (physical.width as i32, physical.height as i32).into());
            if let Some(dst) = physical_rect(cursor.dst(), scale).intersection(bounds) {
                capture_under(renderer, &target, dst, damage, cursor_under)?;
                *cursor_under_rect = Some(dst);
            }
            renderer.upscale_filter(TextureFilter::Nearest).map_err(failed)?;
            let drawn = draw_overlay(renderer, &mut target, output, cursor, texture, scale, damage, clipped);
            renderer.upscale_filter(TextureFilter::Linear).map_err(failed)?;
            drawn?;
        }
        Ok(())
    }

    /// Imports every surface layer's texture, in layer order.
    fn prepare(&mut self, frame: &OutputFrame) {
        let Self {
            renderer,
            textures,
            cursor: cursor_texture,
            scratch,
            conversions,
            ..
        } = self;
        textures.clear();
        for layer in frame.layers() {
            match layer {
                Layer::Solid(_) => textures.push(None),
                Layer::Overlay(overlay) => textures.push(import_bitmap(renderer, overlay.image())),
                Layer::Surface(surface) => textures.push(import(renderer, surface, scratch, conversions)),
            }
        }
        // The conversions of surfaces this frame does not draw go.
        conversions.frame_drawn();
        *cursor_texture = frame
            .cursor()
            .and_then(|cursor| import_bitmap(renderer, cursor.image()));
    }
}

/// The part of the frame's damage that a layer at `dst` covers, in `dst`'s own
/// coordinates.
///
/// Pixman's draw calls offset their damage argument by the destination origin, so a
/// caller passes the damage relative to the layer, not to the output.
fn layer_damage(
    damage: &[Rectangle<i32, Physical>],
    dst: Rectangle<i32, Physical>,
    clipped: &mut Vec<Rectangle<i32, Physical>>,
) {
    clipped.clear();
    for rect in damage {
        if let Some(part) = rect.intersection(dst) {
            clipped.push(Rectangle::new(part.loc - dst.loc, part.size));
        }
    }
}

/// Draws the layers a matrix places over the flat picture, in `order` (`spatial.rs`): on one patch of the output that
/// holds every damaged pixel, its depth at the far plane, written back over the damage when every layer is drawn.
/// `depth` and `texels` are scratch reused across frames.
fn draw_placed(
    canvas: &mut layers::LayerCanvas<'_, '_>,
    list: &[Layer],
    textures: &[Option<PixmanTexture>],
    order: &[spatial::Placed],
    depth: &mut Vec<f32>,
    texels: &mut Vec<u8>,
) -> Result<(), RenderError> {
    // The damage is already cut to the output.
    let Some(area) = canvas.damage.iter().copied().reduce(Rectangle::merge) else {
        return Ok(());
    };
    let mut patch = canvas.read(area)?;
    depth.clear();
    depth.resize(area.size.w as usize * area.size.h as usize, 1.0);
    let mut target = spatial::Target {
        patch: &mut patch,
        depth,
        scale: canvas.scale,
    };
    for placed in order {
        let layer = &list[placed.index];
        match layer {
            Layer::Solid(solid) => {
                let paint = spatial::Paint::solid(tinted(solid.colour, solid.tint));
                spatial::draw(&mut target, layer, *placed, &paint);
            }
            Layer::Surface(surface) => {
                // A layer whose pixels could not be imported is skipped, as a flat one is.
                let Some(texture) = textures.get(placed.index).and_then(Option::as_ref) else {
                    continue;
                };
                let (width, height) = read_texels(canvas.renderer, texture, texels)?;
                let src = source(surface);
                let src = [src.loc.x, src.loc.y, src.size.w, src.size.h];
                let pixels = spatial::Texels {
                    bytes: texels,
                    width,
                    height,
                    map: spatial::Texels::map_of(surface, src, width, height),
                };
                let paint = spatial::Paint::Pixels(pixels, surface.opacity.clamp(0.0, 1.0));
                spatial::draw(&mut target, layer, *placed, &paint);
            }
            Layer::Overlay(_) => {}
        }
    }
    canvas.write(&patch, area)
}

/// Reads `texture` back into `texels`, rows packed, and gives its width and height.
fn read_texels(
    renderer: &mut PixmanRenderer,
    texture: &PixmanTexture,
    texels: &mut Vec<u8>,
) -> Result<(u32, u32), RenderError> {
    let mapping = renderer
        .copy_texture(texture, Rectangle::from_size(texture.size()), READBACK_FORMAT)
        .map_err(failed)?;
    let (width, height) = (mapping.width(), mapping.height());
    let bytes = renderer.map_texture(&mapping).map_err(failed)?;
    if width == 0 || height == 0 {
        return Err(RenderError::Failed);
    }
    // The mapping's stride is pixman's own, so it is measured from the slice rather than assumed.
    let stride = bytes.len() / height as usize;
    let row = width as usize * 4;
    texels.clear();
    for line in bytes.chunks_exact(stride) {
        texels.extend_from_slice(&line[..row]);
    }
    Ok((width, height))
}

/// Draws the overlay layer at its place in the list with nearest-neighbour scaling. A capture
/// keeps the overlay; a secure one is masked by the backend, not here.
#[allow(clippy::too_many_arguments)]
fn draw_overlay_layer(
    renderer: &mut PixmanRenderer,
    target: &mut PixmanTarget<'_>,
    output: PhysicalSize<i32, Physical>,
    overlay: &Overlay,
    texture: Option<&PixmanTexture>,
    scale: Scale,
    damage: &[Rectangle<i32, Physical>],
    clipped: &mut Vec<Rectangle<i32, Physical>>,
) -> Result<(), RenderError> {
    let Some(texture) = texture else {
        return Ok(());
    };
    // The overlay is a bitmap, so it scales with nearest neighbour; the default is restored
    // whether or not the draw succeeded.
    renderer.upscale_filter(TextureFilter::Nearest).map_err(failed)?;
    let drawn = draw_overlay(renderer, target, output, overlay, texture, scale, damage, clipped);
    renderer.upscale_filter(TextureFilter::Linear).map_err(failed)?;
    drawn
}

/// Draws the overlay over what the layers painted, scaled to its destination.
///
/// The caller sets the renderer's upscale filter, which pixman uses for the scaling.
#[allow(clippy::too_many_arguments)]
fn draw_overlay(
    renderer: &mut PixmanRenderer,
    target: &mut PixmanTarget<'_>,
    output: PhysicalSize<i32, Physical>,
    overlay: &Overlay,
    texture: &PixmanTexture,
    scale: Scale,
    damage: &[Rectangle<i32, Physical>],
    clipped: &mut Vec<Rectangle<i32, Physical>>,
) -> Result<(), RenderError> {
    let dst = physical_rect(overlay.dst(), scale);
    layer_damage(damage, dst, clipped);
    if clipped.is_empty() {
        return Ok(());
    }
    let size = overlay.image().size();
    let src = Rectangle::new(
        (0.0, 0.0).into(),
        (f64::from(size.width), f64::from(size.height)).into(),
    );
    let mut pixman_frame = renderer.render(target, output, Transform::Normal).map_err(failed)?;
    pixman_frame
        .render_texture_from_to(texture, src, dst, clipped, &[], Transform::Normal, 1.0)
        .map_err(failed)?;
    let _sync = pixman_frame.finish().map_err(failed)?;
    Ok(())
}

/// Keeps the pixels under `dst`, read from the damaged parts of it, which the layers have just painted.
fn capture_under(
    renderer: &mut PixmanRenderer,
    target: &PixmanTarget<'_>,
    dst: Rectangle<i32, Physical>,
    damage: &[Rectangle<i32, Physical>],
    under: &mut Vec<u8>,
) -> Result<(), RenderError> {
    let width = dst.size.w as usize * 4;
    under.resize(width * dst.size.h as usize, 0);
    for rect in damage {
        let Some(rect) = rect.intersection(dst) else {
            continue;
        };
        let row = rect.size.w as usize * 4;
        let x = (rect.loc.x - dst.loc.x) as usize * 4;
        let y = (rect.loc.y - dst.loc.y) as usize;
        let buffer: Rectangle<i32, BufferCoords> =
            Rectangle::new((rect.loc.x, rect.loc.y).into(), (rect.size.w, rect.size.h).into());
        let mapping = renderer
            .copy_framebuffer(target, buffer, READBACK_FORMAT)
            .map_err(failed)?;
        let height = mapping.height() as usize;
        if height == 0 {
            return Err(RenderError::Failed);
        }
        let bytes = renderer.map_texture(&mapping).map_err(failed)?;
        let stride = bytes.len() / height;
        for (line, source) in bytes.chunks(stride).enumerate() {
            let start = (y + line) * width + x;
            under[start..start + row].copy_from_slice(&source[..row]);
        }
    }
    Ok(())
}

/// Writes the captured pixels of the overlay's rectangle `rect` back over `bytes`,
/// a readback of the whole buffer with the given row `stride`.
fn paste_under(bytes: &mut [u8], stride: usize, rect: Rectangle<i32, Physical>, under: &[u8]) {
    let row = rect.size.w as usize * 4;
    if row == 0 {
        return;
    }
    let x = rect.loc.x as usize * 4;
    for (line, source) in under.chunks_exact(row).enumerate() {
        let start = (rect.loc.y as usize + line) * stride + x;
        bytes[start..start + row].copy_from_slice(source);
    }
}

/// Produces the magnified, recoloured pixels as a packed RGBA buffer.
///
/// The view is nearest-neighbour: output pixel `p` shows the source pixel at
/// `centre + (p - length / 2) / zoom`, clamped to the image, so `centre` is the point of the
/// source that sits in the middle of the view. The colour matrix acts on
/// straight (unpremultiplied) colour and is then premultiplied again. Fully
/// transparent pixels are passed through, since they have no colour to change.
fn transform_pixels(image: &Image, view: Option<View>, matrix: Option<ColourMatrix>) -> Vec<u8> {
    let size = image.size();
    let (width, height) = (size.width as usize, size.height as usize);
    let stride = image.stride();
    let data = image.data();
    let mut out = vec![0_u8; width * height * 4];
    for y in 0..height {
        let src_y = match view {
            Some(view) => sample_index(y, view.centre_y, view.zoom, height),
            None => y,
        };
        for x in 0..width {
            let src_x = match view {
                Some(view) => sample_index(x, view.centre_x, view.zoom, width),
                None => x,
            };
            let at = src_y * stride + src_x * 4;
            let Some(pixel) = data.get(at..at + 4) else {
                continue;
            };
            let pixel = [pixel[0], pixel[1], pixel[2], pixel[3]];
            let pixel = match matrix {
                Some(matrix) => tint_pixel(pixel, &matrix),
                None => pixel,
            };
            let dst = (y * width + x) * 4;
            out[dst..dst + 4].copy_from_slice(&pixel);
        }
    }
    out
}

/// The source index shown at output position `position`, for a view magnified by `zoom`
/// about `centre`, clamped to `0..length`. `centre` is the source point at the middle of a
/// `length`-pixel axis, kept so the `length / zoom` visible rectangle stays inside the axis.
fn sample_index(position: usize, centre: f32, zoom: f32, length: usize) -> usize {
    let length = length as f32;
    let half_visible = length * 0.5 / zoom;
    let centre = centre.max(half_visible).min(length - half_visible);
    // Sample at the pixel centre so that zoom 1 maps every pixel to itself.
    let at = position as f32 + 0.5;
    let source = centre + (at - length * 0.5) / zoom;
    source.floor().clamp(0.0, (length - 1.0).max(0.0)) as usize
}

/// Applies a colour matrix to one premultiplied RGBA pixel, returning premultiplied RGBA.
///
/// Each output channel is the matrix row dotted with the straight `(r, g, b, a)`
/// input, plus its offset, clamped to `0..=1`.
///
/// Rule: a pixel with zero alpha is returned unchanged, whatever the matrix's offsets. It
/// has no straight colour to transform, and an offset would otherwise make empty space
/// visible.
fn tint_pixel(pixel: [u8; 4], matrix: &ColourMatrix) -> [u8; 4] {
    if pixel[3] == 0 {
        return pixel;
    }
    // An opaque pixel's straight colour is its premultiplied one: dividing by an alpha of exactly one would change no
    // value, so it is skipped.
    let straight = if pixel[3] == u8::MAX {
        [
            BYTE_UNIT[usize::from(pixel[0])],
            BYTE_UNIT[usize::from(pixel[1])],
            BYTE_UNIT[usize::from(pixel[2])],
            1.0,
        ]
    } else {
        let alpha = BYTE_UNIT[usize::from(pixel[3])];
        [
            (BYTE_UNIT[usize::from(pixel[0])] / alpha).min(1.0),
            (BYTE_UNIT[usize::from(pixel[1])] / alpha).min(1.0),
            (BYTE_UNIT[usize::from(pixel[2])] / alpha).min(1.0),
            alpha,
        ]
    };
    let mut out = [0.0_f32; 4];
    for (row, channel) in matrix.rows.iter().zip(out.iter_mut()) {
        let value = row[0] * straight[0] + row[1] * straight[1] + row[2] * straight[2] + row[3] * straight[3] + row[4];
        *channel = value.clamp(0.0, 1.0);
    }
    let new_alpha = out[3];
    [
        round_byte(out[0] * new_alpha * 255.0),
        round_byte(out[1] * new_alpha * 255.0),
        round_byte(out[2] * new_alpha * 255.0),
        round_byte(new_alpha * 255.0),
    ]
}

/// Every byte as a fraction of 255, worked out once: the quotient the filter would otherwise divide for each channel of
/// each pixel. A division at compile time is the same division as at run time, so no value differs.
static BYTE_UNIT: [f32; 256] = {
    let mut table = [0.0_f32; 256];
    let mut byte = 0;
    while byte < 256 {
        table[byte] = byte as f32 / 255.0;
        byte += 1;
    }
    table
};

/// [`f32::round`] of a value in `0..=255`, as a byte. `round` is a call into libm on a target without SSE 4.1, four of
/// them a pixel; this truncates and compares the fraction instead, which is exact for a non-negative value this small.
fn round_byte(value: f32) -> u8 {
    let whole = value as u8;
    if value - f32::from(whole) >= 0.5 {
        whole.saturating_add(1)
    } else {
        whole
    }
}

/// [`tint_pixel`] over packed RGBA pixels, in place.
///
/// A pixel equal to the one before it is not worked out again: interface content is mostly runs of one colour, and the
/// answer for a colour does not change.
fn tint_pixels(pixels: &mut [u8], matrix: &ColourMatrix) {
    let mut last: Option<([u8; 4], [u8; 4])> = None;
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let tinted = match last {
            Some((from, to)) if from == *pixel => to,
            _ => {
                let to = tint_pixel(*pixel, matrix);
                last = Some((*pixel, to));
                to
            }
        };
        *pixel = tinted;
    }
}

/// Creates an offscreen buffer.
fn create_buffer(renderer: &mut PixmanRenderer, physical: Size) -> Result<PixmanImage<'static, 'static>, RenderError> {
    renderer
        .create_buffer(
            TARGET_FORMAT,
            PhysicalSize::from((physical.width as i32, physical.height as i32)),
        )
        .map_err(|error| {
            log::warn!(
                area = "render",
                ?error,
                width = physical.width,
                height = physical.height,
                "no offscreen buffer"
            );
            RenderError::Unavailable
        })
}

/// Reads a whole texture back as an [`Image`] of its own size, top left first.
///
/// The bytes are the texture's own and are not un-premultiplied: pixman copies them raw, so a
/// client buffer's pixels come back premultiplied, which is the convention
/// [`SurfaceSource::Snapshot`] documents. The mapping's stride is pixman's, so it is measured
/// from the slice rather than assumed.
fn read_texture(renderer: &mut PixmanRenderer, texture: &PixmanTexture) -> Result<Image, RenderError> {
    let region = Rectangle::from_size(texture.size());
    let mapping = renderer
        .copy_texture(texture, region, READBACK_FORMAT)
        .map_err(failed)?;
    let width = mapping.width();
    let height = mapping.height();
    let bytes = renderer.map_texture(&mapping).map_err(failed)?;
    if height == 0 {
        return Err(RenderError::Failed);
    }
    let stride = bytes.len() / height as usize;
    Image::new(Size::new(width, height), stride, bytes.to_vec()).ok_or(RenderError::Failed)
}

/// Imports a layer's pixels in sRGB, applying its tint.
///
/// A client buffer is imported through Smithay's `wl_shm` mapping, a snapshot from its own
/// bytes. An import failure is logged and skipped: the client may have destroyed the buffer
/// between the commit and this frame, and one window's missing content must not stop the
/// output from being drawn. A buffer that describes its colours as something other than sRGB is converted once per
/// commit and the result kept in `conversions` (`colour.rs`).
fn import(
    renderer: &mut PixmanRenderer,
    surface: &Surface,
    scratch: &mut Vec<u8>,
    conversions: &mut colour::Conversions,
) -> Option<PixmanTexture> {
    // A filter grades the pixels as they are imported; one that blurs draws them untinted into its picture, which the
    // composition tints.
    let treatment = layers::treatment(&surface.effects, surface.model.is_none());
    let tint = if treatment.picture { Color::WHITE } else { surface.tint };
    let transform = colour::transform_of(surface);
    let key = surface.content.as_deref();
    scratch.clear();
    let mut size = None;
    if let (Some(transform), Some(key)) = (transform, key)
        && let Some((kept, width, height)) = conversions.get(key.surface, key.commit, &transform)
    {
        scratch.extend_from_slice(kept);
        size = Some((width, height));
    }
    let (width, height) = match size {
        Some(size) => size,
        None => {
            let texture = match &surface.source {
                // A single-pixel buffer has no pool for Smithay's shared-memory import: its one pixel is a bitmap.
                SurfaceSource::Buffer(buffer) if gnoblin_render_frame::shm::single_pixel(buffer).is_some() => {
                    import_bitmap(renderer, &gnoblin_render_frame::shm::readback(buffer).ok()?)?
                }
                SurfaceSource::Buffer(buffer) => renderer
                    .import_shm_buffer(buffer, None, &[])
                    .map_err(|error| {
                        log::warn!(
                            area = "render",
                            ?error,
                            "a client buffer could not be imported; the layer is skipped"
                        );
                    })
                    .ok()?,
                SurfaceSource::Snapshot(image) => import_bitmap(renderer, image)?,
                SurfaceSource::Picture(image) => import_picture(renderer, image)?,
                SurfaceSource::Dmabuf(_) => {
                    log::warn!(
                        area = "render",
                        "a GPU buffer reached the software renderer, which cannot read it; the layer is skipped"
                    );
                    return None;
                }
                SurfaceSource::View(_) => {
                    log::warn!(
                        area = "render",
                        "a View's GPU texture reached the software renderer, which draws a View on the CPU; the layer is skipped"
                    );
                    return None;
                }
            };
            if tint == Color::WHITE && treatment.grade.is_identity() && transform.is_none() {
                return Some(texture);
            }
            let region = Rectangle::from_size(texture.size());
            let mapping = renderer.copy_texture(&texture, region, READBACK_FORMAT).ok()?;
            let bytes = renderer.map_texture(&mapping).ok()?;
            scratch.extend_from_slice(bytes);
            let size = (mapping.width(), mapping.height());
            if let Some(transform) = transform {
                colour::convert_pixels(scratch, &transform);
                if let Some(key) = key {
                    conversions.keep(key.surface, key.commit, transform, size, scratch);
                }
            }
            size
        }
    };
    if !treatment.grade.is_identity() {
        grade_pixels(scratch, treatment.grade);
    }
    if tint != Color::WHITE {
        multiply(scratch, tint);
    }
    renderer
        .import_memory(
            scratch,
            READBACK_FORMAT,
            PhysicalSize::from((width as i32, height as i32)),
            false,
        )
        .map_err(|error| {
            log::warn!(
                area = "render",
                ?error,
                "a tinted or converted layer could not be made; the layer is skipped"
            );
        })
        .ok()
}

/// Imports premultiplied pixels held in an [`Image`]: the overlay, the cursor and a snapshot.
///
/// An import failure is logged and the bitmap is skipped for this frame, the same way a
/// client buffer is.
///
/// `import_memory` takes rows packed at `width * 4` bytes, so an image whose stride is padded
/// is repacked first; reading its bytes as they are would put every row after the first at the
/// wrong offset.
fn import_bitmap(renderer: &mut PixmanRenderer, image: &Image) -> Option<PixmanTexture> {
    let size = image.size();
    let row = size.width as usize * 4;
    let packed: std::borrow::Cow<'_, [u8]> = if image.stride() == row {
        std::borrow::Cow::Borrowed(image.data())
    } else {
        std::borrow::Cow::Owned(
            image
                .data()
                .chunks(image.stride())
                .take(size.height as usize)
                .flat_map(|line| &line[..row])
                .copied()
                .collect(),
        )
    };
    renderer
        .import_memory(
            &packed,
            READBACK_FORMAT,
            PhysicalSize::from((size.width as i32, size.height as i32)),
            false,
        )
        .map_err(|error| {
            log::warn!(
                area = "render",
                ?error,
                "a bitmap could not be imported; it is not drawn"
            );
        })
        .ok()
}

/// Imports a buffer node's picture with a border of [`PICTURE_BORDER`] pixels round it that repeats its edge pixels.
///
/// Smithay's Pixman draw samples with `Repeat::None`, so the bilinear filter blends a texture's edge pixels with
/// transparent ones beyond it: a one-pixel picture stretched over the output would be opaque only at its centre and half
/// transparent at its edges. Drawn from inside the border ([`source`]), every tap the filter takes beyond the picture
/// reads the edge pixel next to it, which is the GPU's clamp to edge, and the draw is still clipped to the node's
/// rectangle, so the edges stay sharp. A transparent edge pixel is repeated as transparent.
fn import_picture(renderer: &mut PixmanRenderer, image: &Image) -> Option<PixmanTexture> {
    let size = image.size();
    let (width, height) = (size.width as usize, size.height as usize);
    if width == 0 || height == 0 {
        return None;
    }
    let border = PICTURE_BORDER as usize;
    let padded_width = width + 2 * border;
    let row = width * 4;
    let mut padded = Vec::with_capacity(padded_width * (height + 2 * border) * 4);
    let rows = image.data().chunks(image.stride()).take(height);
    let mut push_row = |line: &[u8]| {
        let line = &line[..row];
        for _ in 0..border {
            padded.extend_from_slice(&line[..4]);
        }
        padded.extend_from_slice(line);
        for _ in 0..border {
            padded.extend_from_slice(&line[row - 4..]);
        }
    };
    let first = image.data().chunks(image.stride()).next()?;
    let last = image.data().chunks(image.stride()).nth(height - 1)?;
    for _ in 0..border {
        push_row(first);
    }
    for line in rows {
        push_row(line);
    }
    for _ in 0..border {
        push_row(last);
    }
    renderer
        .import_memory(
            &padded,
            READBACK_FORMAT,
            PhysicalSize::from((padded_width as i32, (height + 2 * border) as i32)),
            false,
        )
        .map_err(|error| {
            log::warn!(
                area = "render",
                ?error,
                "a buffer's picture could not be imported; it is not drawn"
            );
        })
        .ok()
}

/// Grades every pixel of premultiplied RGBA bytes on its straight colour, as the surface shader grades a layer's pixels
/// (`wgsl/surface.wgsl`), and keeps the alpha.
fn grade_pixels(bytes: &mut [u8], grade: Grade) {
    let (pixels, remainder) = bytes.as_chunks_mut::<4>();
    debug_assert!(remainder.is_empty(), "a pixman readback is whole RGBA pixels");
    for pixel in pixels {
        if pixel[3] == 0 {
            continue;
        }
        let alpha = f32::from(pixel[3]) / 255.0;
        let straight = Color::new(
            f32::from(pixel[0]) / 255.0 / alpha,
            f32::from(pixel[1]) / 255.0 / alpha,
            f32::from(pixel[2]) / 255.0 / alpha,
            1.0,
        );
        let graded = grade::apply(grade, straight);
        for (byte, channel) in pixel.iter_mut().zip([graded.r, graded.g, graded.b]) {
            *byte = raster::to_byte(channel * alpha);
        }
    }
}

/// Multiplies every pixel's colour channels by `tint`.
///
/// The bytes come from pixman, which stores premultiplied values: multiplying the
/// premultiplied channels by a factor at most one keeps them premultiplied, which
/// is why the alpha channel is left alone.
fn multiply(bytes: &mut [u8], tint: Color) {
    let red = tint.r.clamp(0.0, 1.0);
    let green = tint.g.clamp(0.0, 1.0);
    let blue = tint.b.clamp(0.0, 1.0);
    let (pixels, remainder) = bytes.as_chunks_mut::<4>();
    debug_assert!(remainder.is_empty(), "a pixman readback is whole RGBA pixels");
    for pixel in pixels {
        pixel[0] = (f32::from(pixel[0]) * red).round() as u8;
        pixel[1] = (f32::from(pixel[1]) * green).round() as u8;
        pixel[2] = (f32::from(pixel[2]) * blue).round() as u8;
    }
}

/// The width of the border a buffer node's picture is imported with ([`import_picture`]), in its own pixels.
const PICTURE_BORDER: u32 = 1;

/// The source rectangle of a layer, in the buffer coordinates of its texture: a buffer node's picture is read from inside
/// the border [`import_picture`] put round it.
fn source(surface: &Surface) -> Rectangle<f64, BufferCoords> {
    let border = match surface.source {
        SurfaceSource::Picture(_) => f64::from(PICTURE_BORDER),
        _ => 0.0,
    };
    Rectangle::new(
        (surface.src.x + border, surface.src.y + border).into(),
        (surface.src.width, surface.src.height).into(),
    )
}

/// A scene colour as the renderer's colour type, premultiplied.
///
/// Pixman's solid fill takes premultiplied components: an unpremultiplied colour
/// with half alpha would be composited as if it were opaque on top of a half-bright
/// destination, which is the classic double-brightness blend bug. Multiplying here
/// keeps the compositor's colours straight and the renderer's premultiplied, which
/// is the conversion every GPU path does in its shader.
fn colour(colour: Color) -> Color32F {
    let alpha = colour.a.clamp(0.0, 1.0);
    Color32F::new(
        colour.r.clamp(0.0, 1.0) * alpha,
        colour.g.clamp(0.0, 1.0) * alpha,
        colour.b.clamp(0.0, 1.0) * alpha,
        alpha,
    )
}

/// A straight colour multiplied by a layer's tint.
///
/// The tint is the same property a surface has, so a solid is tinted the same way: each
/// channel scaled, alpha scaled too, in straight space before the colour is premultiplied.
/// The GPU path's solid shader does exactly this, which is what makes the two comparable on
/// the property.
fn tinted(colour: Color, tint: Color) -> Color {
    Color::new(
        colour.r.clamp(0.0, 1.0) * tint.r.clamp(0.0, 1.0),
        colour.g.clamp(0.0, 1.0) * tint.g.clamp(0.0, 1.0),
        colour.b.clamp(0.0, 1.0) * tint.b.clamp(0.0, 1.0),
        colour.a.clamp(0.0, 1.0) * tint.a.clamp(0.0, 1.0),
    )
}

/// The one render failure for a pixman error, logged where it happens.
fn failed(error: impl std::fmt::Debug) -> RenderError {
    log::warn!(area = "render", ?error, "the software renderer refused an operation");
    RenderError::Failed
}

#[cfg(test)]
mod tests {
    use super::*;
    use gnoblin_render::Effects;
    use gnoblin_render_frame::frame::Solid;
    use gnoblin_types::Rect;

    fn frame_with(background: Color, rect: Rect, colour: Color) -> OutputFrame {
        let mut frame = OutputFrame::new();
        frame.set_background(background);
        frame.push_damage(rect);
        frame.push_layer(Layer::Solid(Solid::new(rect, colour)));
        frame
    }

    #[test]
    fn a_drawn_rectangle_is_where_a_probe_finds_it() {
        let mut software = Software::new(Size::new(64, 48)).expect("a software renderer");
        let mut frame = frame_with(Color::BLACK, Rect::new(0, 0, 8, 8), Color::from_rgba8(255, 0, 0, 255));
        frame.push_damage(Rect::new(0, 0, 64, 48));
        software.draw(&frame, Scale::IDENTITY).expect("drawn");
        let image = software.screenshot().expect("a readback");
        assert_eq!(image.size(), Size::new(64, 48));
        assert_eq!(
            image.colour_at(1, 1),
            Some([255, 0, 0, 255]),
            "the top-left corner is the drawn rectangle, so the image is not upside down"
        );
        assert_eq!(
            image.colour_at(63, 47),
            Some([0, 0, 0, 255]),
            "the background elsewhere"
        );
    }

    /// A surface layer drawing a snapshot, at `dst`, with no tint, opacity or transform.
    fn snapshot_layer(image: Image, dst: Rect) -> Layer {
        Layer::Surface(Surface {
            source: SurfaceSource::Snapshot(std::sync::Arc::new(image)),
            src: gnoblin_types::RectF::new(0.0, 0.0, f64::from(dst.width), f64::from(dst.height)),
            dst,
            transform: smithay::utils::Transform::Normal,
            opacity: 1.0,
            tint: Color::WHITE,
            corner_radius: 0.0,
            silhouette: None,
            effects: Effects::new(),
            model: None,
            secure: false,
            content: None,
        })
    }

    /// A 2 by 2 image of four distinct opaque colours, stride padded to 12 bytes so a
    /// wrong stride would move the colours.
    fn quad_image() -> Image {
        let mut data = vec![0u8; 12 * 2];
        for (index, colour) in [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255], [9, 9, 9, 255]]
            .iter()
            .enumerate()
        {
            let (x, y) = (index % 2, index / 2);
            data[y * 12 + x * 4..y * 12 + x * 4 + 4].copy_from_slice(colour);
        }
        Image::new(Size::new(2, 2), 12, data).expect("a valid image")
    }

    #[test]
    fn a_snapshot_layer_draws_its_pixels_unchanged() {
        // Rule: a closing window draws the picture it kept, byte for byte, so the snapshot
        // is what the window last showed rather than a re-rendered approximation.
        let image = quad_image();
        let mut frame = frame_with(Color::BLACK, Rect::new(0, 0, 2, 2), Color::TRANSPARENT);
        frame.push_layer(snapshot_layer(image.clone(), Rect::new(0, 0, 2, 2)));
        let mut software = Software::new(Size::new(4, 4)).expect("a software renderer");
        software.draw(&frame, Scale::IDENTITY).expect("drawn");
        let drawn = software.screenshot().expect("a readback");
        for y in 0..2 {
            for x in 0..2 {
                assert_eq!(drawn.colour_at(x, y), image.colour_at(x, y), "pixel ({x}, {y})");
            }
        }
    }

    #[test]
    fn a_snapshot_of_a_snapshot_is_the_same_image() {
        // Rule: snapshotting a layer that is already a snapshot copies it rather than
        // failing, so a window can close twice (fade out, then re-close) without losing its picture.
        let image = quad_image();
        let surface = Surface {
            source: SurfaceSource::Snapshot(std::sync::Arc::new(image.clone())),
            src: gnoblin_types::RectF::new(0.0, 0.0, 2.0, 2.0),
            dst: Rect::new(0, 0, 2, 2),
            transform: smithay::utils::Transform::Normal,
            opacity: 1.0,
            tint: Color::WHITE,
            corner_radius: 0.0,
            silhouette: None,
            effects: Effects::new(),
            model: None,
            secure: false,
            content: None,
        };
        let mut software = Software::new(Size::new(2, 2)).expect("a software renderer");
        assert_eq!(software.snapshot(&surface).expect("a snapshot"), image);
    }

    #[test]
    fn a_snapshot_painted_at_the_output_scale_lands_pixel_for_pixel() {
        // A buffer's picture is rendered at its output's scale and placed over the node's logical rectangle: at scale
        // two, a 4 by 4 picture over a 2 by 2 logical rectangle must reach the 4 by 4 output unresampled, or the
        // text the plugin drew in it would be blurred again by the draw.
        let mut data = Vec::new();
        for y in 0..4u8 {
            for x in 0..4u8 {
                data.extend_from_slice(&[x * 60 + 10, y * 60 + 10, 100, 255]);
            }
        }
        let image = Image::new(Size::new(4, 4), 16, data).expect("a valid image");
        let mut frame = frame_with(Color::BLACK, Rect::new(0, 0, 2, 2), Color::TRANSPARENT);
        frame.push_layer(Layer::Surface(Surface {
            source: SurfaceSource::Snapshot(std::sync::Arc::new(image.clone())),
            src: gnoblin_types::RectF::new(0.0, 0.0, 4.0, 4.0),
            dst: Rect::new(0, 0, 2, 2),
            transform: smithay::utils::Transform::Normal,
            opacity: 1.0,
            tint: Color::WHITE,
            corner_radius: 0.0,
            silhouette: None,
            effects: Effects::new(),
            model: None,
            secure: false,
            content: None,
        }));
        let mut software = Software::new(Size::new(4, 4)).expect("a software renderer");
        software.draw(&frame, Scale::integral(2)).expect("drawn");
        let drawn = software.screenshot().expect("a readback");
        for y in 0..4 {
            for x in 0..4 {
                assert_eq!(drawn.colour_at(x, y), image.colour_at(x, y), "pixel ({x}, {y})");
            }
        }
    }

    #[test]
    fn damage_limits_what_is_repainted() {
        let mut software = Software::new(Size::new(16, 16)).expect("a software renderer");
        let whole = Rect::new(0, 0, 16, 16);
        software
            .draw(
                &frame_with(
                    Color::from_rgba8(255, 0, 0, 255),
                    whole,
                    Color::from_rgba8(0, 0, 255, 255),
                ),
                Scale::IDENTITY,
            )
            .expect("the first frame");
        // A second frame repaints only the left half: the right half keeps the
        // pixels of the first frame, which is what "damage only" means.
        let mut frame = OutputFrame::new();
        frame.set_background(Color::from_rgba8(0, 255, 0, 255));
        frame.push_damage(Rect::new(0, 0, 8, 16));
        software.draw(&frame, Scale::IDENTITY).expect("the second frame");
        let image = software.screenshot().expect("a readback");
        assert_eq!(
            image.colour_at(2, 8),
            Some([0, 255, 0, 255]),
            "the damaged half was repainted"
        );
        assert_eq!(
            image.colour_at(12, 8),
            Some([0, 0, 255, 255]),
            "the undamaged half kept the first frame's blue layer"
        );
    }

    #[test]
    fn an_empty_frame_draws_nothing() {
        let mut software = Software::new(Size::new(8, 8)).expect("a software renderer");
        let mut frame = OutputFrame::new();
        frame.set_background(Color::from_rgba8(1, 2, 3, 255));
        software.draw(&frame, Scale::IDENTITY).expect("nothing drawn");
        let image = software.screenshot().expect("a readback");
        assert_eq!(
            image.colour_at(0, 0),
            Some([0, 0, 0, 0]),
            "an undamaged frame paints no pixel, not even the background"
        );
    }

    #[test]
    fn a_resize_replaces_the_buffer() {
        let mut software = Software::new(Size::new(8, 8)).expect("a software renderer");
        let frame = frame_with(Color::BLACK, Rect::new(0, 0, 8, 8), Color::from_rgba8(255, 0, 0, 255));
        software.draw(&frame, Scale::IDENTITY).expect("the first frame");
        software.resize(Size::new(32, 16)).expect("a bigger buffer");
        assert_eq!(software.size(), Size::new(32, 16));
        let image = software.screenshot().expect("a readback");
        assert_eq!(image.size(), Size::new(32, 16), "the readback follows the buffer");
        assert_eq!(
            image.colour_at(0, 0),
            Some([0, 0, 0, 0]),
            "a replaced buffer holds no pixels, so the composer must damage everything"
        );
    }

    #[test]
    fn a_scale_converts_the_frame_to_physical_pixels() {
        let mut software = Software::new(Size::new(32, 32)).expect("a software renderer at scale 2");
        let mut frame = frame_with(Color::BLACK, Rect::new(0, 0, 4, 4), Color::from_rgba8(255, 0, 0, 255));
        frame.push_damage(Rect::new(0, 0, 16, 16));
        software.draw(&frame, Scale::integral(2)).expect("drawn");
        let image = software.screenshot().expect("a readback");
        assert_eq!(
            image.colour_at(7, 7),
            Some([255, 0, 0, 255]),
            "the layer covers 8 physical pixels"
        );
        assert_eq!(
            image.colour_at(8, 8),
            Some([0, 0, 0, 255]),
            "and stops at the scaled edge"
        );
    }

    #[test]
    fn a_cursor_is_drawn_above_every_layer() {
        let mut software = Software::new(Size::new(16, 16)).expect("a software renderer");
        let mut frame = OutputFrame::new();
        frame.push_damage(Rect::new(0, 0, 16, 16));
        frame.push_layer(Layer::Solid(Solid::new(
            Rect::new(0, 0, 16, 16),
            Color::from_rgba8(0, 0, 255, 255),
        )));
        let white = Image::new(Size::new(4, 4), 16, [255, 255, 255, 255].repeat(16)).expect("a 4x4 image");
        frame.set_cursor_image(Overlay::new(Rect::new(2, 2, 4, 4), &white));
        software.draw(&frame, Scale::IDENTITY).expect("drawn");
        let image = software.capture(true).expect("a readback");
        assert_eq!(
            image.colour_at(3, 3),
            Some([255, 255, 255, 255]),
            "the cursor is on top"
        );
        assert_eq!(
            image.colour_at(10, 10),
            Some([0, 0, 255, 255]),
            "the layer below shows around it"
        );
    }

    #[test]
    fn a_capture_without_the_cursor_leaves_it_out() {
        let mut software = Software::new(Size::new(16, 16)).expect("a software renderer");
        let mut frame = OutputFrame::new();
        frame.push_damage(Rect::new(0, 0, 16, 16));
        frame.push_layer(Layer::Solid(Solid::new(
            Rect::new(0, 0, 16, 16),
            Color::from_rgba8(0, 0, 255, 255),
        )));
        let white = Image::new(Size::new(4, 4), 16, [255, 255, 255, 255].repeat(16)).expect("a 4x4 image");
        frame.set_cursor_image(Overlay::new(Rect::new(2, 2, 4, 4), &white));
        software.draw(&frame, Scale::IDENTITY).expect("drawn");
        let without = software.capture(false).expect("a readback");
        assert_eq!(
            without.colour_at(3, 3),
            Some([0, 0, 255, 255]),
            "the cursor is left out"
        );
        assert_eq!(
            without.colour_at(10, 10),
            Some([0, 0, 255, 255]),
            "the layer below is kept"
        );
        let with = software.capture(true).expect("a readback");
        assert_eq!(with.colour_at(3, 3), Some([255, 255, 255, 255]), "the cursor is in");
    }

    #[test]
    fn a_translucent_layer_blends_with_the_background() {
        let mut software = Software::new(Size::new(8, 8)).expect("a software renderer");
        let mut frame = OutputFrame::new();
        frame.set_background(Color::from_rgba8(0, 0, 0, 255));
        frame.push_damage(Rect::new(0, 0, 8, 8));
        frame.push_layer(Layer::Solid(Solid::new(
            Rect::new(0, 0, 8, 8),
            Color::from_rgba8(255, 255, 255, 128),
        )));
        software.draw(&frame, Scale::IDENTITY).expect("drawn");
        let image = software.screenshot().expect("a readback");
        let [red, green, blue, alpha] = image.colour_at(4, 4).expect("a pixel");
        assert!(
            red.abs_diff(128) <= 2 && green.abs_diff(128) <= 2 && blue.abs_diff(128) <= 2,
            "half of white over black is mid grey, within a rounding step: {red} {green} {blue}"
        );
        assert_eq!(alpha, 255, "the opaque background keeps the frame opaque");
    }

    #[test]
    fn an_overlay_blends_over_the_layers_and_clearing_removes_it() {
        let mut software = Software::new(Size::new(6, 6)).expect("a software renderer");
        let translucent_red = Image::new(Size::new(2, 2), 8, [255, 0, 0, 128].repeat(4)).expect("a 2x2 image");
        let overlay = Overlay::new(Rect::new(2, 2, 2, 2), &translucent_red).expect("an overlay");
        let mut frame = OutputFrame::new();
        frame.push_damage(Rect::new(0, 0, 6, 6));
        frame.push_layer(Layer::Solid(Solid::new(
            Rect::new(0, 0, 6, 6),
            Color::from_rgba8(0, 0, 255, 255),
        )));
        frame.push_layer(Layer::Overlay(overlay));
        software.draw(&frame, Scale::IDENTITY).expect("drawn");
        let image = software.composed().expect("a readback");
        // Half red over opaque blue: red 128 from the premultiplied overlay, blue 255 * (255 - 128) / 255.
        assert_eq!(
            image.colour_at(2, 2),
            Some([128, 0, 127, 255]),
            "the overlay blends over the blue layer at its top-left pixel"
        );
        assert_eq!(
            image.colour_at(3, 3),
            Some([128, 0, 127, 255]),
            "and at its bottom-right pixel"
        );
        assert_eq!(
            image.colour_at(1, 1),
            Some([0, 0, 255, 255]),
            "the blue layer is unchanged just outside the overlay"
        );
        assert_eq!(
            image.colour_at(4, 4),
            Some([0, 0, 255, 255]),
            "and just past its far edge"
        );

        frame.clear();
        frame.push_damage(Rect::new(0, 0, 6, 6));
        frame.push_layer(Layer::Solid(Solid::new(
            Rect::new(0, 0, 6, 6),
            Color::from_rgba8(0, 0, 255, 255),
        )));
        software.draw(&frame, Scale::IDENTITY).expect("the cleared frame");
        let image = software.composed().expect("a readback");
        assert_eq!(
            image.colour_at(2, 2),
            Some([0, 0, 255, 255]),
            "clearing the frame removes the overlay"
        );
    }

    #[test]
    fn a_capture_includes_the_overlay_blended_over_the_layers() {
        let mut software = Software::new(Size::new(6, 6)).expect("a software renderer");
        let translucent_red = Image::new(Size::new(2, 2), 8, [255, 0, 0, 128].repeat(4)).expect("a 2x2 image");
        let overlay = Overlay::new(Rect::new(2, 2, 2, 2), &translucent_red).expect("an overlay");
        let mut frame = OutputFrame::new();
        frame.push_damage(Rect::new(0, 0, 6, 6));
        frame.push_layer(Layer::Solid(Solid::new(
            Rect::new(0, 0, 6, 6),
            Color::from_rgba8(0, 0, 255, 255),
        )));
        frame.push_layer(Layer::Overlay(overlay));
        software.draw(&frame, Scale::IDENTITY).expect("drawn");
        let image = software.screenshot().expect("a readback");
        assert_eq!(
            image.colour_at(2, 2),
            Some([128, 0, 127, 255]),
            "a capture shows the overlay blended over the blue layer, not the layer alone"
        );
        assert_eq!(
            image.colour_at(3, 3),
            Some([128, 0, 127, 255]),
            "and at the overlay's far corner"
        );
        assert_eq!(
            image.colour_at(1, 1),
            Some([0, 0, 255, 255]),
            "and the layer outside the overlay is unchanged"
        );
    }

    /// A frame of solid one-pixel layers, one per pixel of a `width` by `height` output,
    /// each coloured by `colour(x, y)`, damaged over the whole output.
    fn pattern_frame(width: i32, height: i32, colour: impl Fn(i32, i32) -> Color) -> OutputFrame {
        pattern_frame_damaged(width, height, Rect::new(0, 0, width as u32, height as u32), colour)
    }

    /// As [`pattern_frame`], but damaging only `damage`.
    fn pattern_frame_damaged(width: i32, height: i32, damage: Rect, colour: impl Fn(i32, i32) -> Color) -> OutputFrame {
        let mut frame = OutputFrame::new();
        frame.set_background(Color::TRANSPARENT);
        frame.push_damage(damage);
        for y in 0..height {
            for x in 0..width {
                frame.push_layer(Layer::Solid(Solid::new(Rect::new(x, y, 1, 1), colour(x, y))));
            }
        }
        frame
    }

    #[test]
    fn an_identity_view_and_matrix_leave_the_buffer_bit_identical() {
        // A translucent pattern, so a round trip through straight colour would show.
        let colour = |x: i32, y: i32| Color::from_rgba8((x * 60) as u8, (y * 60) as u8, 90, 128);
        let plain = pattern_frame(4, 4, colour);
        let mut identity = pattern_frame(4, 4, colour);
        identity.set_view(View::new(1.0, 2.0, 3.0));
        identity.set_colour_matrix(Some(ColourMatrix::IDENTITY));
        let mut software = Software::new(Size::new(4, 4)).expect("a software renderer");
        software.draw(&plain, Scale::IDENTITY).expect("drawn");
        let expected = software.screenshot().expect("a readback");
        software.draw(&identity, Scale::IDENTITY).expect("drawn");
        let actual = software.screenshot().expect("a readback");
        assert_eq!(actual.data(), expected.data(), "the identity path changes no byte");
    }

    #[test]
    fn a_two_times_magnifier_about_the_centre_is_nearest_neighbour() {
        // Output pixel x samples source floor(2 + (x + 0.5 - 2) / 2): 1, 1, 2, 2.
        let colour = |x: i32, y: i32| Color::from_rgba8((x * 60) as u8, (y * 60) as u8, 200, 255);
        let mut frame = pattern_frame(4, 4, colour);
        frame.set_view(View::new(2.0, 2.0, 2.0));
        let mut software = Software::new(Size::new(4, 4)).expect("a software renderer");
        software.draw(&frame, Scale::IDENTITY).expect("drawn");
        let image = software.screenshot().expect("a readback");
        let source = [1, 1, 2, 2];
        for y in 0..4 {
            for x in 0..4 {
                let want = [
                    (source[x as usize] * 60) as u8,
                    (source[y as usize] * 60) as u8,
                    200,
                    255,
                ];
                assert_eq!(image.colour_at(x, y), Some(want), "output pixel ({x}, {y})");
            }
        }
    }

    #[test]
    fn a_magnifier_about_an_off_centre_point_puts_that_point_in_the_middle_of_the_output() {
        // Eight pixels wide, two times, about source column 2. Output x samples
        // floor(2 + (x + 0.5 - 4) / 2), clamped to 0..=7, so the middle of the output (column 4)
        // shows source column 2.
        let colour = |x: i32, y: i32| Color::from_rgba8((x * 30) as u8, (y * 30) as u8, 200, 255);
        let mut frame = pattern_frame(8, 1, colour);
        frame.set_view(View::new(2.0, 2.0, 2.0));
        let mut software = Software::new(Size::new(8, 1)).expect("a software renderer");
        software.draw(&frame, Scale::IDENTITY).expect("drawn");
        let image = software.screenshot().expect("a readback");
        let source = [0, 0, 1, 1, 2, 2, 3, 3];
        for x in 0..8 {
            let want = [(source[x as usize] * 30) as u8, 0, 200, 255];
            assert_eq!(image.colour_at(x, 0), Some(want), "output column {x}");
        }
    }

    #[test]
    fn a_filtered_frame_that_damages_one_pixel_shows_the_same_picture_as_one_that_damages_all() {
        // The magnifier reads and rewrites the whole buffer. A frame that damages a single pixel
        // must not magnify the pixels it left alone a second time.
        let colour = |x: i32, y: i32| Color::from_rgba8((x * 60) as u8, (y * 60) as u8, 200, 255);
        let mut software = Software::new(Size::new(4, 4)).expect("a software renderer");
        let mut whole = pattern_frame(4, 4, colour);
        whole.set_view(View::new(2.0, 2.0, 2.0));
        software.draw(&whole, Scale::IDENTITY).expect("drawn");
        let first = software.screenshot().expect("a readback");
        let mut partial = pattern_frame_damaged(4, 4, Rect::new(0, 0, 1, 1), colour);
        partial.set_view(View::new(2.0, 2.0, 2.0));
        software.draw(&partial, Scale::IDENTITY).expect("drawn");
        assert_eq!(
            software.screenshot().expect("a readback").data(),
            first.data(),
            "a second magnified frame shows the same picture"
        );
    }

    /// A warm matrix with cross terms and an offset, like a night light's, and one that differs from it.
    fn warm() -> ColourMatrix {
        ColourMatrix::new([
            [1.0, 0.05, 0.0, 0.0, 0.0],
            [0.0, 0.8, 0.05, 0.0, 0.01],
            [0.0, 0.0, 0.55, 0.0, 0.0],
            [0.0, 0.0, 0.0, 1.0, 0.0],
        ])
        .expect("a finite matrix")
    }

    fn warmer() -> ColourMatrix {
        let mut rows = warm().rows;
        rows[2][2] = 0.4;
        ColourMatrix::new(rows).expect("a finite matrix")
    }

    /// A run of one colour (flat interface), a gradient, translucent pixels and empty ones: the cases the run cache and the
    /// table of byte values go through.
    fn varied_pixels() -> Vec<u8> {
        let mut bytes = Vec::new();
        for index in 0..4096_u32 {
            let pixel = match index % 64 {
                0..=19 => [0x40, 0x40, 0x48, 0xff],
                20..=29 => [(index % 251) as u8, (index % 241) as u8, (index % 239) as u8, 0xff],
                30..=39 => [0, 0, 0, 0],
                40..=49 => [0x10, 0x20, 0x30, 0x80],
                _ => [(index % 7) as u8, 0xff, (index % 13) as u8, (index % 255) as u8],
            };
            bytes.extend_from_slice(&pixel);
        }
        bytes
    }

    #[test]
    fn tinting_a_buffer_gives_each_pixel_what_tinting_it_alone_gives() {
        // Rule: the run cache and the table of byte values change the cost of the filter, never a pixel it gives.
        for matrix in [warm(), warmer()] {
            let mut buffer = varied_pixels();
            let expected: Vec<u8> = varied_pixels()
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|pixel| tint_pixel(*pixel, &matrix))
                .collect();
            tint_pixels(&mut buffer, &matrix);
            assert_eq!(buffer, expected);
        }
    }

    /// Opaque and translucent pixels, so both ways through `tint_pixel` are drawn.
    fn mixed(x: i32, y: i32) -> Color {
        Color::from_rgba8(
            (x * 50) as u8,
            (y * 50) as u8,
            180,
            if (x + y) % 2 == 0 { 255 } else { 140 },
        )
    }

    /// The buffer a renderer shows after drawing `frame` alone, damaged all over.
    fn drawn_once(frame: &OutputFrame, size: Size) -> Image {
        let mut software = Software::new(size).expect("a software renderer");
        software.draw(frame, Scale::IDENTITY).expect("drawn");
        software.screenshot().expect("a readback")
    }

    #[test]
    fn a_frame_that_keeps_the_colour_matrix_repaints_and_filters_only_its_damage() {
        // Rule: the matrix is applied pixel by pixel, so a frame drawn with the same matrix as the last one repaints its
        // damage alone and filters each of its pixels once, even where two damaged rectangles overlap.
        let size = Size::new(5, 5);
        let mut software = Software::new(size).expect("a software renderer");
        let mut whole = pattern_frame(5, 5, mixed);
        whole.set_colour_matrix(Some(warm()));
        software.draw(&whole, Scale::IDENTITY).expect("drawn");
        let first = software.screenshot().expect("a readback");
        assert_eq!(first.data(), drawn_once(&whole, size).data());
        let mut partial = pattern_frame_damaged(5, 5, Rect::new(0, 0, 3, 3), mixed);
        partial.push_damage(Rect::new(1, 1, 3, 3));
        partial.set_colour_matrix(Some(warm()));
        software.draw(&partial, Scale::IDENTITY).expect("drawn");
        assert_eq!(
            software.damage,
            [
                Rectangle::new((0, 0).into(), (3, 3).into()),
                Rectangle::new((1, 1).into(), (3, 3).into())
            ],
            "the frame repaints its damage, not the whole buffer"
        );
        assert_eq!(
            software.screenshot().expect("a readback").data(),
            first.data(),
            "every pixel is filtered once: the overlap of the two rectangles too, and none outside them again"
        );
    }

    #[test]
    fn changing_or_dropping_the_colour_matrix_repaints_the_whole_buffer() {
        let size = Size::new(4, 4);
        let mut software = Software::new(size).expect("a software renderer");
        let mut whole = pattern_frame(4, 4, mixed);
        whole.set_colour_matrix(Some(warm()));
        software.draw(&whole, Scale::IDENTITY).expect("drawn");
        let mut changed = pattern_frame_damaged(4, 4, Rect::new(0, 0, 1, 1), mixed);
        changed.set_colour_matrix(Some(warmer()));
        software.draw(&changed, Scale::IDENTITY).expect("drawn");
        let mut expected = pattern_frame(4, 4, mixed);
        expected.set_colour_matrix(Some(warmer()));
        assert_eq!(
            software.screenshot().expect("a readback").data(),
            drawn_once(&expected, size).data(),
            "a new matrix is shown everywhere, not only where the frame damaged"
        );
        software
            .draw(
                &pattern_frame_damaged(4, 4, Rect::new(0, 0, 1, 1), mixed),
                Scale::IDENTITY,
            )
            .expect("drawn");
        assert_eq!(
            software.screenshot().expect("a readback").data(),
            drawn_once(&pattern_frame(4, 4, mixed), size).data(),
            "no matrix is shown everywhere once it is dropped"
        );
    }

    #[test]
    fn round_byte_rounds_as_round_does() {
        // Every value a quarter of a step apart, and the floats on both sides of each half.
        for step in 0..=255 * 4 {
            let value = step as f32 / 4.0;
            assert_eq!(round_byte(value), value.round() as u8, "{value}");
        }
        for whole in 0..255_u16 {
            let half = f32::from(whole) + 0.5;
            for value in [half.next_down(), half, half.next_up()] {
                assert_eq!(round_byte(value), value.round() as u8, "{value}");
            }
        }
    }

    #[test]
    fn turning_the_filter_off_repaints_the_pixels_it_left_behind() {
        let colour = |x: i32, y: i32| Color::from_rgba8((x * 60) as u8, (y * 60) as u8, 200, 255);
        let mut software = Software::new(Size::new(4, 4)).expect("a software renderer");
        let mut magnified = pattern_frame(4, 4, colour);
        magnified.set_view(View::new(2.0, 2.0, 2.0));
        software.draw(&magnified, Scale::IDENTITY).expect("drawn");
        software
            .draw(
                &pattern_frame_damaged(4, 4, Rect::new(0, 0, 1, 1), colour),
                Scale::IDENTITY,
            )
            .expect("drawn");
        let mut plain = Software::new(Size::new(4, 4)).expect("a software renderer");
        plain
            .draw(&pattern_frame(4, 4, colour), Scale::IDENTITY)
            .expect("drawn");
        assert_eq!(
            software.screenshot().expect("a readback").data(),
            plain.screenshot().expect("a readback").data(),
            "the unmagnified scene is shown everywhere, not only where the frame damaged"
        );
    }

    #[test]
    fn an_invert_matrix_keeps_alpha_and_inverts_straight_colour() {
        // Straight grey 64 at alpha 128. The expected result is computed from the buffer's
        // own premultiplied value, so pixman's rounding is not guessed at.
        let mut frame = pattern_frame(1, 1, |_, _| Color::from_rgba8(64, 64, 64, 128));
        let plain = {
            let mut software = Software::new(Size::new(1, 1)).expect("a software renderer");
            software.draw(&frame, Scale::IDENTITY).expect("drawn");
            software
                .screenshot()
                .expect("a readback")
                .colour_at(0, 0)
                .expect("a pixel")
        };
        let invert = ColourMatrix::new([
            [-1.0, 0.0, 0.0, 0.0, 1.0],
            [0.0, -1.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, -1.0, 0.0, 1.0],
            [0.0, 0.0, 0.0, 1.0, 0.0],
        ])
        .expect("a finite matrix");
        frame.set_colour_matrix(Some(invert));
        let mut software = Software::new(Size::new(1, 1)).expect("a software renderer");
        software.draw(&frame, Scale::IDENTITY).expect("drawn");
        let got = software
            .screenshot()
            .expect("a readback")
            .colour_at(0, 0)
            .expect("a pixel");
        assert_eq!(got[3], plain[3], "alpha is kept");
        let alpha = f32::from(plain[3]) / 255.0;
        let straight = f32::from(plain[0]) / 255.0 / alpha;
        let want = ((1.0 - straight) * alpha * 255.0).round() as i32;
        for (channel, &value) in got.iter().enumerate().take(3) {
            assert!(
                (i32::from(value) - want).abs() <= 1,
                "channel {channel}: got {value} want about {want}"
            );
        }
    }

    #[test]
    fn a_transparent_pixel_stays_transparent_under_an_offset() {
        // Rule: a pixel with zero alpha is left alone by the colour matrix, so an offset
        // row cannot make empty space visible.
        let mut frame = pattern_frame(2, 2, |_, _| Color::TRANSPARENT);
        frame.set_colour_matrix(ColourMatrix::new([
            [1.0, 0.0, 0.0, 0.0, 0.5],
            [0.0, 1.0, 0.0, 0.0, 0.5],
            [0.0, 0.0, 1.0, 0.0, 0.5],
            [0.0, 0.0, 0.0, 1.0, 0.5],
        ]));
        let mut software = Software::new(Size::new(2, 2)).expect("a software renderer");
        software.draw(&frame, Scale::IDENTITY).expect("drawn");
        let image = software.screenshot().expect("a readback");
        for y in 0..2 {
            for x in 0..2 {
                assert_eq!(image.colour_at(x, y), Some([0, 0, 0, 0]), "pixel ({x}, {y})");
            }
        }
    }

    /// Rule: a corner radius clips a layer to a rounded rectangle, so the corner shows the
    /// background behind it, as GLES draws it (`a_corner_radius_reveals_the_background`).
    #[test]
    fn a_rounded_solid_reveals_the_background_at_its_corners() {
        let mut frame = OutputFrame::new();
        frame.set_background(Color::from_rgba8(0, 0, 255, 255));
        frame.push_damage(Rect::new(0, 0, 64, 64));
        let mut solid = Solid::new(Rect::new(8, 8, 48, 48), Color::from_rgba8(255, 0, 0, 255));
        solid.corner_radius = 12.0;
        frame.push_layer(Layer::Solid(solid));
        let mut software = Software::new(Size::new(64, 64)).expect("a software renderer");
        software.draw(&frame, Scale::IDENTITY).expect("drawn");
        let image = software.screenshot().expect("a readback");
        assert_eq!(
            image.colour_at(9, 9),
            Some([0, 0, 255, 255]),
            "the corner is the background"
        );
        assert_eq!(
            image.colour_at(32, 32),
            Some([255, 0, 0, 255]),
            "the centre is the layer"
        );
        assert_eq!(
            image.colour_at(32, 9),
            Some([255, 0, 0, 255]),
            "the top edge is still the layer"
        );
        assert_eq!(
            image.colour_at(9, 32),
            Some([255, 0, 0, 255]),
            "the left edge is still the layer"
        );
    }

    /// Rule: a client's pixels are clipped by the same rounded rectangle, so a rounded window
    /// shows the background at its corners and its own pixels everywhere else.
    #[test]
    fn a_rounded_surface_clips_the_client_pixels_and_keeps_the_middle() {
        let image = Image::new(Size::new(16, 16), 64, [200, 100, 50, 255].repeat(16 * 16)).expect("an image");
        let mut layer = snapshot_layer(image, Rect::new(0, 0, 16, 16));
        let Layer::Surface(surface) = &mut layer else {
            unreachable!("snapshot_layer builds a surface");
        };
        surface.corner_radius = 6.0;
        let mut frame = OutputFrame::new();
        frame.set_background(Color::from_rgba8(0, 0, 255, 255));
        frame.push_damage(Rect::new(0, 0, 16, 16));
        frame.push_layer(layer);
        let mut software = Software::new(Size::new(16, 16)).expect("a software renderer");
        software.draw(&frame, Scale::IDENTITY).expect("drawn");
        let drawn = software.screenshot().expect("a readback");
        assert_eq!(
            drawn.colour_at(0, 0),
            Some([0, 0, 255, 255]),
            "the corner shows the background"
        );
        assert_eq!(
            drawn.colour_at(8, 8),
            Some([200, 100, 50, 255]),
            "the middle is the client's pixel"
        );
        assert_eq!(
            drawn.colour_at(0, 8),
            Some([200, 100, 50, 255]),
            "the left edge is the client's pixel"
        );
    }

    /// Rule: the radius is logical, so at scale 2 a radius of 3 cuts the same corner as a radius
    /// of 6 physical pixels, the GLES `radius = corner * scale` rule.
    #[test]
    fn a_corner_radius_is_logical_and_scales_with_the_output() {
        let mut frame = OutputFrame::new();
        frame.set_background(Color::from_rgba8(0, 0, 255, 255));
        frame.push_damage(Rect::new(0, 0, 16, 16));
        let mut solid = Solid::new(Rect::new(4, 4, 12, 12), Color::from_rgba8(255, 0, 0, 255));
        solid.corner_radius = 3.0;
        frame.push_layer(Layer::Solid(solid));
        let mut software = Software::new(Size::new(32, 32)).expect("a software renderer at scale 2");
        software.draw(&frame, Scale::from_percent(200)).expect("drawn");
        let image = software.screenshot().expect("a readback");
        assert_eq!(
            image.colour_at(8, 8),
            Some([0, 0, 255, 255]),
            "the physical corner is the background"
        );
        assert_eq!(
            image.colour_at(16, 16),
            Some([255, 0, 0, 255]),
            "the physical centre is the layer"
        );
    }

    /// Failure mode: a radius bigger than half a side is clamped to a circle, never a shape that
    /// runs past its own rectangle.
    #[test]
    fn an_oversized_radius_is_clamped_to_a_circle() {
        let mut frame = OutputFrame::new();
        frame.set_background(Color::from_rgba8(0, 0, 255, 255));
        frame.push_damage(Rect::new(0, 0, 16, 16));
        let mut solid = Solid::new(Rect::new(0, 0, 16, 16), Color::from_rgba8(255, 0, 0, 255));
        solid.corner_radius = 100.0;
        frame.push_layer(Layer::Solid(solid));
        let mut software = Software::new(Size::new(16, 16)).expect("a software renderer");
        software.draw(&frame, Scale::IDENTITY).expect("drawn");
        let image = software.screenshot().expect("a readback");
        assert_eq!(
            image.colour_at(0, 0),
            Some([0, 0, 255, 255]),
            "the corner of the square is outside the circle"
        );
        assert_eq!(
            image.colour_at(8, 0),
            Some([255, 0, 0, 255]),
            "the top is on the circle's edge, inside"
        );
        assert_eq!(image.colour_at(8, 8), Some([255, 0, 0, 255]), "the centre is the layer");
    }
}
