//! A View's source subtree described for a renderer that draws it on the GPU.
//!
//! A View node draws another node's subtree through a camera into a picture. The CPU renderer
//! (`gnoblin_render_software::render_rig`) does that per pixel and hands back an [`Image`]. A GPU renderer does not
//! need the pixels on the CPU at all: it draws the same subtree into a texture and the View node, drawn in the
//! scene, samples that texture. [`ViewScene`] is the description it draws from. It names no renderer API, and like an
//! [`OutputFrame`](crate::frame::OutputFrame) it is a value the composer builds without a device.
//!
//! # What a scene holds
//!
//! One [`ViewEye`] per camera: a mono camera has one eye that fills the picture, a stereo rig has two, the left eye in
//! the left half and the right eye in the right half (an odd width gives the spare column to the right eye, as the
//! CPU rig does). A blank rig has no eye and draws the picture's opaque black. An eye is an ordered list of
//! [`ViewOp`]s, bottom first:
//!
//! - a layer to draw. Its [`Model`](crate::frame::Model) is the node's plane through the camera, so the matrix already
//!   ends in the eye's pixel space and the depth is the camera's clip depth between `near` and `far`. The layers are
//!   drawn in list order with no depth test: that is the painter's order the CPU rig draws in, where a later sibling is
//!   on top of an earlier one whatever its depth.
//! - the start and the end of a clipping ancestor, which keeps what is drawn between them to the ancestor's rectangle
//!   as it projects, nested clips cutting each other.
//!
//! # Revisions
//!
//! A scene carries the `revision` the composer drew it at. A renderer that has already drawn a scene of the same `id`
//! and `revision` at the same size keeps its texture and draws nothing, which is what makes an unchanged View free.
//!
//! # Scale
//!
//! The eyes are stated in the View's logical pixels. The picture the display samples is drawn at the scale of the
//! outputs the View is on ([`ViewScene::scale`]): its texture has [`ViewScene::pixels`] and each eye's viewport is its
//! logical rectangle at that scale, with both edges rounded as an output places a rectangle. A layer's shadows, corners
//! and borders are drawn in those pixels, as on an output of that scale.
//!
//! # The capture variant
//!
//! A View's capture never shows a secure node's pixels. When the source holds a secure node the scene carries a second
//! list of eyes, the same subtree with each secure node replaced the way an output capture replaces a secure layer.
//! [`ViewScene::eyes`] answers the one a reader wants. A capture is always the View's own size, at scale 1, whatever the
//! display's scale: when the two differ ([`ViewScene::captured_apart`]) a capture draws a picture of its own. A scene
//! that is [`captured_at_scale`](ViewScene::captured_at_scale) is the exception: a window's picture, whose capture has
//! the pixels the window has on its output, so the capture and the display are one picture unless a node is secure.
//!
//! # Failure modes
//!
//! 1. **A View too big to draw.** [`size_fits`] states the one cap both paths use, so no View asks a driver or the
//!    CPU for a picture the machine cannot hold.

use std::sync::Arc;

use gnoblin_types::{Rect, Scale, Size};

use crate::geometry::physical_rect;

use crate::frame::{Layer, Model};

/// The longest side of a View's picture, in pixels. A side past this is a View no renderer draws.
pub const MAX_SIDE: u32 = 8192;

/// The most pixels a View's picture may hold: a 7680 by 4320 picture and a little more.
pub const MAX_PIXELS: u64 = 33_554_432;

/// Whether a View of `size` can be drawn: both sides are at least one pixel, neither is past [`MAX_SIDE`] and the area
/// is at most [`MAX_PIXELS`].
#[must_use]
pub fn size_fits(size: Size) -> bool {
    size.width > 0
        && size.height > 0
        && size.width <= MAX_SIDE
        && size.height <= MAX_SIDE
        && u64::from(size.width) * u64::from(size.height) <= MAX_PIXELS
}

