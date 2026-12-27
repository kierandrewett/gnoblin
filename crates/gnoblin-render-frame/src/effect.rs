//! What a layer's effects mean in physical pixels: the one reading of an effect's parameters every renderer draws from.
//!
//! A renderer turns these numbers into GPU or CPU work and decides nothing about them: which filter a layer has and the
//! grade it implies, where an outer shadow's quad is and how far it blurs, what an inset shadow's offset, spread and blur
//! are, where a border's band of signed distance lies and how far its quad is grown, and how far a filter blur reaches. A
//! rounding or clamping rule changes here, once, and the GLES, Vulkan and software renderers change with it.
//!
//! Every function takes `factor`, the physical pixels to a logical one (the frame's scale), and answers in physical
//! pixels.

use gnoblin_render::{Border, Effects, FilterParams, Pass, PassInput, Program, ProgramPass, Shadow};
use gnoblin_types::{Rect, Size};

use crate::shader::uniforms::ProgramBlock;

use crate::grade::Grade;

/// The largest corner radius and blur radius a renderer draws, in physical pixels.
pub const MAX_RADIUS: f32 = 4096.0;

/// The layer's filter: the one [`Pass::Filter`] of its effects (an effect list holds at most one), or the filter that
/// changes nothing.
#[must_use]
pub fn filter_of(effects: &Effects) -> FilterParams {
    effects
        .passes()
        .iter()
        .find_map(|pass| match pass {
            Pass::Filter(filter) => Some(*filter),
            _ => None,
        })
        .unwrap_or(FilterParams::IDENTITY)
}

/// The grade a filter puts on colour: its saturation, brightness and contrast, in the order [`crate::grade::apply`] runs
/// them, and no grain. A filter that does not grade ([`FilterParams::grades`] is false) has every gain at 1, so its grade
/// is [`Grade::IDENTITY`].
#[must_use]
pub fn grade_of(filter: &FilterParams) -> Grade {
    Grade {
        saturate: filter.saturate,
        brightness: filter.brightness,
        contrast: filter.contrast,
        noise: 0.0,
    }
}

/// The blur settings of a filter: its radius in logical pixels, one sweep, no grade, tint or grain. The program of a filter
/// blur is the one every blur in Gnoblin draws (`gnoblin_blur`), over the node's own picture instead of the layers below it.
#[must_use]
pub fn filter_settings(filter: &FilterParams) -> gnoblin_blur::Settings {
    gnoblin_blur::Settings {
        radius: f64::from(filter.blur),
        passes: 1,
        downscale: 1,
        noise: 0.0,
        tint: [0.0; 4],
        saturation: 1.0,
        brightness: 1.0,
        contrast: 1.0,
    }
}

/// A blur in physical pixels: its radius, and how far everything it does reaches past the pixel it writes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlurReach {
    /// The radius, clamped to what a renderer draws.
    pub radius: f32,
    /// How far the result of a pixel depends on the pixels around it: the program's `pad` in physical pixels, rounded up.
    pub reach: u32,
}

impl BlurReach {
    /// A filter's blur of the picture of everything the layer paints, and no reach when it does not blur.
    #[must_use]
    pub fn filter(filter: &FilterParams, factor: f32) -> Self {
        let radius = (filter.blur * factor).clamp(0.0, MAX_RADIUS);
        let reach = gnoblin_blur::pad(&filter_settings(filter)).map_or(0, |pad| (pad as f32 * factor).ceil() as u32);
        Self { radius, reach }
    }
}

/// The program that blurs a filter's picture, which its first pass reads as `content`, or `None` when the filter does not blur.
///
/// Every renderer that draws programs draws a filter's blur with it; the picture is the layer's pieces over a transparent
/// target grown by [`BlurReach::reach`], and the last pass's picture, drawn at full resolution, is the blurred picture.
#[must_use]
pub fn filter_program(filter: &FilterParams) -> Option<Program> {
    // The program is made again only when the radius changes: building its sources and keys is work a frame does not repeat.
    static MADE: std::sync::Mutex<Vec<(u32, Program)>> = std::sync::Mutex::new(Vec::new());
    /// The radii kept, for the frames of a layer whose blur animates.
    const KEPT: usize = 16;
    let bits = filter.blur.to_bits();
    let mut made = MADE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, program)) = made.iter().find(|(held, _)| *held == bits) {
        return Some(program.clone());
    }
    let program = build_filter_program(filter)?;
    if made.len() == KEPT {
        made.remove(0);
    }
    made.push((bits, program.clone()));
    Some(program)
}

