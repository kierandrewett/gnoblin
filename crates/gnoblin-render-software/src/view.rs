//! Draws a subtree of a scene through a camera into an offscreen image.
//!
//! [`render_view`] is the primitive behind a View node, a capture and a headset
//! eye. It is CPU-only and deterministic: the same scene, camera and buffers give
//! byte-identical pixels, which is what makes it usable as a test oracle.
//!
//! # Coordinates
//!
//! The subtree's world is the root's plane: a point at the root's bounds
//! coordinates is at that position in the view's world, and every node below the
//! root is placed by the scene's own transforms relative to it. Ancestors above
//! the root are not drawn and do not move the view.
//!
//! The camera looks down negative z in its own space, as a scene camera does.
//! Scene y grows downwards, so a point below the centre has a larger eye `y`, and
//! an OpenXR `up` angle is a negative eye `y` in this space. A node is drawn at
//! pixel `(x, y)` when the pixel centre maps back into the node's bounds on its
//! own plane, at an eye depth between `near` and `far`.
//!
//! # Drawing rules
//!
//! - Nodes are drawn depth-first in tree order: a node first, then its children in
//!   order, so a later sibling is on top of an earlier one.
//! - A node draws the pixels its buffer supplies. A node with no buffer draws
//!   nothing, but its children still draw.
//! - An invisible node below the root, a node whose composed opacity is zero, and a node whose
//!   projection is not finite or not invertible take their whole subtree with them. The root itself
//!   draws though it is invisible: hidden keeps a window out of its own place on screen (a window on a
//!   workspace no output shows), not out of a View that shows it, which draws its last buffer.
//! - A node's opacity is multiplied by the opacity of every node from the root down
//!   to it, and blends its pixels over what is below, straight alpha.
//! - A node under a clipping ancestor is drawn only where the pixel centre lies in
//!   that ancestor's bounds, on the ancestor's own plane under the same camera.
//! - A node's look around its pixels, when the caller gives one ([`crate::render_rig_dressed`]), is drawn with them as a
//!   GPU renderer draws a layer: its drop shadows under its pixels, its pixels cut to its rounded corners, its borders
//!   over them, and a window's ring of borders over its children. Each piece is drawn in the node's plane
//!   ([`crate::dress`]) and placed like the node's pixels, so under an orthographic camera of one unit to the pixel a
//!   window's View matches the window on the output.
//! - The image starts opaque black, like [`Image::blank`].
//!
//! # Status
//!
//! The compositor draws a View node with it when the active renderer is the software one (`Composer::draw_view` in
//! `gnoblin-backend`), a View's capture and its PipeWire stream read the picture it makes, and the XR extension reads
//! it through the capture protocol. It is software rasterisation only: no GPU and no DMA-BUF. A renderer that draws a
//! View on the GPU (GLES) draws the same subtree from a
//! `ViewScene`, and this module is the reference it is compared against (`view_gpu_tests.rs` in `gnoblin-backend`).
//! [`eye_pixel_matrix`] states the camera as one matrix both paths place a node with. `tests/view_cost.rs` is the CPU
//! profile; the numbers for both paths are in `view_gpu_tests.rs` in `gnoblin-backend`.

use std::ops::Range;
use std::sync::Arc;

use gnoblin_render::{Scene, YieldingPick};
use gnoblin_types::{NodeId, PointF, Rect, RectF, Scale, Size, Vec3};

use gnoblin_render_frame::image::Image;

use crate::dress::{Corners, Dressing, Piece};

/// A camera's pose and projection in the subtree's world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewCamera {
    /// Where the camera sits, in the view's world units (pixels for a flat scene).
    pub position: Vec3,
    /// The camera's rotation about each axis, in radians, applied as `Rz · Ry · Rx`
    /// like a node's rotation.
    pub rotation: Vec3,
    /// How points are projected onto the image.
    pub projection: ViewProjection,
    /// The nearest eye depth drawn, greater than zero.
    pub near: f64,
    /// The farthest eye depth drawn, greater than `near`.
    pub far: f64,
}

/// How a [`ViewCamera`] projects its subtree onto the image.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ViewProjection {
    /// One world unit is one pixel, and depth does not change a node's size.
    /// The camera's position is the image's centre.
    Orthographic,
    /// A symmetric perspective with this vertical field of view in degrees, strictly
    /// between 0 and 180. The horizontal field follows the image's aspect ratio.
    Perspective {
        /// The vertical field of view in degrees.
        vertical_fov_degrees: f64,
    },
    /// An off-axis perspective from four half-angles in radians, as OpenXR reports
    /// one eye's field of view. `left` is negative and `down` is negative for a
    /// symmetric view; any values with `left < right` and `down < up` are accepted.
    Fov {
        /// The left half-angle in radians.
        left: f64,
        /// The right half-angle in radians.
        right: f64,
        /// The upper half-angle in radians.
        up: f64,
        /// The lower half-angle in radians.
        down: f64,
    },
}

/// A rendered view: RGBA8, straight alpha, top left first.
#[derive(Clone, Debug)]
pub struct ViewImage {
    image: Image,
}

impl ViewImage {
    /// A picture made elsewhere in this crate, as a rendered view.
    pub(crate) fn from_image(image: Image) -> Self {
        Self { image }
    }

    /// The image's size in pixels.
    #[must_use]
    pub fn size(&self) -> Size {
        self.image.size()
    }

    /// The bytes of one row, in RGBA8.
    #[must_use]
    pub fn stride(&self) -> usize {
        self.image.stride()
    }

    /// The pixels, row by row.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        self.image.data()
    }

    /// The colour of one pixel in RGBA8, or `None` outside the image.
    #[must_use]
    pub fn pixel(&self, x: i32, y: i32) -> Option<[u8; 4]> {
        self.image.colour_at(x, y)
    }

    /// The rendered image, for a compositor that draws it.
    #[must_use]
    pub fn image(&self) -> &Image {
        &self.image
    }

    /// The rendered image, shared, so the compositor can hold it as a snapshot.
    #[must_use]
    pub fn into_image(self) -> Arc<Image> {
        Arc::new(self.image)
    }
}

/// The matrix that carries a point of the subtree's world to the image of `size` through `camera`, for a renderer that
/// draws on the GPU: the image's pixel coordinates times the homogeneous divisor in `x` and `y` (pixel `(x, y)` is
/// `(X, Y) / W`, top-left first, as [`render_view`] counts them), the clip depth in `z` and the divisor in `w`.
///
/// The clip depth maps the eye depths `near..far` onto `-1..1` the way OpenGL does, so a point nearer than `near` or
/// farther than `far` is outside the volume a GPU clips to, which is the depth range [`render_view`] draws. The
/// matrix is the same one the per-pixel rule uses, so the two renderers cannot disagree about where a node lands.
///
/// `None` where [`render_view`] draws a blank image: a size with no pixels, depths that are not finite with
/// `0 < near < far`, or a projection that cannot draw.
#[must_use]
pub fn eye_pixel_matrix(camera: &ViewCamera, size: Size) -> Option<gnoblin_render::Mat4> {
    let depths_valid =
        camera.near.is_finite() && camera.far.is_finite() && camera.near > 0.0 && camera.far > camera.near;
    if size.width == 0 || size.height == 0 || !depths_valid {
        return None;
    }
    let rows = projection_rows(camera.projection, size)?;
    let (near, far) = (camera.near, camera.far);
    // A flat projection's divisor is the homogeneous coordinate itself; a perspective one divides by the eye depth.
    let flat = rows[2] == [0.0, 0.0, 0.0, 1.0];
    let depth_row = if flat {
        [0.0, 0.0, -2.0 / (far - near), -(far + near) / (far - near)]
    } else {
        [0.0, 0.0, -(far + near) / (far - near), -2.0 * far * near / (far - near)]
    };
    let projection = [rows[0], rows[1], depth_row, rows[2]];
    let matrix = gnoblin_render::Mat4 {
        m: mul4(&projection, &eye_matrix(camera)),
    };
    matrix.is_finite().then_some(matrix)
}

/// Draws the subtree rooted at `root` through `camera` into an image of `size`, on opaque black.
///
/// `buffers` supplies a node's pixels by its id, in RGBA8 straight alpha. A node the
/// lookup does not supply draws nothing. The image is scaled to the node's bounds,
/// so a buffer of any size covers the node exactly.
///
/// A missing root, a zero-sized image or a camera that cannot project draws a blank
/// image rather than failing: the caller always gets pixels of the size it asked for.
pub fn render_view<'a, F>(scene: &Scene, root: NodeId, camera: &ViewCamera, size: Size, buffers: F) -> ViewImage
where
    F: Fn(NodeId) -> Option<&'a Image>,
{
    let eye = Eye {
        logical: size,
        scale: 1.0,
        pixels: size,
    };
    render_with_scan(scene, root, camera, eye, &buffers, &|_| None, true, false, true)
}