/// A clipping ancestor's rectangle, placed like a layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipPlane {
    /// The rectangle's size in its own plane, whose origin is its top-left corner.
    pub dst: Rect,
    /// How the plane sits in the eye's pixel space.
    pub model: Model,
}

/// One step of an eye's drawing.
#[derive(Clone, Debug)]
pub enum ViewOp {
    /// Draw a layer above what is drawn.
    Draw(Layer),
    /// Keep every following draw to this plane's rectangle, until the matching [`ViewOp::PopClip`].
    PushClip(ClipPlane),
    /// End the clip the matching [`ViewOp::PushClip`] began.
    PopClip(ClipPlane),
}

/// One camera's drawing, into a rectangle of the picture.
#[derive(Clone, Debug)]
pub struct ViewEye {
    /// The part of the picture this eye fills, top-left first, in pixels.
    pub viewport: Rect,
    /// What the eye draws, bottom first.
    pub ops: Vec<ViewOp>,
}

/// A View's source subtree, ready for a GPU renderer to draw into a texture of `size` at `scale`.
#[derive(Clone, Debug)]
pub struct ViewScene {
    id: u64,
    revision: u64,
    size: Size,
    scale: Scale,
    display: Vec<ViewEye>,
    capture: Option<Vec<ViewEye>>,
    transparent: bool,
    capture_at_scale: bool,
}

impl ViewScene {
    /// A scene for the View `id`, at `revision`, on opaque black ([`ViewScene::transparent`] clears it instead).
    ///
    /// `capture` is the same subtree with each secure node replaced, or `None` when no node of the source is secure
    /// and a capture reads what the display shows.
    #[must_use]
    pub fn new(id: u64, revision: u64, size: Size, display: Vec<ViewEye>, capture: Option<Vec<ViewEye>>) -> Self {
        Self {
            id,
            revision,
            size,
            scale: Scale::IDENTITY,
            display,
            capture,
            transparent: false,
            capture_at_scale: false,
        }
    }

    /// The same scene, its display picture drawn at `scale`: the largest scale of the outputs the View is on.
    #[must_use]
    pub fn at_scale(self, scale: Scale) -> Self {
        Self { scale, ..self }
    }

    /// The scale the display picture is drawn at; a capture is drawn at scale 1, unless the scene is
    /// [`captured_at_scale`](ViewScene::captured_at_scale).
    #[must_use]
    pub fn scale(&self, capture: bool) -> Scale {
        if capture && !self.capture_at_scale {
            Scale::IDENTITY
        } else {
            self.scale
        }
    }

    /// The size in pixels of the display picture (`capture` false) or of a capture's.
    #[must_use]
    pub fn pixels(&self, capture: bool) -> Size {
        let scale = self.scale(capture).as_f64();
        let side = |logical: u32| (f64::from(logical) * scale).round() as u32;
        Size::new(side(self.size.width), side(self.size.height))
    }

    /// Where `eye` draws in the display picture (`capture` false) or a capture's, in its pixels.
    #[must_use]
    pub fn viewport(&self, eye: &ViewEye, capture: bool) -> Rect {
        let placed = physical_rect(eye.viewport, self.scale(capture));
        Rect::new(
            placed.loc.x,
            placed.loc.y,
            placed.size.w.max(0) as u32,
            placed.size.h.max(0) as u32,
        )
    }

    /// Whether a capture reads a picture of its own rather than the display's: the source holds a secure node, or the
    /// display picture is drawn at a scale other than 1 and the capture is not drawn at that scale too.
    #[must_use]
    pub fn captured_apart(&self) -> bool {
        self.capture.is_some() || (!self.capture_at_scale && !self.scale.is_identity())
    }

    /// The same scene, its capture drawn at the display's scale and not at 1: the pixels a window has on its output.
    #[must_use]
    pub fn captured_at_scale(self) -> Self {
        Self {
            capture_at_scale: true,
            ..self
        }
    }