fn build_filter_program(filter: &FilterParams) -> Option<Program> {
    let plan = gnoblin_blur::plan_over(&filter_settings(filter), gnoblin_blur::Input::Content)?;
    let input = |input: gnoblin_blur::Input| match input {
        gnoblin_blur::Input::Backdrop => PassInput::Backdrop,
        gnoblin_blur::Input::Content => PassInput::Content,
        gnoblin_blur::Input::Pass(index) => PassInput::Pass(index),
    };
    let passes = plan
        .passes
        .iter()
        .map(|pass| {
            let params: Vec<f32> = pass.params.iter().map(|value| *value as f32).collect();
            ProgramPass::new(&pass.source, input(pass.first), None, pass.downscale, &params)
        })
        .collect();
    Some(Program::new(passes, plan.pad as f32))
}

/// Whether a shadow is an outer one that draws anything.
#[must_use]
pub fn casts_outer(shadow: &Shadow) -> bool {
    !shadow.inset && shadow.opacity > 0.0 && shadow.color.a > 0.0
}

/// Whether a shadow is an inset one that draws anything.
#[must_use]
pub fn casts_inset(shadow: &Shadow) -> bool {
    shadow.inset && shadow.opacity > 0.0 && shadow.color.a > 0.0
}

/// An outer shadow's quad and blur.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OuterShadow {
    /// The rectangle followed, moved by the offset and grown by the spread and by the blur rounded to a pixel. The shadow
    /// shader finds the shape the shadow is cast from by insetting this quad by the unrounded blur, so that shape is the
    /// quad's inner rectangle, not exactly the followed rectangle grown by the spread.
    pub quad: Rect,
    /// The blur, at least a pixel.
    pub blur: f32,
}

impl OuterShadow {
    /// The shadow `shadow` casts from `base`: the layer's shape when the shadow follows the frame, its own quad otherwise.
    /// The offset and the spread are whole pixels.
    #[must_use]
    pub fn of(base: Rect, shadow: &Shadow, factor: f32) -> Self {
        let blur = (shadow.blur * factor).clamp(1.0, MAX_RADIUS);
        let grow = blur.round() as i32 + (shadow.spread * factor).round() as i32;
        let offset = |axis: f64| (axis as f32 * factor).round() as i32;
        let quad = Rect::new(
            base.x + offset(shadow.offset.x) - grow,
            base.y + offset(shadow.offset.y) - grow,
            (base.width as i32 + 2 * grow).max(0) as u32,
            (base.height as i32 + 2 * grow).max(0) as u32,
        );
        Self { quad, blur }
    }
}

/// An inset shadow's parameters, which the inset shadow shader reads over the rectangle it is cast inwards from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InsetShadow {
    /// How far the hole is moved from the rectangle.
    pub offset: [f32; 2],
    /// How far the hole is shrunk on every side.
    pub spread: f32,
    /// How far inside the hole's edge the shadow falls to nothing, at least a pixel: `inset_shadow.wgsl` takes no less.
    pub blur: f32,
}

impl InsetShadow {
    /// The inset shadow `shadow` casts.
    #[must_use]
    pub fn of(shadow: &Shadow, factor: f32) -> Self {
        Self {
            offset: [shadow.offset.x as f32 * factor, shadow.offset.y as f32 * factor],
            spread: shadow.spread * factor,
            blur: (shadow.blur * factor).clamp(1.0, MAX_RADIUS),
        }
    }
}

/// A border's ring.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BorderRing {
    /// The shape grown by how far the ring reaches, and one pixel more for the antialiased fringe.
    pub quad: Rect,
    /// How far `quad` is grown past the shape on each side.
    pub grow: i32,
    /// The band of signed distance from the shape's edge the ring paints, near edge first: outside the shape, or inside it
    /// for an inset border.
    pub band: (f32, f32),
}