/// The image one camera draws: the camera's view of a picture of `logical` size, drawn with `scale` pixels to the
/// logical pixel into an image of `pixels`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Eye {
    pub(crate) logical: Size,
    pub(crate) scale: f64,
    pub(crate) pixels: Size,
}

/// The size in pixels of a picture of `size` logical pixels drawn at `scale`, as an output places a rectangle of that
/// size at its origin: each side rounded.
#[must_use]
pub fn pixel_size(size: Size, scale: Scale) -> Size {
    let side = |logical: u32| (f64::from(logical) * scale.as_f64()).round() as u32;
    Size::new(side(size.width), side(size.height))
}

/// [`render_view`] on a transparent image when `transparent`: what no node covers keeps alpha 0, and a node's pixels
/// blend over what is below them by both alphas, still straight. `dressings` gives a node's look around its pixels
/// ([`Dressing`]), drawn with them.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_eye<'a>(
    scene: &Scene,
    root: NodeId,
    camera: &ViewCamera,
    eye: Eye,
    buffers: &dyn Fn(NodeId) -> Option<&'a Image>,
    dressings: &dyn Fn(NodeId) -> Option<&'a Dressing>,
    transparent: bool,
    root_opacity: bool,
) -> ViewImage {
    render_with_scan(
        scene,
        root,
        camera,
        eye,
        buffers,
        dressings,
        true,
        transparent,
        root_opacity,
    )
}

/// [`render_eye`], with `restrict_scan` saying whether a node's pixels are looked for only where its bounds project.
/// The two give the same picture; the unrestricted scan is the definition the restriction is tested against.
#[allow(clippy::too_many_arguments)]
fn render_with_scan<'a>(
    scene: &Scene,
    root: NodeId,
    camera: &ViewCamera,
    eye: Eye,
    buffers: &dyn Fn(NodeId) -> Option<&'a Image>,
    dressings: &dyn Fn(NodeId) -> Option<&'a Dressing>,
    restrict_scan: bool,
    transparent: bool,
    root_opacity: bool,
) -> ViewImage {
    let size = eye.pixels;
    // The camera projects onto the logical picture; each logical pixel is `scale` pixels of the image.
    let rows = projection_rows(camera.projection, eye.logical).map(|mut rows| {
        for row in &mut rows[..2] {
            for cell in row.iter_mut() {
                *cell *= eye.scale;
            }
        }
        rows
    });
    let depths_valid =
        camera.near.is_finite() && camera.far.is_finite() && camera.near > 0.0 && camera.far > camera.near;
    let (Some(rows), true) = (rows, depths_valid) else {
        return ViewImage {
            image: empty_picture(size, transparent),
        };
    };
    if size.width == 0 || size.height == 0 {
        return ViewImage {
            image: empty_picture(size, transparent),
        };
    }
    let stride = size.width as usize * 4;
    let clear = if transparent { [0_u8; 4] } else { [0_u8, 0, 0, 255] };
    let mut pixels = clear.repeat(size.width as usize * size.height as usize);
    let context = ViewContext {
        scene,
        root,
        eye: eye_matrix(camera),
        rows,
        near: camera.near,
        far: camera.far,
        size,
        restrict_scan,
        root_opacity,
    };
    let lookups = Lookups { buffers, dressings };
    draw_node(&context, &lookups, root, 1.0, &mut Vec::new(), &mut pixels);
    let image = Image::new(size, stride, pixels).expect("the pixel buffer is sized for the image");
    ViewImage { image }
}

/// The picture of `size` nothing has drawn on: opaque black ([`Image::blank`]), or clear when `transparent`. A size with
/// no pixels has nothing to clear.
pub(crate) fn empty_picture(size: Size, transparent: bool) -> Image {
    if !transparent || size.width == 0 || size.height == 0 {
        return Image::blank(size);
    }
    let stride = size.width as usize * 4;
    Image::new(size, stride, vec![0; stride * size.height as usize]).expect("the pixel buffer is sized for the image")
}

/// Shared state for one render: the camera, the projection and the output size.
struct ViewContext<'s> {
    scene: &'s Scene,
    root: NodeId,
    /// The world-to-eye matrix of the camera, row-major, homogeneous.
    eye: [[f64; 4]; 4],
    /// The eye-to-homogeneous-pixel rows `[X, Y, W]` over `(a, b, c, w)`.
    rows: [[f64; 4]; 3],
    near: f64,
    far: f64,
    size: Size,
    /// Whether a node's pixels are looked for only in the part of the image its bounds project onto, which is what a
    /// render does. A test turns it off to compare the result with the scan of the whole image the restriction replaces.
    restrict_scan: bool,
    /// Whether the root's own opacity applies. A window's picture leaves it out: the picture is the window as it is,
    /// not as the plugin shows it now.
    root_opacity: bool,
}

/// A node's plane mapped to pixels, both ways.
#[derive(Clone, Copy)]
struct PlaneMap {
    /// The eye matrix of the node's plane, so `eye = eye_rows · (u, v, 0, 1)`.
    eye: [[f64; 4]; 4],
    /// The plane-to-pixel homography: `(X, Y, W) = forward · (u, v, 1)` and the pixel is `(X, Y) / W`.
    forward: [[f64; 3]; 3],
    /// Inverse of the plane-to-pixel homography: `(u, v, 1) ∝ inverse · (px, py, 1)`.
    inverse: [[f64; 3]; 3],
}

impl PlaneMap {
    /// The map for node `id`, or `None` when its projection is not finite or not
    /// invertible, which removes the node and its subtree.
    fn new(scene: &Scene, root: NodeId, id: NodeId, eye_matrix: &[[f64; 4]; 4], rows: &[[f64; 4]; 3]) -> Option<Self> {
        let world = scene.subtree_matrix(root, id)?.m;
        let eye = mul4(eye_matrix, &world);
        if !eye.iter().flatten().all(|value| value.is_finite()) {
            return None;
        }
        // The plane's z is zero, so the columns of the homography are u, v and 1.
        let mut forward = [[0.0; 3]; 3];
        for (k, row) in rows.iter().enumerate() {
            for (column, source) in [0, 1, 3].into_iter().enumerate() {
                forward[k][column] = (0..4).map(|j| row[j] * eye[j][source]).sum();
            }
        }
        let inverse = invert3(&forward)?;
        Some(Self { eye, forward, inverse })
    }

    /// The plane point under the pixel centre `(x, y)`, or `None` when the pixel
    /// does not map onto the plane.
    fn locate(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let point = [x, y, 1.0];
        let dot = |row: &[f64; 3]| row[0] * point[0] + row[1] * point[1] + row[2] * point[2];
        let scale = dot(&self.inverse[2]);
        if !scale.is_finite() || scale == 0.0 {
            return None;
        }
        Some((dot(&self.inverse[0]) / scale, dot(&self.inverse[1]) / scale))
    }

    /// The columns and rows of the image that can hold a pixel centre of `bounds`, as half-open ranges.
    ///
    /// The plane-to-pixel map is a homography, so while the four corners of `bounds` are all on one side of the
    /// camera's plane (their `W` has one sign) the rectangle's image is the convex quadrilateral of the projected
    /// corners, and every pixel centre that maps back into `bounds` lies in its bounding box. The box is widened by a
    /// pixel so rounding at its edge never drops a pixel the exact test would draw. When a corner is on the camera's
    /// plane, behind it, or does not project to a finite pixel, the rectangle reaches the horizon and the whole image
    /// is scanned, which is what the exact per-pixel test then decides.
    fn pixel_span(&self, bounds: RectF, size: Size) -> (Range<u32>, Range<u32>) {
        let whole = (0..size.width, 0..size.height);
        let (left, top) = (bounds.x, bounds.y);
        let (right, bottom) = (left + bounds.width, top + bounds.height);
        let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        let mut side = 0.0_f64;
        for (u, v) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
            let at = |row: &[f64; 3]| row[0] * u + row[1] * v + row[2];
            let w = at(&self.forward[2]);
            if !w.is_finite() || w == 0.0 || (side != 0.0 && w.signum() != side) {
                return whole;
            }
            side = w.signum();
            let (x, y) = (at(&self.forward[0]) / w, at(&self.forward[1]) / w);
            if !x.is_finite() || !y.is_finite() {
                return whole;
            }
            low = [low[0].min(x), low[1].min(y)];
            high = [high[0].max(x), high[1].max(y)];
        }
        let span = |low: f64, high: f64, limit: u32| {
            let start = (low.floor() - 1.0).clamp(0.0, f64::from(limit));
            let end = (high.ceil() + 1.0).clamp(0.0, f64::from(limit));
            start as u32..end as u32
        };
        (span(low[0], high[0], size.width), span(low[1], high[1], size.height))
    }

    /// The eye depth of the plane point `(u, v)`: positive in front of the camera.
    fn depth(&self, u: f64, v: f64) -> Option<f64> {
        let at = |row: usize| self.eye[row][0] * u + self.eye[row][1] * v + self.eye[row][3];
        let w = at(3);
        let depth = -at(2) / w;
        (w != 0.0 && depth.is_finite()).then_some(depth)
    }
}