    /// The same scene, its picture starting transparent (`true`) or opaque black (`false`): the View's `transparent`.
    #[must_use]
    pub fn transparent(self, transparent: bool) -> Self {
        Self { transparent, ..self }
    }

    /// Whether the picture starts transparent rather than opaque black, so what the source does not cover stays clear.
    #[must_use]
    pub fn is_transparent(&self) -> bool {
        self.transparent
    }

    /// The View node this scene draws, as a plain number.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The count of the composer's draws of this View. A new draw is a new revision.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The View's size in logical pixels: the size of a capture's picture.
    #[must_use]
    pub fn size(&self) -> Size {
        self.size
    }

    /// Whether the capture picture differs from the one the display shows, because the source holds a secure node.
    #[must_use]
    pub fn has_capture_variant(&self) -> bool {
        self.capture.is_some()
    }

    /// The eyes to draw: the capture variant when `capture` is set and the scene has one, the display's otherwise.
    #[must_use]
    pub fn eyes(&self, capture: bool) -> &[ViewEye] {
        match (&self.capture, capture) {
            (Some(eyes), true) => eyes,
            _ => &self.display,
        }
    }
}

/// The texture a layer samples: the picture of a View, drawn by the renderer from the [`ViewScene`] the frame carries.
///
/// The renderer finds the texture by the View's node. A frame that names a texture it holds no scene for draws the
/// layer as nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewTexture {
    /// The View node, as [`ViewScene::id`] states it.
    pub id: u64,
}

/// A scene as a frame holds it: shared, so a frame per output costs a pointer.
pub type SharedScene = Arc<ViewScene>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_inside_the_cap_fits_and_one_past_it_does_not() {
        assert!(size_fits(Size::new(1, 1)));
        assert!(size_fits(Size::new(3840, 2160)));
        assert!(size_fits(Size::new(7680, 4320)));
        assert!(!size_fits(Size::new(0, 10)), "a zero side has no pixels");
        assert!(!size_fits(Size::new(10, 0)));
        assert!(!size_fits(Size::new(MAX_SIDE + 1, 1)), "a side past the cap is refused");
        assert!(!size_fits(Size::new(1, MAX_SIDE + 1)));
        assert!(
            !size_fits(Size::new(MAX_SIDE, MAX_SIDE)),
            "the area cap refuses a square at the side cap"
        );
        assert!(!size_fits(Size::new(u32::MAX, u32::MAX)), "no overflow on the extremes");
    }

    #[test]
    fn the_capture_variant_is_read_only_when_it_exists() {
        let eye = |x| ViewEye {
            viewport: Rect::new(x, 0, 4, 4),
            ops: Vec::new(),
        };
        let plain = ViewScene::new(1, 1, Size::new(4, 4), vec![eye(0)], None);
        assert!(!plain.has_capture_variant());
        assert_eq!(
            plain.eyes(true)[0].viewport.x,
            0,
            "a capture reads the display without a variant"
        );
        let redacted = ViewScene::new(1, 2, Size::new(4, 4), vec![eye(0)], Some(vec![eye(2)]));
        assert!(redacted.has_capture_variant());
        assert_eq!(redacted.eyes(false)[0].viewport.x, 0);
        assert_eq!(redacted.eyes(true)[0].viewport.x, 2);
    }

    #[test]
    fn a_scene_starts_opaque_and_turning_it_transparent_keeps_the_rest() {
        let eye = ViewEye {
            viewport: Rect::new(0, 0, 4, 4),
            ops: Vec::new(),
        };
        let opaque = ViewScene::new(3, 7, Size::new(4, 4), vec![eye], None);
        assert!(
            !opaque.is_transparent(),
            "a View is opaque black unless it says otherwise"
        );
        let clear = opaque.transparent(true);
        assert!(clear.is_transparent());
        assert_eq!((clear.id(), clear.revision(), clear.size()), (3, 7, Size::new(4, 4)));
        assert_eq!(clear.eyes(false).len(), 1);
        assert!(!clear.transparent(false).is_transparent(), "and back");
    }
}