impl BorderRing {
    /// The ring `border` draws along `shape`, or `None` for a border that draws nothing.
    #[must_use]
    pub fn of(shape: Rect, border: &Border, factor: f32) -> Option<Self> {
        let width = border.width * factor;
        if width <= 0.0 || border.color.a <= 0.0 {
            return None;
        }
        let offset = border.offset * factor;
        let band = if border.inset {
            (-(offset + width), -offset)
        } else {
            (offset, offset + width)
        };
        let reach = if border.inset { -offset } else { offset + width };
        let grow = reach.max(0.0).ceil() as i32 + 1;
        let quad = Rect::new(
            shape.x - grow,
            shape.y - grow,
            shape.width + 2 * grow as u32,
            shape.height + 2 * grow as u32,
        );
        Some(Self { quad, grow, band })
    }
}

/// Everything a flat layer paints outside its own pixels and fills: `quad` (the layer's rectangle), `shape` (the
/// rectangle its corners round, a shadow that follows the frame and a border run along), every outer shadow and every
/// border. It is what a filter's picture holds before the blur's reach is added.
#[must_use]
pub fn painted(quad: Rect, shape: Rect, effects: &Effects, factor: f32) -> Rect {
    let mut painted = union(quad, shape);
    for pass in effects.passes() {
        match pass {
            Pass::Shadow(shadow) if casts_outer(shadow) => {
                let base = if shadow.frame { shape } else { quad };
                painted = union(painted, OuterShadow::of(base, shadow, factor).quad);
            }
            Pass::Border(border) => {
                if let Some(ring) = BorderRing::of(shape, border, factor) {
                    painted = union(painted, ring.quad);
                }
            }
            _ => {}
        }
    }
    painted
}

/// The smallest rectangle that holds both, an empty one's origin included.
fn union(first: Rect, second: Rect) -> Rect {
    let left = first.x.min(second.x);
    let top = first.y.min(second.y);
    let right = first.right().max(second.right());
    let bottom = first.bottom().max(second.bottom());
    Rect::new(
        left,
        top,
        (right - i64::from(left)) as u32,
        (bottom - i64::from(top)) as u32,
    )
}

/// Where a program's pictures lie on the output, in physical pixels, and the numbers its passes read about it.
///
/// Every picture of a program covers [`Self::area`]: the node's quad grown by the program's `pad` and clipped to the output.
/// A pass drawn at `1 / downscale` makes a picture of [`Self::size`]. The plugin sees `uv` over the area, so the numbers here
/// turn pixels into `uv`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProgramArea {
    /// The node's quad grown by the pad and clipped to the output.
    pub area: Rect,
    /// The node's own quad.
    pub node: Rect,
    /// Physical pixels to a logical one.
    pub factor: f32,
}

impl ProgramArea {
    /// The area of a program of `pad` logical pixels on a node of `node`, on an output of `output` pixels, or [`None`] when
    /// none of it is on the output.
    #[must_use]
    pub fn of(node: Rect, pad: f32, factor: f32, output: Size) -> Option<Self> {
        let grow = (pad.max(0.0) * factor).ceil() as i32;
        let grown = Rect::new(
            node.x.saturating_sub(grow),
            node.y.saturating_sub(grow),
            node.width.saturating_add(2 * grow.unsigned_abs()),
            node.height.saturating_add(2 * grow.unsigned_abs()),
        );
        let area = grown.intersection(Rect::from_size(output))?;
        Some(Self { area, node, factor })
    }

    /// The size of the picture of a pass drawn at `1 / downscale` of full resolution: the area's, divided and rounded up.
    #[must_use]
    pub fn size(&self, downscale: u32) -> Size {
        let downscale = downscale.max(1);
        Size::new(
            self.area.width.div_ceil(downscale).max(1),
            self.area.height.div_ceil(downscale).max(1),
        )
    }

    /// `rect`, a rectangle of the output, as origin and size in `uv` over the area.
    #[must_use]
    pub fn uv_of(&self, rect: Rect) -> [f32; 4] {
        let (width, height) = (self.area.width as f32, self.area.height as f32);
        [
            (rect.x - self.area.x) as f32 / width,
            (rect.y - self.area.y) as f32 / height,
            rect.width as f32 / width,
            rect.height as f32 / height,
        ]
    }