/// A clipping ancestor: its children draw only where the pixel centre lies in its
/// bounds on its own plane, in front of the camera.
#[derive(Clone, Copy)]
struct Clipper {
    plane: PlaneMap,
    bounds: Rect,
}

impl Clipper {
    fn admits(&self, x: f64, y: f64) -> bool {
        self.plane.locate(x, y).is_some_and(|(u, v)| {
            inside(self.bounds.to_f64(), u, v) && self.plane.depth(u, v).is_some_and(|depth| depth > 0.0)
        })
    }
}

/// Where a render finds a node's pixels and its look around them.
struct Lookups<'l, 'a> {
    buffers: &'l dyn Fn(NodeId) -> Option<&'a Image>,
    dressings: &'l dyn Fn(NodeId) -> Option<&'a Dressing>,
}

/// Draws `id` and then its children in order, so a later sibling paints over an
/// earlier one. A child with `behind` set paints before `id`'s own content, so `id` covers it
/// where `id` is opaque. `parent_opacity` is the product of the opacity above `id`.
///
/// A node with a look ([`Dressing`]) draws it in the order a GPU renderer draws its layer: its drop shadows, then its
/// background and inset shadows and its pixels, cut to its rounded corners, then its own borders; a window's ring of
/// borders follows its children.
fn draw_node(
    ctx: &ViewContext<'_>,
    lookups: &Lookups<'_, '_>,
    id: NodeId,
    parent_opacity: f64,
    clips: &mut Vec<Clipper>,
    pixels: &mut [u8],
) {
    if id != ctx.root && ctx.scene.visible(id) != Some(true) {
        return;
    }
    let Some(transform) = ctx.scene.transform(id) else {
        return;
    };
    let own = if id == ctx.root && !ctx.root_opacity {
        1.0
    } else {
        f64::from(transform.opacity)
    };
    let opacity = parent_opacity * own;
    if !opacity.is_finite() || opacity <= 0.0 {
        return;
    }
    let Some(plane) = PlaneMap::new(ctx.scene, ctx.root, id, &ctx.eye, &ctx.rows) else {
        return;
    };
    let Some(bounds) = ctx.scene.bounds(id) else {
        return;
    };
    let clipping = ctx.scene.clip(id) == Some(true);
    if clipping {
        clips.push(Clipper { plane, bounds });
    }
    let children = ctx.scene.children(id).unwrap_or(&[]);
    for child in children.iter().filter(|child| ctx.scene.behind(**child) == Some(true)) {
        draw_node(ctx, lookups, *child, opacity, clips, pixels);
    }
    if clipping {
        clips.pop();
    }
    let dressing = (lookups.dressings)(id);
    let pieces = |pick: fn(&Dressing) -> Option<&Piece>| dressing.and_then(pick);
    if let Some(source) = (lookups.buffers)(id) {
        let corners = dressing.and_then(|dressing| dressing.corners.as_ref());
        paint_piece(
            ctx,
            &plane,
            pieces(|dressing| dressing.shadows.as_ref()),
            opacity,
            (clips, None),
            pixels,
        );
        paint_piece(
            ctx,
            &plane,
            pieces(|dressing| dressing.under.as_ref()),
            opacity,
            (clips, corners),
            pixels,
        );
        paint(
            ctx,
            &plane,
            bounds.to_f64(),
            Texels::Straight(source),
            opacity,
            (clips, corners),
            pixels,
        );
        paint_piece(
            ctx,
            &plane,
            pieces(|dressing| dressing.over.as_ref()),
            opacity,
            (clips, None),
            pixels,
        );
    }
    if clipping {
        clips.push(Clipper { plane, bounds });
    }
    for child in children.iter().filter(|child| ctx.scene.behind(**child) != Some(true)) {
        draw_node(ctx, lookups, *child, opacity, clips, pixels);
    }
    if clipping {
        clips.pop();
    }
    paint_piece(
        ctx,
        &plane,
        pieces(|dressing| dressing.ring.as_ref()),
        opacity,
        (clips, None),
        pixels,
    );
}

/// [`paint`] of a piece of a node's look, when there is one.
fn paint_piece(
    ctx: &ViewContext<'_>,
    plane: &PlaneMap,
    piece: Option<&Piece>,
    opacity: f64,
    cut: (&[Clipper], Option<&Corners>),
    pixels: &mut [u8],
) {
    if let Some(piece) = piece {
        paint(
            ctx,
            plane,
            piece.area,
            Texels::Premultiplied(&piece.image),
            opacity,
            cut,
            pixels,
        );
    }
}

