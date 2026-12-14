//! How a node of a View's source looks around its pixels when the View is drawn on the CPU ([`crate::render_rig_dressed`]):
//! its drop shadows, its background and inset shadows, its rounded corners, its borders and, for a window, the ring of
//! borders round its whole frame.
//!
//! The GPU renderers draw a View from the layers the composer describes, each with its corner radius, its silhouette and
//! its effects, exactly as they draw the output. The CPU rig draws a node's pixels through the camera instead, so the
//! pieces of the node's look are drawn first, here, in the node's own plane at the View's scale (the pixels a logical
//! pixel of the picture takes), with the arithmetic the software renderer draws an output of that scale with
//! ([`crate::raster`]), and the rig then places each piece like a picture of the node's plane. Under an orthographic
//! camera of one unit to the logical pixel (a picture of a window at its own size, as the overview draws) the pieces land
//! on the pixels they were drawn for, so the View shows the window as the output does.
//!
//! What a piece does not hold: a filter, a backdrop blur, a shader or an effect program, which the CPU rig does not draw
//! (the software renderer draws no shader or program on the output either).

use gnoblin_render::{Effects, Pass};
use gnoblin_render_frame::effect::{MAX_RADIUS, casts_inset, casts_outer};
use gnoblin_render_frame::geometry::physical_rect;
use gnoblin_render_frame::image::Image;
use gnoblin_types::{Color, Rect, RectF, Scale, Size};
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
    pub(crate) area: RectF,
    pub(crate) image: Image,
}

/// A rounded rectangle of a node's plane, which a node's pixels are cut to with an anti-aliased edge. It is stated in
/// pixels, `scale` to the plane's unit, as the corners of a layer on an output of that scale are.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Corners {
    outline: Rect,
    radius: f32,
    scale: f64,
}

impl Corners {
    /// The share of the plane point (`u`, `v`), a pixel centre, inside the rounded rectangle.
    pub(crate) fn coverage(&self, u: f64, v: f64) -> f64 {
        f64::from(raster::point_coverage(
            (u * self.scale) as f32 - self.outline.x as f32,
            (v * self.scale) as f32 - self.outline.y as f32,
            self.outline.width as f32,
            self.outline.height as f32,
            self.radius,
        ))
    }
}

/// The pieces of `look` for a node whose rectangle in its own plane is `bounds`, drawn at `scale` pixels to the
/// plane's unit. A look that draws nothing gives no pieces.
#[must_use]
pub fn dress(bounds: Rect, look: &ViewLook<'_>, scale: Scale) -> Dressing {
    let dst = physical_rect(bounds, scale);
    let outline = look
        .silhouette
        .map_or(dst, |silhouette| physical_rect(silhouette, scale));
    let radius = (look.radius * scale.as_f64() as f32).clamp(0.0, MAX_RADIUS);
    let passes = look.effects.passes();
    let casts: Vec<ShadowCast> = passes
        .iter()
        .filter_map(|pass| match pass {
            Pass::Shadow(held) if casts_outer(held) => Some(ShadowCast::outer(
                held,
                if held.frame { outline } else { dst },
                radius,
                1.0,
                scale,
            )),
            _ => None,
        })
        .collect();
    let shadows = piece(scale, casts.iter().map(|cast| cast.quad), |patch| {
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
    let under = piece(scale, (!under_passes.is_empty()).then_some(dst), |patch| {
        for pass in &under_passes {
            match pass {
                Pass::Background { color } => raster::fill(patch, dst, *color, color.a),
                Pass::Shadow(held) => ShadowCast::inset(held, dst, radius, 1.0, scale).draw(patch),
                _ => {}
            }
        }
    });
    let over = strokes(look.effects, outline, radius, scale);
    let ring = look
        .ring
        .and_then(|(borders, frame)| strokes(borders, physical_rect(frame, scale), radius, scale));
    Dressing {
        shadows,
        under,
        corners: (radius > 0.0).then_some(Corners {
            outline: raster::rect_of(outline),
            radius,
            scale: scale.as_f64(),
        }),
        over,
        ring,
    }
}

/// The borders of `effects` along `outline`, with corner `radius`, both in pixels, as one piece.
fn strokes(effects: &Effects, outline: Area, radius: f32, scale: Scale) -> Option<Piece> {
    let rings: Vec<Stroke> = effects
        .passes()
        .iter()
        .filter_map(|pass| match pass {
            Pass::Border(held) => Stroke::new(held, outline, radius, Color::WHITE, 1.0, scale),
            _ => None,
        })
        .collect();
    piece(scale, rings.iter().map(|ring| ring.quad), |patch| {
        for ring in &rings {
            ring.draw(patch);
        }
    })
}

/// A clear picture of the smallest rectangle of pixels that holds every one of `areas`, drawn by `draw`, as a piece of
/// the plane at `scale` pixels to its unit; `None` for no area.
fn piece(scale: Scale, areas: impl IntoIterator<Item = Area>, draw: impl FnOnce(&mut Patch)) -> Option<Piece> {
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
    let ratio = scale.as_f64();
    Some(Piece {
        area: RectF::new(
            f64::from(area.loc.x) / ratio,
            f64::from(area.loc.y) / ratio,
            f64::from(area.size.w) / ratio,
            f64::from(area.size.h) / ratio,
        ),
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
            Scale::IDENTITY,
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
        for (follows, top) in [(true, -16.0), (false, -6.0)] {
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
                Scale::IDENTITY,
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

    /// At a scale of 2 a piece holds two pixels to the plane's unit and covers the same part of the plane.
    #[test]
    fn a_piece_at_a_scale_covers_the_same_plane_with_more_pixels() {
        let mut effects = Effects::new();
        effects
            .push(Pass::Shadow(shadow((0.0, 0.0), 6.0, false)))
            .expect("a pass");
        let look = ViewLook {
            effects: &effects,
            radius: 4.0,
            silhouette: None,
            ring: None,
        };
        let one = dress(Rect::new(0, 0, 40, 30), &look, Scale::IDENTITY);
        let two = dress(Rect::new(0, 0, 40, 30), &look, Scale::integral(2));
        let (one, two) = (one.shadows.expect("a shadow"), two.shadows.expect("a shadow"));
        assert_eq!(one.area, two.area, "the same part of the plane");
        assert_eq!(
            two.image.size().width,
            one.image.size().width * 2,
            "twice the pixels across"
        );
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
            Scale::IDENTITY,
        );
        assert!(dressing.over.is_none(), "no border on the window's own layer");
        let ring = dressing.ring.expect("the ring");
        assert!(
            ring.area.y <= -10.0 && ring.area.y + ring.area.height >= 30.0,
            "round the whole frame: {:?}",
            ring.area
        );
        let corners = dressing.corners.expect("rounded");
        assert!(corners.coverage(20.5, 10.5) >= 1.0, "inside");
        assert!(corners.coverage(0.5, -9.5) <= 0.0, "the frame's own corner is cut");
    }
}