    /// The block a draw of `pass` reads: its inputs are pictures of `first` and `second` pixels, it draws into a picture of
    /// `target` pixels, and covers `covered` of the output. `second_src` maps `uv` onto the second input's texture.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn block(
        &self,
        pass: &ProgramPass,
        time: f32,
        first: Size,
        second: Option<Size>,
        target: Size,
        covered: Rect,
        second_src: [f32; 4],
    ) -> ProgramBlock {
        let texel = |size: Size| [1.0 / size.width.max(1) as f32, 1.0 / size.height.max(1) as f32];
        let [first_x, first_y] = texel(first);
        let [second_x, second_y] = second.map_or([0.0, 0.0], texel);
        let [target_x, target_y] = texel(target);
        let [node_x, node_y, node_w, node_h] = self.uv_of(self.node);
        ProgramBlock {
            params: pass.params_padded(),
            time,
            texels: [first_x, first_y, second_x, second_y],
            pixels: [
                target_x,
                target_y,
                self.factor / self.area.width as f32,
                self.factor / self.area.height as f32,
            ],
            node: [node_x, node_y, node_x + node_w, node_y + node_h],
            area: self.uv_of(covered),
            second_src,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gnoblin_render::Vec3;
    use gnoblin_types::Color;

    fn shadow(blur: f32, spread: f32, offset: (f64, f64)) -> Shadow {
        Shadow {
            offset: Vec3 {
                x: offset.0,
                y: offset.1,
                z: 0.0,
            },
            blur,
            spread,
            opacity: 1.0,
            color: Color::BLACK,
            frame: false,
            inset: false,
        }
    }

    fn border(width: f32, offset: f32, inset: bool) -> Border {
        Border {
            width,
            offset,
            inset,
            color: Color::WHITE,
        }
    }

    #[test]
    fn a_filter_that_does_not_grade_has_the_identity_grade() {
        let blur_only = FilterParams {
            blur: 6.0,
            ..FilterParams::IDENTITY
        };
        assert!(!blur_only.grades());
        assert_eq!(grade_of(&blur_only), Grade::IDENTITY);
        let graded = FilterParams {
            saturate: 0.5,
            ..FilterParams::IDENTITY
        };
        assert!(graded.grades());
        assert_eq!(
            grade_of(&graded),
            Grade {
                saturate: 0.5,
                ..Grade::IDENTITY
            }
        );
    }

    #[test]
    fn a_layer_without_a_filter_has_the_identity_filter() {
        assert_eq!(filter_of(&Effects::new()), FilterParams::IDENTITY);
        let mut effects = Effects::new();
        let filter = FilterParams {
            contrast: 1.5,
            ..FilterParams::IDENTITY
        };
        effects.push(Pass::Filter(filter)).expect("a filter");
        assert_eq!(filter_of(&effects), filter);
    }

    #[test]
    fn a_filter_blur_reaches_as_far_as_its_program_reads() {
        let filter = FilterParams {
            blur: 3.0,
            ..FilterParams::IDENTITY
        };
        let pad = gnoblin_blur::pad(&filter_settings(&filter)).expect("a blur");
        assert_eq!(
            BlurReach::filter(&filter, 2.0),
            BlurReach {
                radius: 6.0,
                reach: (pad as f32 * 2.0).ceil() as u32
            }
        );
        // A filter that does not blur reaches nothing.
        assert_eq!(
            BlurReach::filter(&FilterParams::IDENTITY, 2.0),
            BlurReach { radius: 0.0, reach: 0 }
        );
        assert!(filter_program(&FilterParams::IDENTITY).is_none());
    }

    #[test]
    fn a_filter_blur_is_the_blur_program_over_the_layers_own_picture() {
        let filter = FilterParams {
            blur: 8.0,
            ..FilterParams::IDENTITY
        };
        let program = filter_program(&filter).expect("a program");
        assert!(program.reads(PassInput::Content));
        assert!(!program.reads(PassInput::Backdrop));
        let last = program.passes().last().expect("a pass");
        assert_eq!(last.downscale(), 1, "the blurred picture is at full resolution");
        let plan = gnoblin_blur::plan_over(&filter_settings(&filter), gnoblin_blur::Input::Content).expect("a plan");
        assert_eq!(program.passes().len(), plan.passes.len());
        assert_eq!(program.pad(), plan.pad as f32);
        // One sweep of sigma `radius / 2`: the same strength as the two sweeps of the nine taps it replaces.
        assert_eq!(plan.passes.iter().filter(|pass| pass.params.len() == 5).count(), 2);
        assert_eq!(plan.passes.last().expect("a resolve").params[..4], [1.0, 1.0, 1.0, 0.0]);
    }

    #[test]
    fn every_pass_of_every_blur_the_plan_makes_is_a_valid_program_pass() {
        use crate::shader::program::validate;
        for (radius, downscale, passes) in [(1.0, 1, 1), (8.0, 1, 1), (12.0, 2, 3), (40.0, 2, 3), (100.0, 1, 8)] {
            let settings = gnoblin_blur::Settings {
                radius,
                downscale,
                passes,
                ..gnoblin_blur::Settings::default()
            };
            let plan = gnoblin_blur::plan(&settings).expect("a plan");
            assert!(
                plan.passes.len() <= gnoblin_render::MAX_PROGRAM_PASSES,
                "radius {radius}: {} passes make a program the renderers accept",
                plan.passes.len()
            );
            for pass in &plan.passes {
                validate(&pass.source).unwrap_or_else(|error| panic!("radius {radius}: {error}"));
            }
            let resolves = [
                gnoblin_blur::masked_resolve(&[[0.0, 0.0, 40.0, 20.0], [50.0, 0.0, 10.0, 20.0]], &plan),
                gnoblin_blur::alpha_masked_resolve(0.25, &plan),
            ];
            for source in resolves {
                validate(&source).unwrap_or_else(|error| panic!("radius {radius}: {error}"));
            }
        }
    }

    #[test]
    fn an_outer_shadow_is_the_base_moved_and_grown_by_whole_pixels() {
        let cast = OuterShadow::of(Rect::new(10, 10, 20, 10), &shadow(2.4, 1.2, (1.4, -2.6)), 1.0);
        // The blur rounds to 2 and the spread to 1, so the quad grows by 3; the offset rounds to (1, -3).
        assert_eq!(cast.quad, Rect::new(8, 4, 26, 16));
        assert_eq!(cast.blur, 2.4);
        // A blur under a pixel is a pixel; a spread that eats the base leaves an empty quad, not a negative one.
        let thin = OuterShadow::of(Rect::new(0, 0, 4, 4), &shadow(0.0, -10.0, (0.0, 0.0)), 1.0);
        assert_eq!(thin.blur, 1.0);
        assert!(thin.quad.is_empty());
    }

    #[test]
    fn an_inset_shadow_has_at_least_a_pixel_of_blur() {
        let mut held = shadow(0.0, 2.0, (1.0, 3.0));
        held.inset = true;
        assert!(casts_inset(&held) && !casts_outer(&held));
        assert_eq!(
            InsetShadow::of(&held, 2.0),
            InsetShadow {
                offset: [2.0, 6.0],
                spread: 4.0,
                blur: 1.0
            }
        );
    }

    #[test]
    fn a_border_ring_is_its_band_and_the_shape_grown_past_it() {
        let shape = Rect::new(10, 10, 20, 20);
        let outside = BorderRing::of(shape, &border(2.0, 1.0, false), 1.0).expect("a ring");
        assert_eq!(outside.band, (1.0, 3.0));
        assert_eq!(outside.grow, 4);
        assert_eq!(outside.quad, Rect::new(6, 6, 28, 28));
        let inside = BorderRing::of(shape, &border(2.0, 1.0, true), 1.0).expect("a ring");
        assert_eq!(inside.band, (-3.0, -1.0));
        assert_eq!(
            inside.grow, 1,
            "an inset ring reaches nothing outside, and the fringe is a pixel"
        );
        assert!(BorderRing::of(shape, &border(0.0, 1.0, false), 1.0).is_none());
    }

    #[test]
    fn what_a_layer_paints_holds_its_shadows_and_borders() {
        let quad = Rect::new(10, 10, 20, 20);
        let mut effects = Effects::new();
        effects
            .push(Pass::Shadow(shadow(2.0, 0.0, (0.0, 5.0))))
            .expect("a shadow");
        effects.push(Pass::Border(border(1.0, 0.0, false))).expect("a border");
        // The shadow grows the quad by 2 and moves it 5 down; the border grows the shape by 2.
        assert_eq!(painted(quad, quad, &effects, 1.0), Rect::new(8, 8, 24, 29));
        assert_eq!(painted(quad, quad, &Effects::new(), 1.0), quad);
    }
}