/// A picture the rig draws over a rectangle of a node's plane: a node's own pixels, straight alpha, or a piece of its look,
/// premultiplied.
#[derive(Clone, Copy)]
enum Texels<'i> {
    Straight(&'i Image),
    Premultiplied(&'i Image),
}

/// Blends a picture over the output for every pixel centre that maps into `bounds` of a node's plane, in front of the
/// camera and inside every clipping ancestor, and inside `corners` by its coverage when it is given.
fn paint(
    ctx: &ViewContext<'_>,
    plane: &PlaneMap,
    bounds: RectF,
    texels: Texels<'_>,
    opacity: f64,
    cut: (&[Clipper], Option<&Corners>),
    pixels: &mut [u8],
) {
    let (clips, corners) = cut;
    let (source, premultiplied) = match texels {
        Texels::Straight(image) => (image, false),
        Texels::Premultiplied(image) => (image, true),
    };
    let source_size = source.size();
    if source_size.width == 0 || source_size.height == 0 || bounds.width <= 0.0 || bounds.height <= 0.0 {
        return;
    }
    let row = ctx.size.width as usize * 4;
    let (columns, rows) = if ctx.restrict_scan {
        plane.pixel_span(bounds, ctx.size)
    } else {
        (0..ctx.size.width, 0..ctx.size.height)
    };
    for y in rows {
        for x in columns.clone() {
            let (px, py) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
            let Some((u, v)) = plane.locate(px, py) else {
                continue;
            };
            if !inside(bounds, u, v) {
                continue;
            }
            if !plane
                .depth(u, v)
                .is_some_and(|depth| depth >= ctx.near && depth <= ctx.far)
            {
                continue;
            }
            if !clips.iter().all(|clip| clip.admits(px, py)) {
                continue;
            }
            let sx = texel(u, bounds.x, bounds.width, source_size.width);
            let sy = texel(v, bounds.y, bounds.height, source_size.height);
            let Some(colour) = source.colour_at(sx, sy) else {
                continue;
            };
            let share = opacity * corners.map_or(1.0, |corners| corners.coverage(u, v));
            let alpha = f64::from(colour[3]) / 255.0 * share;
            if alpha <= 0.0 {
                continue;
            }
            // The colour the pixel takes, already weighted by its alpha.
            let above = |channel: usize| {
                if premultiplied {
                    f64::from(colour[channel]) * share
                } else {
                    f64::from(colour[channel]) * alpha
                }
            };
            let index = y as usize * row + x as usize * 4;
            if pixels[index + 3] == 255 {
                // Over an opaque pixel: the plain mix, and the pixel stays opaque.
                for channel in 0..3 {
                    let below = f64::from(pixels[index + channel]);
                    pixels[index + channel] = (above(channel) + below * (1.0 - alpha)).round().clamp(0.0, 255.0) as u8;
                }
                continue;
            }
            // Over a pixel of a transparent picture: straight alpha over straight alpha.
            let below_alpha = f64::from(pixels[index + 3]) / 255.0;
            let covered = alpha + below_alpha * (1.0 - alpha);
            if covered <= 0.0 {
                continue;
            }
            for channel in 0..3 {
                let below = f64::from(pixels[index + channel]);
                let mixed = (above(channel) + below * below_alpha * (1.0 - alpha)) / covered;
                pixels[index + channel] = mixed.round().clamp(0.0, 255.0) as u8;
            }
            pixels[index + 3] = (covered * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// Whether a plane point lies in the half-open bounds of a rectangle.
fn inside(bounds: RectF, u: f64, v: f64) -> bool {
    u >= bounds.x && u < bounds.x + bounds.width && v >= bounds.y && v < bounds.y + bounds.height
}

/// The texel index of a plane coordinate across a rectangle, clamped to the buffer.
fn texel(coordinate: f64, origin: f64, extent: f64, texels: u32) -> i32 {
    let scaled = ((coordinate - origin) / extent * f64::from(texels)).floor();
    scaled.clamp(0.0, f64::from(texels - 1)) as i32
}

/// The world-to-eye matrix of a camera: the inverse of its pose, so a point at the
/// camera's position maps to the origin and the camera looks down negative z.
fn eye_matrix(camera: &ViewCamera) -> [[f64; 4]; 4] {
    let rotation = rotation_matrix(camera.rotation);
    let position = [camera.position.x, camera.position.y, camera.position.z];
    let mut eye = [[0.0; 4]; 4];
    for (i, row) in eye.iter_mut().take(3).enumerate() {
        // The inverse of a rotation is its transpose.
        for (j, cell) in row.iter_mut().take(3).enumerate() {
            *cell = rotation[j][i];
        }
        row[3] = -(0..3).map(|j| rotation[j][i] * position[j]).sum::<f64>();
    }
    eye[3][3] = 1.0;
    eye
}

/// The eye-to-pixel rows `[X, Y, W]` over the homogeneous eye point `(a, b, c, w)`,
/// where the eye point is `(a, b, c) / w`, the depth is `-c / w` and the pixel is
/// `(X, Y) / W`. `None` for a projection that cannot draw.
fn projection_rows(projection: ViewProjection, size: Size) -> Option<[[f64; 4]; 3]> {
    let width = f64::from(size.width);
    let height = f64::from(size.height);
    let rows = match projection {
        ViewProjection::Orthographic => [
            [1.0, 0.0, 0.0, width / 2.0],
            [0.0, 1.0, 0.0, height / 2.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
        ViewProjection::Perspective { vertical_fov_degrees } => {
            if !(vertical_fov_degrees > 0.0 && vertical_fov_degrees < 180.0) {
                return None;
            }
            // Square pixels: one focal length for both axes.
            let focal = (height / 2.0) / (vertical_fov_degrees.to_radians() / 2.0).tan();
            [
                [focal, 0.0, -width / 2.0, 0.0],
                [0.0, focal, -height / 2.0, 0.0],
                [0.0, 0.0, -1.0, 0.0],
            ]
        }
        ViewProjection::Fov { left, right, up, down } => {
            let (tan_left, tan_right, tan_up, tan_down) = (left.tan(), right.tan(), up.tan(), down.tan());
            let (across, down_span) = (tan_right - tan_left, tan_up - tan_down);
            if !(across > 0.0 && down_span > 0.0 && across.is_finite() && down_span.is_finite()) {
                return None;
            }
            // The top edge is eye y = -tan(up) · depth, so `up` is a negative eye y.
            [
                [width / across, 0.0, width * tan_left / across, 0.0],
                [0.0, height / down_span, -height * tan_up / down_span, 0.0],
                [0.0, 0.0, -1.0, 0.0],
            ]
        }
    };
    Some(rows)
}

/// The camera rotation `Rz · Ry · Rx`, in radians about each axis.
pub(crate) fn rotation_matrix(radians: Vec3) -> [[f64; 3]; 3] {
    let (sin_x, cos_x) = radians.x.sin_cos();
    let (sin_y, cos_y) = radians.y.sin_cos();
    let (sin_z, cos_z) = radians.z.sin_cos();
    let rx = [[1.0, 0.0, 0.0], [0.0, cos_x, -sin_x], [0.0, sin_x, cos_x]];
    let ry = [[cos_y, 0.0, sin_y], [0.0, 1.0, 0.0], [-sin_y, 0.0, cos_y]];
    let rz = [[cos_z, -sin_z, 0.0], [sin_z, cos_z, 0.0], [0.0, 0.0, 1.0]];
    mul3(&mul3(&rz, &ry), &rx)
}

fn mul3(a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let mut out = [[0.0; 3]; 3];
    for (i, row) in out.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    out
}

fn mul4(a: &[[f64; 4]; 4], b: &[[f64; 4]; 4]) -> [[f64; 4]; 4] {
    let mut out = [[0.0; 4]; 4];
    for (i, row) in out.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = (0..4).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    out
}

/// The inverse of a 3 by 3 matrix, or `None` when it is singular.
pub(crate) fn invert3(m: &[[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    if !det.is_finite() || det == 0.0 {
        return None;
    }
    let inverse = [
        [
            (m[1][1] * m[2][2] - m[1][2] * m[2][1]) / det,
            (m[0][2] * m[2][1] - m[0][1] * m[2][2]) / det,
            (m[0][1] * m[1][2] - m[0][2] * m[1][1]) / det,
        ],
        [
            (m[1][2] * m[2][0] - m[1][0] * m[2][2]) / det,
            (m[0][0] * m[2][2] - m[0][2] * m[2][0]) / det,
            (m[0][2] * m[1][0] - m[0][0] * m[1][2]) / det,
        ],
        [
            (m[1][0] * m[2][1] - m[1][1] * m[2][0]) / det,
            (m[0][1] * m[2][0] - m[0][0] * m[2][1]) / det,
            (m[0][0] * m[1][1] - m[0][1] * m[1][0]) / det,
        ],
    ];
    inverse
        .iter()
        .flatten()
        .all(|value| value.is_finite())
        .then_some(inverse)
}

/// What a pointer at `pixel` of the picture [`render_view`] draws of `root` through `camera` lands on: the node drawn
/// last (topmost) where the pixel maps into it that takes input and that `accept` admits, with the point in that
/// node's own plane. `None` when nothing there takes the pointer, and for a picture that is blank.
///
/// It is the inverse of the drawing rules, node for node and in the same order, so a pointer lands on what the
/// picture shows under it: an invisible node below the root, one outside a clipping ancestor, one behind the camera
/// or beyond `near`..`far`, and a node whose plane cannot be inverted are never picked. Two rules are the scene's
/// own pick and not the picture's: a node takes the pointer where `input` is set and the point is inside its
/// rectangle or the rectangle it also takes hits over, so a node with no pixels of its own takes it as on the main
/// screen; and opacity does not matter, as it does not on the main screen, so a window that is fading in is picked
/// as it would be there. A node that gives way to windows (`yield_to_windows`) takes it only where no window part is
/// picked, as on the main screen ([`YieldingPick`]).
#[must_use]
pub fn pick_view(
    scene: &Scene,
    root: NodeId,
    camera: &ViewCamera,
    size: Size,
    pixel: PointF,
    accept: &dyn Fn(NodeId) -> bool,
) -> Option<(NodeId, PointF)> {
    let depths_valid =
        camera.near.is_finite() && camera.far.is_finite() && camera.near > 0.0 && camera.far > camera.near;
    if !pixel.is_finite() || size.width == 0 || size.height == 0 || !depths_valid {
        return None;
    }
    let context = ViewContext {
        scene,
        root,
        eye: eye_matrix(camera),
        rows: projection_rows(camera.projection, size)?,
        near: camera.near,
        far: camera.far,
        size,
        restrict_scan: true,
        root_opacity: true,
    };
    let mut pick = YieldingPick::new();
    pick_node(&context, root, &mut Vec::new(), pixel, accept, &mut pick);
    pick.chosen()
}

/// [`draw_node`]'s walk with a pick in place of the paint: each node the pixel lands on is offered to `pick` in paint
/// order, so a later one is over an earlier one.
fn pick_node(
    ctx: &ViewContext<'_>,
    id: NodeId,
    clips: &mut Vec<Clipper>,
    pixel: PointF,
    accept: &dyn Fn(NodeId) -> bool,
    pick: &mut YieldingPick<(NodeId, PointF)>,
) {
    if id != ctx.root && ctx.scene.visible(id) != Some(true) {
        return;
    }
    let Some(plane) = PlaneMap::new(ctx.scene, ctx.root, id, &ctx.eye, &ctx.rows) else {
        return;
    };
    let Some(bounds) = ctx.scene.bounds(id) else {
        return;
    };
    let clipping = ctx.scene.clip(id) == Some(true);
    let children = ctx.scene.children(id).unwrap_or(&[]);
    if clipping {
        clips.push(Clipper { plane, bounds });
    }
    for child in children.iter().filter(|child| ctx.scene.behind(**child) == Some(true)) {
        pick_node(ctx, *child, clips, pixel, accept, pick);
    }
    if clipping {
        clips.pop();
    }
    if let Some((u, v)) = plane.locate(pixel.x, pixel.y)
        && plane
            .depth(u, v)
            .is_some_and(|depth| depth >= ctx.near && depth <= ctx.far)
        && clips.iter().all(|clip| clip.admits(pixel.x, pixel.y))
        && ctx.scene.takes_hit_at(id, PointF { x: u, y: v })
        && accept(id)
    {
        pick.offer(ctx.scene, id, (id, PointF { x: u, y: v }), |_, _| true);
    }
    if clipping {
        clips.push(Clipper { plane, bounds });
    }
    for child in children.iter().filter(|child| ctx.scene.behind(**child) != Some(true)) {
        pick_node(ctx, *child, clips, pixel, accept, pick);
    }
    if clipping {
        clips.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gnoblin_render::NodeSpec;
    use gnoblin_types::{Rect, Vec3};
    use std::collections::HashMap;

    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];
    const WHITE: [u8; 4] = [255, 255, 255, 255];
    const BLACK: [u8; 4] = [0, 0, 0, 255];

    fn id(n: u64) -> NodeId {
        NodeId::new(n)
    }

    /// Insert a node with a rectangle, under `parent`.
    fn node(scene: &mut Scene, n: u64, parent: Option<u64>, bounds: Rect) -> NodeId {
        let mut spec = NodeSpec::new(bounds);
        spec.parent = parent.map(id);
        scene.insert(id(n), spec).expect("the node is inserted");
        id(n)
    }

    /// A solid-colour buffer of `width` by `height` pixels.
    fn solid(width: u32, height: u32, colour: [u8; 4]) -> Image {
        let data = colour.repeat((width * height) as usize);
        Image::new(Size::new(width, height), (width * 4) as usize, data).expect("a packed image")
    }

    /// An orthographic camera looking at the image centre of a `width` by `height`
    /// subtree whose world origin is at the origin: the camera sits at the centre,
    /// 100 units in front of the plane.
    fn ortho_centred(width: i32, height: i32) -> ViewCamera {
        ViewCamera {
            position: Vec3 {
                x: f64::from(width) / 2.0,
                y: f64::from(height) / 2.0,
                z: 100.0,
            },
            rotation: Vec3::ZERO,
            projection: ViewProjection::Orthographic,
            near: 0.1,
            far: 10_000.0,
        }
    }

    fn render(
        scene: &Scene,
        root: NodeId,
        camera: &ViewCamera,
        size: Size,
        buffers: &HashMap<NodeId, Image>,
    ) -> ViewImage {
        render_view(scene, root, camera, size, |n| buffers.get(&n))
    }

    fn pixel(image: &ViewImage, x: i32, y: i32) -> [u8; 4] {
        image.pixel(x, y).expect("the pixel is inside the image")
    }

    /// Whether each channel is within `tolerance` of `expected`.
    fn near(actual: [u8; 4], expected: [u8; 4], tolerance: i32) -> bool {
        actual
            .iter()
            .zip(expected)
            .all(|(a, e)| (i32::from(*a) - i32::from(e)).abs() <= tolerance)
    }

    /// The bounding box of the pixels whose colour is `colour`, or `None`.
    fn bounding_box_of(image: &ViewImage, colour: [u8; 4]) -> Option<(i32, i32, i32, i32)> {
        let size = image.size();
        let mut found: Option<(i32, i32, i32, i32)> = None;
        for y in 0..size.height as i32 {
            for x in 0..size.width as i32 {
                if pixel(image, x, y) == colour {
                    found = Some(match found {
                        None => (x, y, x, y),
                        Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
                    });
                }
            }
        }
        found
    }

    /// The centroid of the pixels whose colour is `colour`, as `(x, y)`.
    fn centroid_of(image: &ViewImage, colour: [u8; 4]) -> Option<(f64, f64)> {
        let size = image.size();
        let (mut sum_x, mut sum_y, mut count) = (0.0, 0.0, 0.0);
        for y in 0..size.height as i32 {
            for x in 0..size.width as i32 {
                if pixel(image, x, y) == colour {
                    sum_x += f64::from(x) + 0.5;
                    sum_y += f64::from(y) + 0.5;
                    count += 1.0;
                }
            }
        }
        (count > 0.0).then(|| (sum_x / count, sum_y / count))
    }

    /// FNV-1a over the pixel bytes: a stable fingerprint for replay comparisons.
    fn fingerprint(image: &ViewImage) -> u64 {
        image.data().iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
        })
    }

    #[test]
    fn an_orthographic_node_lands_on_its_pixel_rectangle() {
        let mut scene = Scene::new();
        let root = node(&mut scene, 1, None, Rect::new(0, 0, 200, 200));
        node(&mut scene, 2, Some(1), Rect::new(10, 20, 100, 100));
        let buffers = HashMap::from([(id(2), solid(100, 100, RED))]);
        let camera = ortho_centred(200, 200);

        let image = render(&scene, root, &camera, Size::new(200, 200), &buffers);

        assert_eq!(bounding_box_of(&image, RED), Some((10, 20, 109, 119)));
        assert_eq!(pixel(&image, 60, 70), RED, "the centre of the node is red");
        assert_eq!(pixel(&image, 9, 70), BLACK, "one pixel left of the node is not");
        assert_eq!(pixel(&image, 110, 70), BLACK, "one pixel right of the node is not");
        assert_eq!(pixel(&image, 60, 19), BLACK, "one pixel above the node is not");
        assert_eq!(pixel(&image, 60, 120), BLACK, "one pixel below the node is not");
    }

    #[test]
    fn a_rotated_node_under_perspective_lands_on_its_projected_corners() {
        // The node is 100 by 100 on the plane z = 0 and is turned 40 degrees about Y,
        // about its centre (50, 50). The camera sits at (50, 50, 300) and looks down
        // -z with a 60 degree vertical field, on a 200 by 200 image.
        let mut scene = Scene::new();
        let root = node(&mut scene, 1, None, Rect::new(0, 0, 200, 200));
        let child = node(&mut scene, 2, Some(1), Rect::new(0, 0, 100, 100));
        let mut spec = *scene.transform(child).expect("the child has a transform");
        spec.base.rotation.y = 40.0_f64.to_radians();
        scene.set_transform(child, spec).expect("the transform is set");
        let buffers = HashMap::from([(child, solid(100, 100, RED))]);
        let camera = ViewCamera {
            position: Vec3 {
                x: 50.0,
                y: 50.0,
                z: 300.0,
            },
            rotation: Vec3::ZERO,
            projection: ViewProjection::Perspective {
                vertical_fov_degrees: 60.0,
            },
            near: 1.0,
            far: 10_000.0,
        };

        let image = render(&scene, root, &camera, Size::new(200, 200), &buffers);

        // The expected corners, from the same pinhole model the renderer must match.
        let world = scene.world_matrix(child).expect("the child has a world matrix");
        let focal = 100.0 / 30.0_f64.to_radians().tan();
        let projected: Vec<(f64, f64)> = [(0.0, 0.0), (100.0, 0.0), (100.0, 100.0), (0.0, 100.0)]
            .into_iter()
            .map(|(x, y)| {
                let p = world.apply([x, y, 0.0, 1.0]);
                let (wx, wy, depth) = (p[0] / p[3], p[1] / p[3], 300.0 - p[2] / p[3]);
                (100.0 + focal * (wx - 50.0) / depth, 100.0 + focal * (wy - 50.0) / depth)
            })
            .collect();
        let min_x = projected.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
        let max_x = projected.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
        let min_y = projected.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
        let max_y = projected.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);

        let (x0, y0, x1, y1) = bounding_box_of(&image, RED).expect("the node is drawn");
        assert!((f64::from(x0) - min_x).abs() <= 1.0, "left edge {x0} vs {min_x}");
        assert!((f64::from(y0) - min_y).abs() <= 1.0, "top edge {y0} vs {min_y}");
        assert!(
            (f64::from(x1 + 1) - max_x).abs() <= 1.0,
            "right edge {} vs {max_x}",
            x1 + 1
        );
        assert!(
            (f64::from(y1 + 1) - max_y).abs() <= 1.0,
            "bottom edge {} vs {max_y}",
            y1 + 1
        );
        assert_eq!(pixel(&image, 100, 100), RED, "the centre of the node is red");
    }

    #[test]
    fn a_stereo_pair_of_off_axis_cameras_displaces_the_node_in_opposite_directions() {
        // A square 100 units wide sits at the centre of the plane, 300 units in front
        // of two eyes 64 units apart. Each eye has the same asymmetric (off-axis)
        // frustum, so the node lands right of centre for the left eye and left of centre
        // for the right eye.
        let mut scene = Scene::new();
        let root = node(&mut scene, 1, None, Rect::new(0, 0, 200, 200));
        node(&mut scene, 2, Some(1), Rect::new(50, 50, 100, 100));
        let buffers = HashMap::from([(id(2), solid(100, 100, RED))]);
        let eye = |x: f64| ViewCamera {
            position: Vec3 { x, y: 100.0, z: 300.0 },
            rotation: Vec3::ZERO,
            projection: ViewProjection::Fov {
                left: -0.45,
                right: 0.35,
                up: 0.4,
                down: -0.4,
            },
            near: 1.0,
            far: 10_000.0,
        };
        let size = Size::new(200, 200);

        let left = render(&scene, root, &eye(100.0 - 32.0), size, &buffers);
        let right = render(&scene, root, &eye(100.0 + 32.0), size, &buffers);

        assert_ne!(left.data(), right.data(), "the two eyes see different images");
        let (left_x, left_y) = centroid_of(&left, RED).expect("the left eye draws the node");
        let (right_x, right_y) = centroid_of(&right, RED).expect("the right eye draws the node");

        // The node's centre (100, 100, 0) seen from an eye at x is at tan = (100 - x) / 300.
        let expected = |eye_x: f64| {
            let t = (100.0 - eye_x) / 300.0;
            let (tan_left, tan_right) = ((-0.45_f64).tan(), 0.35_f64.tan());
            200.0 * (t - tan_left) / (tan_right - tan_left)
        };
        assert!((left_x - expected(68.0)).abs() <= 2.0, "left eye centroid {left_x}");
        assert!((right_x - expected(132.0)).abs() <= 2.0, "right eye centroid {right_x}");
        assert!(left_x > 100.0, "the left eye sees the node right of centre");
        assert!(right_x < 100.0, "the right eye sees the node left of centre");
        assert!(
            (left_y - 100.0).abs() <= 1.0 && (right_y - 100.0).abs() <= 1.0,
            "the node stays level"
        );
    }

    #[test]
    fn a_later_sibling_paints_over_an_earlier_one() {
        let mut scene = Scene::new();
        let root = node(&mut scene, 1, None, Rect::new(0, 0, 200, 200));
        node(&mut scene, 2, Some(1), Rect::new(0, 0, 100, 100));
        node(&mut scene, 3, Some(1), Rect::new(50, 50, 100, 100));
        let buffers = HashMap::from([(id(2), solid(100, 100, RED)), (id(3), solid(100, 100, BLUE))]);

        let image = render(&scene, root, &ortho_centred(200, 200), Size::new(200, 200), &buffers);

        assert_eq!(pixel(&image, 75, 75), BLUE, "the overlap shows the later sibling");
        assert_eq!(
            pixel(&image, 10, 10),
            RED,
            "the earlier sibling shows where it is alone"
        );
        assert_eq!(
            pixel(&image, 120, 120),
            BLUE,
            "the later sibling shows where it is alone"
        );
    }

    #[test]
    fn a_child_behind_its_parent_paints_before_the_parents_own_pixels() {
        let mut scene = Scene::new();
        let root = node(&mut scene, 1, None, Rect::new(0, 0, 200, 200));
        node(&mut scene, 2, Some(1), Rect::new(0, 0, 100, 100));
        node(&mut scene, 3, Some(2), Rect::new(50, 50, 100, 100));
        let buffers = HashMap::from([(id(2), solid(100, 100, RED)), (id(3), solid(100, 100, BLUE))]);
        let size = Size::new(200, 200);

        let image = render(&scene, root, &ortho_centred(200, 200), size, &buffers);
        assert_eq!(pixel(&image, 75, 75), BLUE, "a child paints over its parent by default");

        scene.set_behind(id(3), true).expect("the child is set behind");
        let image = render(&scene, root, &ortho_centred(200, 200), size, &buffers);
        assert_eq!(pixel(&image, 75, 75), RED, "a child behind its parent is covered by it");
        assert_eq!(
            pixel(&image, 120, 120),
            BLUE,
            "and shows where the parent does not reach"
        );
    }

    #[test]
    fn an_invisible_subtree_draws_nothing() {
        let mut scene = Scene::new();
        let root = node(&mut scene, 1, None, Rect::new(0, 0, 200, 200));
        node(&mut scene, 2, Some(1), Rect::new(0, 0, 100, 100));
        node(&mut scene, 3, Some(2), Rect::new(0, 0, 100, 100));
        scene.set_visible(id(2), false).expect("the visibility is set");
        let buffers = HashMap::from([(id(2), solid(100, 100, RED)), (id(3), solid(100, 100, BLUE))]);

        let image = render(&scene, root, &ortho_centred(200, 200), Size::new(200, 200), &buffers);

        assert_eq!(bounding_box_of(&image, RED), None, "the hidden node is not drawn");
        assert_eq!(
            bounding_box_of(&image, BLUE),
            None,
            "nothing under the hidden node is drawn"
        );
    }

    /// A window on a workspace no output shows is hidden, and a View of it (an overview, a window switcher) still draws
    /// it: the root is drawn though it is invisible. A hidden node below the root still takes its subtree with it.
    #[test]
    fn a_hidden_root_draws_and_a_hidden_node_below_it_does_not() {
        const GREEN: [u8; 4] = [0, 255, 0, 255];
        let mut scene = Scene::new();
        let root = node(&mut scene, 1, None, Rect::new(0, 0, 200, 200));
        node(&mut scene, 2, Some(1), Rect::new(0, 0, 100, 100));
        node(&mut scene, 3, Some(1), Rect::new(100, 0, 100, 100));
        scene.set_visible(root, false).expect("the root is hidden");
        scene.set_visible(id(3), false).expect("a child is hidden");
        let buffers = HashMap::from([
            (root, solid(200, 200, RED)),
            (id(2), solid(100, 100, BLUE)),
            (id(3), solid(100, 100, GREEN)),
        ]);

        let image = render(&scene, root, &ortho_centred(200, 200), Size::new(200, 200), &buffers);

        assert_eq!(pixel(&image, 150, 150), RED, "the hidden root draws its own buffer");
        assert_eq!(pixel(&image, 50, 50), BLUE, "and its visible children");
        assert_eq!(pixel(&image, 150, 50), RED, "but not a hidden node below it");
        assert_eq!(bounding_box_of(&image, GREEN), None);
    }

    #[test]
    fn a_node_with_zero_opacity_draws_nothing() {
        let mut scene = Scene::new();
        let root = node(&mut scene, 1, None, Rect::new(0, 0, 200, 200));
        let child = node(&mut scene, 2, Some(1), Rect::new(0, 0, 100, 100));
        let mut spec = *scene.transform(child).expect("the child has a transform");
        spec.opacity = 0.0;
        scene.set_transform(child, spec).expect("the transform is set");
        let buffers = HashMap::from([(child, solid(100, 100, RED))]);

        let image = render(&scene, root, &ortho_centred(200, 200), Size::new(200, 200), &buffers);

        assert_eq!(bounding_box_of(&image, RED), None);
    }

    #[test]
    fn a_half_transparent_node_blends_fifty_percent_over_white() {
        let mut scene = Scene::new();
        let root = node(&mut scene, 1, None, Rect::new(0, 0, 200, 200));
        node(&mut scene, 2, Some(1), Rect::new(0, 0, 100, 100));
        let red = node(&mut scene, 3, Some(1), Rect::new(0, 0, 100, 100));
        let mut spec = *scene.transform(red).expect("the child has a transform");
        spec.opacity = 0.5;
        scene.set_transform(red, spec).expect("the transform is set");
        let buffers = HashMap::from([(id(2), solid(100, 100, WHITE)), (red, solid(100, 100, RED))]);

        let image = render(&scene, root, &ortho_centred(200, 200), Size::new(200, 200), &buffers);

        let blended = pixel(&image, 10, 10);
        assert!(
            near(blended, [255, 127, 127, 255], 1),
            "50% red over white, got {blended:?}"
        );
    }

    #[test]
    fn a_clipping_node_clips_its_children() {
        let mut scene = Scene::new();
        let root = node(&mut scene, 1, None, Rect::new(0, 0, 200, 200));
        let clip = node(&mut scene, 2, Some(1), Rect::new(0, 0, 50, 50));
        scene.set_clip(clip, true).expect("the clip is set");
        node(&mut scene, 3, Some(2), Rect::new(0, 0, 100, 100));
        let buffers = HashMap::from([(id(3), solid(100, 100, RED))]);

        let image = render(&scene, root, &ortho_centred(200, 200), Size::new(200, 200), &buffers);

        assert_eq!(pixel(&image, 25, 25), RED, "inside the clip the child is drawn");
        assert_eq!(pixel(&image, 75, 25), BLACK, "outside the clip on x the child is not");
        assert_eq!(pixel(&image, 25, 75), BLACK, "outside the clip on y the child is not");
    }

    #[test]
    fn a_node_behind_the_camera_draws_nothing_and_does_not_panic() {
        let mut scene = Scene::new();
        let root = node(&mut scene, 1, None, Rect::new(0, 0, 200, 200));
        let behind = node(&mut scene, 2, Some(1), Rect::new(0, 0, 100, 100));
        let mut spec = *scene.transform(behind).expect("the child has a transform");
        spec.base.offset.z = 400.0;
        scene.set_transform(behind, spec).expect("the transform is set");
        let buffers = HashMap::from([(behind, solid(100, 100, RED))]);
        let camera = ViewCamera {
            position: Vec3 {
                x: 50.0,
                y: 50.0,
                z: 300.0,
            },
            rotation: Vec3::ZERO,
            projection: ViewProjection::Perspective {
                vertical_fov_degrees: 60.0,
            },
            near: 1.0,
            far: 10_000.0,
        };

        let image = render(&scene, root, &camera, Size::new(200, 200), &buffers);

        assert_eq!(bounding_box_of(&image, RED), None, "nothing behind the camera is drawn");
    }

    #[test]
    fn a_non_finite_transform_never_reaches_the_renderer() {
        let mut scene = Scene::new();
        let root = node(&mut scene, 1, None, Rect::new(0, 0, 200, 200));
        let mut spec = NodeSpec::new(Rect::new(0, 0, 100, 100));
        spec.parent = Some(id(1));
        spec.transform.base.offset.x = f64::NAN;
        assert!(
            scene.insert(id(2), spec).is_err(),
            "the scene refuses a non-finite transform"
        );
        let buffers = HashMap::from([(id(2), solid(100, 100, RED))]);

        let image = render(&scene, root, &ortho_centred(200, 200), Size::new(200, 200), &buffers);

        assert_eq!(bounding_box_of(&image, RED), None);
    }

    #[test]
    fn only_the_subtree_under_the_root_is_drawn() {
        let mut scene = Scene::new();
        let root = node(&mut scene, 1, None, Rect::new(0, 0, 200, 200));
        node(&mut scene, 2, Some(1), Rect::new(0, 0, 50, 50));
        node(&mut scene, 3, None, Rect::new(100, 100, 100, 100));
        let buffers = HashMap::from([(id(2), solid(50, 50, RED)), (id(3), solid(100, 100, BLUE))]);

        let image = render(&scene, root, &ortho_centred(200, 200), Size::new(200, 200), &buffers);

        assert_eq!(bounding_box_of(&image, RED), Some((0, 0, 49, 49)));
        assert_eq!(
            bounding_box_of(&image, BLUE),
            None,
            "a node outside the subtree is not drawn"
        );
    }

    #[test]
    fn replaying_the_same_scene_gives_byte_identical_images() {
        let mut scene = Scene::new();
        let root = node(&mut scene, 1, None, Rect::new(0, 0, 200, 200));
        let tilted = node(&mut scene, 2, Some(1), Rect::new(0, 0, 100, 100));
        let mut spec = *scene.transform(tilted).expect("the child has a transform");
        spec.base.rotation.y = 25.0_f64.to_radians();
        scene.set_transform(tilted, spec).expect("the transform is set");
        node(&mut scene, 3, Some(1), Rect::new(60, 60, 100, 100));
        let buffers = HashMap::from([(tilted, solid(100, 100, RED)), (id(3), solid(100, 100, BLUE))]);
        let camera = ViewCamera {
            position: Vec3 {
                x: 50.0,
                y: 50.0,
                z: 300.0,
            },
            rotation: Vec3::ZERO,
            projection: ViewProjection::Perspective {
                vertical_fov_degrees: 60.0,
            },
            near: 1.0,
            far: 10_000.0,
        };

        let first = render(&scene, root, &camera, Size::new(200, 200), &buffers);
        let second = render(&scene, root, &camera, Size::new(200, 200), &buffers);

        assert_eq!(first.data(), second.data());
        assert_eq!(fingerprint(&first), fingerprint(&second));
    }

    #[test]
    fn the_image_and_its_shared_form_hold_the_same_pixels() {
        let mut scene = Scene::new();
        let root = node(&mut scene, 1, None, Rect::new(0, 0, 40, 40));
        let buffers = HashMap::from([(id(1), solid(40, 40, RED))]);
        let image = render(&scene, root, &ortho_centred(40, 40), Size::new(40, 40), &buffers);
        assert_eq!(image.image().size(), Size::new(40, 40));
        let shared = image.clone().into_image();
        assert_eq!(shared.data(), image.data());
        assert_eq!(Arc::strong_count(&shared), 1);
    }

    /// The pixel columns and rows a node is looked for in, for a node of an orthographic View.
    fn span_of(bounds: Rect, camera: &ViewCamera, size: Size) -> (Range<u32>, Range<u32>) {
        let mut scene = Scene::new();
        let root = node(&mut scene, 1, None, Rect::new(0, 0, size.width, size.height));
        let child = node(&mut scene, 2, Some(1), bounds);
        let rows = projection_rows(camera.projection, size).expect("a projection that draws");
        let plane = PlaneMap::new(&scene, root, child, &eye_matrix(camera), &rows).expect("a plane that projects");
        plane.pixel_span(bounds.to_f64(), size)
    }

    #[test]
    fn an_orthographic_node_is_looked_for_only_in_its_own_rectangle_of_pixels() {
        let size = Size::new(200, 200);
        let span = span_of(Rect::new(10, 20, 30, 40), &ortho_centred(200, 200), size);
        assert_eq!(span, (9..41, 19..61), "the rectangle, widened by one pixel each way");
        let off_image = span_of(Rect::new(500, 20, 30, 40), &ortho_centred(200, 200), size);
        assert!(
            off_image.0.is_empty(),
            "a node right of the image has no column to look in"
        );
        let partly = span_of(Rect::new(-50, 190, 100, 100), &ortho_centred(200, 200), size);
        assert_eq!(partly, (0..51, 189..200), "the span is cut to the image");
    }

    #[test]
    fn a_node_that_reaches_the_camera_plane_is_looked_for_in_the_whole_image() {
        // The camera sits at z = 10 above the plane, and the node is turned 80 degrees about y, so its near edge is
        // behind the camera and its far edge in front: the corners straddle the camera's plane.
        let size = Size::new(80, 60);
        let mut scene = Scene::new();
        let root = node(&mut scene, 1, None, Rect::new(0, 0, 80, 60));
        let child = node(&mut scene, 2, Some(1), Rect::new(-100, 0, 200, 60));
        let mut transform = *scene.transform(child).expect("the child has a transform");
        transform.base.rotation.y = 80.0_f64.to_radians();
        scene.set_transform(child, transform).expect("the transform is set");
        let camera = ViewCamera {
            position: Vec3 {
                x: 0.0,
                y: 30.0,
                z: 10.0,
            },
            rotation: Vec3::ZERO,
            projection: ViewProjection::Perspective {
                vertical_fov_degrees: 90.0,
            },
            near: 0.1,
            far: 10_000.0,
        };
        let rows = projection_rows(camera.projection, size).expect("a projection that draws");
        let plane = PlaneMap::new(&scene, root, child, &eye_matrix(&camera), &rows).expect("a plane that projects");
        assert_eq!(
            plane.pixel_span(RectF::new(-100.0, 0.0, 200.0, 60.0), size),
            (0..80, 0..60),
            "a rectangle across the camera's plane has no bounded image"
        );
    }

    /// A deterministic stream of numbers in `[0, 1)`, so a failing scene can be replayed from its seed.
    struct Stream(u64);

    impl Stream {
        fn next(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1_u64 << 53) as f64
        }

        fn between(&mut self, low: f64, high: f64) -> f64 {
            low + (high - low) * self.next()
        }
    }

    /// Looking for a node's pixels only where its bounds project is a speed-up and not a change: over seeded scenes
    /// of rotated, nested, clipped and translucent nodes under orthographic and perspective cameras, including
    /// cameras so close that nodes cross the camera's plane, the picture is the one a scan of the whole image draws.
    #[test]
    fn restricting_the_scan_to_the_projected_bounds_never_changes_a_picture() {
        let size = Size::new(72, 56);
        let mut painted = 0;
        for seed in 1..=300_u64 {
            let mut random = Stream(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let mut scene = Scene::new();
            let root = node(&mut scene, 1, None, Rect::new(0, 0, size.width, size.height));
            let mut buffers = HashMap::new();
            for index in 0..1 + seed % 4 {
                let bounds = Rect::new(
                    random.between(-40.0, 60.0) as i32,
                    random.between(-40.0, 50.0) as i32,
                    random.between(4.0, 90.0) as u32,
                    random.between(4.0, 80.0) as u32,
                );
                let parent = if index > 0 && seed % 2 == 0 { 2 } else { 1 };
                let child = node(&mut scene, 2 + index, Some(parent), bounds);
                let mut transform = *scene.transform(child).expect("the child has a transform");
                transform.base.rotation = Vec3 {
                    x: random.between(-85.0, 85.0).to_radians(),
                    y: random.between(-85.0, 85.0).to_radians(),
                    z: random.between(-180.0, 180.0).to_radians(),
                };
                transform.opacity = random.between(0.2, 1.0) as f32;
                scene.set_transform(child, transform).expect("the transform is set");
                if index == 0 && seed % 5 == 0 {
                    scene.set_clip(child, true).expect("the clip is set");
                }
                let colour = [
                    random.between(0.0, 255.0) as u8,
                    random.between(0.0, 255.0) as u8,
                    random.between(0.0, 255.0) as u8,
                    random.between(100.0, 255.0) as u8,
                ];
                buffers.insert(child, solid(6, 5, colour));
            }
            let camera = if seed % 3 == 0 {
                ortho_centred(size.width as i32, size.height as i32)
            } else {
                ViewCamera {
                    position: Vec3 {
                        x: random.between(0.0, 72.0),
                        y: random.between(0.0, 56.0),
                        z: random.between(-20.0, 400.0),
                    },
                    rotation: Vec3 {
                        x: random.between(-20.0, 20.0).to_radians(),
                        y: random.between(-20.0, 20.0).to_radians(),
                        z: random.between(-20.0, 20.0).to_radians(),
                    },
                    projection: ViewProjection::Perspective {
                        vertical_fov_degrees: random.between(35.0, 110.0),
                    },
                    near: 0.5,
                    far: 5000.0,
                }
            };
            // Every other seed draws on a transparent picture, so the blend over a clear pixel is scanned the same way.
            let transparent = seed % 2 == 1;
            let restricted = render_with_scan(
                &scene,
                root,
                &camera,
                Eye {
                    logical: size,
                    scale: 1.0,
                    pixels: size,
                },
                &|node| buffers.get(&node),
                &|_| None,
                true,
                transparent,
                true,
            );
            let whole = render_with_scan(
                &scene,
                root,
                &camera,
                Eye {
                    logical: size,
                    scale: 1.0,
                    pixels: size,
                },
                &|node| buffers.get(&node),
                &|_| None,
                false,
                transparent,
                true,
            );
            assert_eq!(
                restricted.data(),
                whole.data(),
                "seed {seed}: the restricted scan drew a different picture"
            );
            let empty = if transparent { [0, 0, 0, 0] } else { BLACK };
            if restricted.data().as_chunks::<4>().0.iter().any(|pixel| *pixel != empty) {
                painted += 1;
            }
        }
        assert!(
            painted > 100,
            "the seeds draw something in most scenes, not black pictures: {painted}"
        );
    }

    /// The node a pointer lands on is the one the picture shows under it: over seeded scenes of opaque rotated,
    /// nested and clipped nodes under orthographic and perspective cameras, the pick at every pixel centre is the node
    /// whose colour the picture has there, and nothing where the picture is black.
    #[test]
    fn a_pick_lands_on_the_node_the_picture_shows_under_the_pixel() {
        const PALETTE: [[u8; 4]; 4] = [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255], [255, 255, 0, 255]];
        let size = Size::new(72, 56);
        let mut landed = 0;
        for seed in 1..=120_u64 {
            let mut random = Stream(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let mut scene = Scene::new();
            let root = node(&mut scene, 1, None, Rect::new(0, 0, size.width, size.height));
            let mut buffers = HashMap::new();
            for index in 0..1 + seed % 4 {
                let bounds = Rect::new(
                    random.between(-40.0, 60.0) as i32,
                    random.between(-40.0, 50.0) as i32,
                    random.between(4.0, 90.0) as u32,
                    random.between(4.0, 80.0) as u32,
                );
                let parent = if index > 0 && seed % 2 == 0 { 2 } else { 1 };
                let child = node(&mut scene, 2 + index, Some(parent), bounds);
                let mut transform = *scene.transform(child).expect("the child has a transform");
                transform.base.rotation = Vec3 {
                    x: random.between(-60.0, 60.0).to_radians(),
                    y: random.between(-60.0, 60.0).to_radians(),
                    z: random.between(-180.0, 180.0).to_radians(),
                };
                scene.set_transform(child, transform).expect("the transform is set");
                if index == 0 && seed % 5 == 0 {
                    scene.set_clip(child, true).expect("the clip is set");
                }
                buffers.insert(child, solid(6, 5, PALETTE[index as usize]));
            }
            let camera = if seed % 3 == 0 {
                ortho_centred(size.width as i32, size.height as i32)
            } else {
                ViewCamera {
                    position: Vec3 {
                        x: random.between(0.0, 72.0),
                        y: random.between(0.0, 56.0),
                        z: random.between(-20.0, 400.0),
                    },
                    rotation: Vec3 {
                        x: random.between(-20.0, 20.0).to_radians(),
                        y: random.between(-20.0, 20.0).to_radians(),
                        z: random.between(-20.0, 20.0).to_radians(),
                    },
                    projection: ViewProjection::Perspective {
                        vertical_fov_degrees: random.between(35.0, 110.0),
                    },
                    near: 0.5,
                    far: 5000.0,
                }
            };
            let image = render(&scene, root, &camera, size, &buffers);
            let drawn = |id: NodeId| buffers.contains_key(&id);
            for y in 0..size.height as i32 {
                for x in 0..size.width as i32 {
                    let at = PointF {
                        x: f64::from(x) + 0.5,
                        y: f64::from(y) + 0.5,
                    };
                    let shown = buffers
                        .iter()
                        .find(|(_, buffer)| buffer.colour_at(0, 0) == Some(pixel(&image, x, y)))
                        .map(|(id, _)| *id);
                    let picked = pick_view(&scene, root, &camera, size, at, &drawn);
                    assert_eq!(
                        picked.map(|(id, _)| id),
                        shown,
                        "seed {seed}: the pick at ({x}, {y}) is not what the picture shows"
                    );
                    if let Some((id, local)) = picked {
                        let bounds = scene.bounds(id).expect("a picked node has bounds");
                        assert!(
                            local.x >= f64::from(bounds.x)
                                && local.x < f64::from(bounds.x) + f64::from(bounds.width)
                                && local.y >= f64::from(bounds.y)
                                && local.y < f64::from(bounds.y) + f64::from(bounds.height),
                            "seed {seed}: the point {local:?} is inside the node it picked"
                        );
                        landed += 1;
                    }
                }
            }
        }
        assert!(landed > 1000, "the seeds land on nodes in most scenes: {landed}");
    }

    /// A pick reports the point in the node's own plane, and leaves out what the picture leaves out: a node that does
    /// not take input, one the caller refuses, an invisible one and what a clipping parent clips away.
    #[test]
    fn a_pick_reports_the_nodes_own_plane_and_skips_what_does_not_take_the_pointer() {
        let mut scene = Scene::new();
        let root = node(&mut scene, 1, None, Rect::new(0, 0, 100, 80));
        let below = node(&mut scene, 2, Some(1), Rect::new(0, 0, 100, 80));
        let above = node(&mut scene, 3, Some(1), Rect::new(10, 10, 50, 40));
        let camera = ortho_centred(100, 80);
        let size = Size::new(100, 80);
        let at = PointF { x: 30.5, y: 20.5 };
        let any = |_: NodeId| true;
        let picked = |scene: &Scene, accept: &dyn Fn(NodeId) -> bool| {
            pick_view(scene, root, &camera, size, at, accept).map(|(id, _)| id)
        };

        let (id, local) = pick_view(&scene, root, &camera, size, at, &any).expect("a node takes the pointer");
        assert_eq!(id, above, "the later sibling is on top");
        assert!(
            (local.x - 30.5).abs() < 1e-9 && (local.y - 20.5).abs() < 1e-9,
            "{local:?}"
        );

        assert_eq!(
            picked(&scene, &|node| node != above),
            Some(below),
            "a refused node passes the pick down"
        );
        scene.set_input(above, false).expect("input is unset");
        assert_eq!(
            picked(&scene, &any),
            Some(below),
            "a node without input passes the pick down"
        );
        scene.set_input(above, true).expect("input is set");
        scene.set_visible(above, false).expect("the node is hidden");
        assert_eq!(picked(&scene, &any), Some(below), "an invisible node is not picked");
        scene.set_visible(above, true).expect("the node is shown");

        scene.set_clip(below, true).expect("the clip is set");
        let off = PointF { x: 70.5, y: 10.5 };
        scene
            .set_bounds(below, Rect::new(0, 0, 50, 80))
            .expect("the parent is narrowed");
        let outside = node(&mut scene, 4, Some(2), Rect::new(60, 0, 30, 30));
        let clipped = pick_view(&scene, root, &camera, size, off, &any).map(|(id, _)| id);
        assert_ne!(
            clipped,
            Some(outside),
            "a clipping parent keeps its child to its own rectangle"
        );
    }
}
