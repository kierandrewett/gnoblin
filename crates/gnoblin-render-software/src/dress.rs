//! How a node of a View's source looks around its pixels when the View is drawn on the CPU ([`crate::render_rig_dressed`]):
//! its drop shadows, its background and inset shadows, its rounded corners, its borders and, for a window, the ring of
//! borders round its whole frame.
//!
//! The GPU renderers draw a View from the layers the composer describes, each with its corner radius, its silhouette and
//! its effects, exactly as they draw the output. The CPU rig draws a node's pixels through the camera instead, so the
//! pieces of the node's look are drawn first, here, in the node's own plane at one plane unit to the pixel, with the
//! arithmetic the software renderer draws the output with ([`crate::raster`]), and the rig then places each piece like
//! a picture of the node's plane. Under an orthographic camera of one unit to the pixel (a picture of a window at its own
//! size, as the overview draws) the pieces land on the pixels they were drawn for, so the View shows the window as the
//! output does.
//!
//! What a piece does not hold: a filter, a backdrop blur, a shader or an effect program, which the CPU rig does not draw
//! (the software renderer draws no shader or program on the output either).

use gnoblin_render::{Effects, Pass};
use gnoblin_render_frame::effect::{MAX_RADIUS, casts_inset, casts_outer};
use gnoblin_render_frame::image::Image;
use gnoblin_types::{Color, Rect, Scale, Size};
use smithay::utils::Rectangle;

use crate::raster::{self, Area, Patch, ShadowCast, Stroke};

/// How a node looks around its pixels, in its own plane: what a GPU renderer's layer of it carries.
#[derive(Clone, Copy, Debug)]
pub struct ViewLook<'a> {
    /// The effects of the node's own layer: a window's without its borders, which are its `ring`.
    pub effects: &'a Effects,
    /// The corner radius.
    pub radius: f32,
    /// The rectangle the corners round and a shadow that follows the frame is cast from, when it is not the node's own:
    /// the frame of a window, or of the window a decoration (a titlebar) belongs to.
    pub silhouette: Option<Rect>,
    /// A window's borders and the frame they run round, drawn over the window's children.
    pub ring: Option<(&'a Effects, Rect)>,
}

/// The pieces a node's look adds to its pixels, ready for the rig: each a premultiplied picture of a rectangle of the
/// node's plane.
#[derive(Debug, Default)]
pub struct Dressing {
    /// The drop shadows, drawn under the node's pixels.
    pub(crate) shadows: Option<Piece>,
    /// The background and the inset shadows, drawn under the node's pixels and inside its corners.
    pub(crate) under: Option<Piece>,
    /// The rounded corners the node's pixels and `under` are cut to.
    pub(crate) corners: Option<Corners>,
    /// The node's own borders, drawn over its pixels.
    pub(crate) over: Option<Piece>,
    /// A window's ring of borders, drawn over its children.
    pub(crate) ring: Option<Piece>,
}

/// A premultiplied picture of `area`, a rectangle of a node's plane.
#[derive(Debug)]
pub(crate) struct Piece {
    pub(crate) area: Rect,
    pub(crate) image: Image,
}

/// A rounded rectangle of a node's plane, which a node's pixels are cut to with an anti-aliased edge.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Corners {
    outline: Rect,
    radius: f32,
}

impl Corners {
    /// The share of the plane point (`u`, `v`), a pixel centre, inside the rounded rectangle.
    pub(crate) fn coverage(&self, u: f64, v: f64) -> f64 {
        f64::from(raster::point_coverage(
            u as f32 - self.outline.x as f32,
            v as f32 - self.outline.y as f32,
            self.outline.width as f32,
            self.outline.height as f32,
            self.radius,
        ))
    }
}

/// The pieces of `look` for a node whose rectangle in its own plane is `bounds`. A look that draws nothing gives no
/// pieces.
#[must_use]
pub fn dress(bounds: Rect, look: &ViewLook<'_>) -> Dressing {
    let dst = raster::area_of(bounds);
    let outline = look.silhouette.map_or(dst, raster::area_of);
    let radius = look.radius.clamp(0.0, MAX_RADIUS);
    let passes = look.effects.passes();
    let casts: Vec<ShadowCast> = passes
        .iter()
        .filter_map(|pass| match pass {
            Pass::Shadow(held) if casts_outer(held) => Some(ShadowCast::outer(
                held,
                if held.frame { outline } else { dst },
                radius,
                1.0,
                Scale::IDENTITY,
            )),
            _ => None,
        })
        .collect();
    let shadows = piece(casts.iter().map(|cast| cast.quad), |patch| {
        for cast in &casts {
            cast.draw(patch);
        }
    });
    let under_passes: Vec<&Pass> = passes
        .iter()
        .filter(|pass| match pass {
            Pass::Background { color } => color.a > 0.0,
            Pass::Shadow(held) => casts_inset(held),
            _ => false,
        })
        .collect();
    let under = piece((!under_passes.is_empty()).then_some(dst), |patch| {
        for pass in &under_passes {
            match pass {
                Pass::Background { color } => raster::fill(patch, dst, *color, color.a),
                Pass::Shadow(held) => ShadowCast::inset(held, dst, radius, 1.0, Scale::IDENTITY).draw(patch),
                _ => {}
            }
        }
    });
    let over = strokes(look.effects, outline, radius);
    let ring = look
        .ring
        .and_then(|(borders, frame)| strokes(borders, raster::area_of(frame), radius));
    Dressing {
        shadows,
        under,
        corners: (radius > 0.0).then_some(Corners {
            outline: raster::rect_of(outline),
            radius,
        }),
        over,
        ring,
    }
}

/// The borders of `effects` along `outline`, with corner `radius`, as one piece.
fn strokes(effects: &Effects, outline: Area, radius: f32) -> Option<Piece> {
    let rings: Vec<Stroke> = effects
        .passes()
        .iter()
        .filter_map(|pass| match pass {
            Pass::Border(held) => Stroke::new(held, outline, radius, Color::WHITE, 1.0, Scale::IDENTITY),
            _ => None,
        })
        .collect();
    piece(rings.iter().map(|ring| ring.quad), |patch| {
        for ring in &rings {
            ring.draw(patch);
        }
    })
}

/// A clear picture of the smallest rectangle that holds every one of `areas`, drawn by `draw`; `None` for no area.
fn piece(areas: impl IntoIterator<Item = Area>, draw: impl FnOnce(&mut Patch)) -> Option<Piece> {
    let area = areas
        .into_iter()
        .filter(|area| !area.is_empty())
        .reduce(Rectangle::merge)?;
    let (width, height) = (area.size.w as usize, area.size.h as usize);
    let mut patch = Patch {
        rect: area,
        bytes: vec![0; width * height * 4],
    };
    draw(&mut patch);
    let size = Size::new(area.size.w as u32, area.size.h as u32);
    let image = Image::new(size, width * 4, patch.bytes)?;
    Some(Piece {
        area: raster::rect_of(area),
        image,
    })
}

#[cfg(test)]
mod tests {
    use gnoblin_render::{Border, Shadow};

    use super::*;

    /// A black shadow of 0.4 alpha.
    fn shadow(offset: (f64, f64), blur: f32, frame: bool) -> Shadow {
        Shadow {
            offset: gnoblin_types::Vec3::new(offset.0, offset.1, 0.0),
            blur,
            spread: 0.0,
            opacity: 1.0,
            color: Color::new(0.0, 0.0, 0.0, 0.4),
            frame,
            inset: false,
        }
    }

    #[test]
    fn a_look_that_draws_nothing_has_no_pieces() {
        let effects = Effects::new();
        let dressing = dress(
            Rect::new(0, 0, 40, 30),
            &ViewLook {
                effects: &effects,
                radius: 0.0,
                silhouette: None,
                ring: None,
            },
        );
        assert!(dressing.shadows.is_none() && dressing.under.is_none() && dressing.over.is_none());
        assert!(dressing.corners.is_none() && dressing.ring.is_none());
    }

    /// A frame shadow is cast from the silhouette, so it reaches past a titlebar above the node; a shadow that does not
    /// follow the frame is cast from the node's own rectangle.
    #[test]
    fn a_frame_shadow_is_cast_from_the_silhouette() {
        let bounds = Rect::new(0, 0, 40, 30);
        let frame = Rect::new(0, -10, 40, 40);
        for (follows, top) in [(true, -10 - 6), (false, -6)] {
            let mut effects = Effects::new();
            effects
                .push(Pass::Shadow(shadow((0.0, 0.0), 6.0, follows)))
                .expect("a pass");
            let dressing = dress(
                bounds,
                &ViewLook {
                    effects: &effects,
                    radius: 0.0,
                    silhouette: Some(frame),
                    ring: None,
                },
            );
            let shadows = dressing.shadows.expect("the shadow's piece");
            assert_eq!(
                shadows.area.y, top,
                "frame {follows}: the shadow's quad reaches its blur past the shape"
            );
            let middle = shadows.image.colour_at(20, 20).expect("a pixel under the node");
            assert_eq!(
                middle[3], 102,
                "frame {follows}: full strength under the node, 0.4 of black"
            );
        }
    }

    /// A window's borders are a ring round its frame, apart from its own pixels, and its corners round the frame.
    #[test]
    fn a_windows_ring_runs_round_its_frame() {
        let effects = Effects::new();
        let mut borders = Effects::new();
        borders
            .push(Pass::Border(Border {
                width: 1.0,
                offset: 0.0,
                inset: true,
                color: Color::new(1.0, 1.0, 1.0, 1.0),
            }))
            .expect("a pass");
        let frame = Rect::new(0, -10, 40, 40);
        let dressing = dress(
            Rect::new(0, 0, 40, 30),
            &ViewLook {
                effects: &effects,
                radius: 6.0,
                silhouette: Some(frame),
                ring: Some((&borders, frame)),
            },
        );
        assert!(dressing.over.is_none(), "no border on the window's own layer");
        let ring = dressing.ring.expect("the ring");
        assert!(
            ring.area.y <= -10 && ring.area.y + ring.area.height as i32 >= 30,
            "round the whole frame: {:?}",
            ring.area
        );
        let corners = dressing.corners.expect("rounded");
        assert!(corners.coverage(20.5, 10.5) >= 1.0, "inside");
        assert!(corners.coverage(0.5, -9.5) <= 0.0, "the frame's own corner is cut");
    }
}
