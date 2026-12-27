//! The blur as an effect program: the passes, their WGSL and their numbers.
//!
//! Every blur in Gnoblin is this program: the `blur` plugin's, for a window, a layer-shell surface or a node its tags ask for,
//! a plugin's own card, which gives its node [`plan`]'s passes as a `program` effect beside the shadow and the border it also
//! has, and a window's `filter` blur. The passes are plain data: a caller turns each [`PassPlan`] into the `program` effect of
//! its own API.
//!
//! # The passes
//!
//! A blur is a Gaussian of sigma `radius / 2 * sqrt(passes)` logical pixels, made so that no pass reads its picture more sparsely
//! than the pixels it has: a sparse read lets the picture's finest detail through as a comb, which is what a coarse blur looks
//! like.
//!
//! 1. **Reduce**, once for each halving from full resolution to `1 / reduction` of the program's area: the picture read with a
//!    13-tap filter (a 6 by 6 pixel tent) and drawn at half the size. The reduction is `downscale`, or more when the radius needs
//!    it: a sweep reads the picture one pixel apart, so a wide blur is made on a small picture. Without it the sweeps would
//!    skip pixels.
//! 2. **Sweeps**, `passes` times: a horizontal and then a vertical Gaussian over the reduced picture, one pixel apart, with the
//!    weights of two neighbouring pixels folded into one linear read (15 reads reach 14 pixels each way). Each sweep has the sigma
//!    of the blur less what the filters before and after already spent, so the whole is the blur the radius says whatever the
//!    reduction.
//! 3. **Resolve**, at full resolution: the blurred picture read back with a cubic B-spline (four linear reads), so a picture
//!    made at a fraction of the size has no seams, then graded (saturation, brightness, contrast about mid grey), mixed with the
//!    tint by its alpha, and given grain: the PCG hash of each pixel's position from the window's own top-left, so the grain
//!    moves with the window and every renderer draws the same.
//!
//! The program works in logical pixels for the radius and in the picture's own pixels for its reads, so a window on a scaled
//! output has the same blur as one on an unscaled output. The reduction assumes an output of at most twice the scale; a higher
//! scale spaces the taps of a sweep further apart, which only softens the result.
//!
//! The program reads as far around the window as its passes reach, which is its `pad`: `3.5 * sigma + 5 * reduction + 1`
//! logical pixels.

// This file reads nothing of the SDK, so the `gnoblin-blur` crate compiles the same source (with `#[path]`) for the renderers
// and the tools: one program, no copy.

/// The most sweeps (each a horizontal and a vertical pass) a blur makes.
pub const MAX_PASSES: u32 = 8;

/// The largest radius, in logical pixels.
pub const MAX_RADIUS: f64 = 100.0;

/// The divisors of full resolution the blur may run at.
pub const DOWNSCALES: [u32; 6] = [1, 2, 4, 8, 16, 32];

/// The most passes a program runs (`gnoblin_render::MAX_PROGRAM_PASSES`).
const MAX_PROGRAM_PASSES: usize = 20;

/// The widest sweep the 15 reads of one pass keep sharp, as the sigma of its Gaussian in pixels: they reach 14 pixels each
/// way, 3.5 sigma.
const MAX_SIGMA: f64 = 4.0;

/// The scale of the output the reduction is chosen for: a sweep at this scale has taps one pixel apart. A higher scale spaces
/// them further.
const REFERENCE_SCALE: f64 = 2.0;

/// One halving of the picture: a filter of 13 linear reads over a 6 by 6 pixel square of the picture being reduced, weighted
/// as a tent. Each read at a whole pixel offset from the middle of four pixels takes the average of those four, so the taps
/// overlap and no pixel is skipped.
#[doc(hidden)]
pub const REDUCE: &str = "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {
    let o = first_texel();
    let centre = first(uv) * 0.125;
    let corners = first(uv + vec2<f32>(-2.0, -2.0) * o) + first(uv + vec2<f32>(2.0, -2.0) * o)
        + first(uv + vec2<f32>(-2.0, 2.0) * o) + first(uv + vec2<f32>(2.0, 2.0) * o);
    let edges = first(uv + vec2<f32>(0.0, -2.0) * o) + first(uv + vec2<f32>(-2.0, 0.0) * o)
        + first(uv + vec2<f32>(2.0, 0.0) * o) + first(uv + vec2<f32>(0.0, 2.0) * o);
    let inner = first(uv + vec2<f32>(-1.0, -1.0) * o) + first(uv + vec2<f32>(1.0, -1.0) * o)
        + first(uv + vec2<f32>(-1.0, 1.0) * o) + first(uv + vec2<f32>(1.0, 1.0) * o);
    return centre + corners * 0.03125 + edges * 0.0625 + inner * 0.125;
}
";

/// One sweep of the Gaussian along `(p[2], p[3])`: a pixel is the weighted sum of its neighbours one pixel apart, the weights of
/// each pair of neighbours folded into one linear read. `p[0]` is the sigma of the sweep in logical pixels, `p[1]` the variance in
/// physical pixels squared that the filters around the sweeps already spend (taken off before the sweep spends its own), and
/// `p[4]` the reduction.
#[doc(hidden)]
pub const SWEEP: &str = "fn gauss(x: f32, sigma: f32) -> f32 {
    return exp(-0.5 * x * x / (sigma * sigma));
}

fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {
    let axis = vec2<f32>(p[2], p[3]);
    let texel = dot(target_texel(), axis);
    let physical = dot(logical_pixel(), axis) / texel * p[4];
    let variance = max(p[0] * p[0] * physical * physical - p[1], 0.0);
    let sigma = max(sqrt(variance) / p[4], 0.05);
    let spacing = max(1.0, sigma / 4.0);
    let step = axis * texel;
    var total = first(uv);
    var weight = 1.0;
    for (var i = 1; i <= 7; i++) {
        let near = f32(2 * i - 1) * spacing;
        let far = near + spacing;
        let w_near = gauss(near, sigma);
        let w_far = gauss(far, sigma);
        let both = w_near + w_far;
        let offset = (near + w_far / max(both, 1e-20) * spacing) * step;
        total += (first(uv + offset) + first(uv - offset)) * both;
        weight += 2.0 * both;
    }
    return total / weight;
}
";

/// The picture a sweep drew, read at `uv` through a cubic B-spline (the usual four linear reads). A picture
/// at a fraction of the size read through a linear filter has a seam at every pixel of its own; the spline has none.
const SPLINE: &str = "fn spline(uv: vec2<f32>) -> vec4<f32> {
    let texel = first_texel();
    let at = uv / texel - vec2<f32>(0.5);
    let base = floor(at);
    let f = at - base;
    let f2 = f * f;
    let f3 = f2 * f;
    let w0 = (vec2<f32>(1.0) - f) * (vec2<f32>(1.0) - f) * (vec2<f32>(1.0) - f) / 6.0;
    let w1 = (3.0 * f3 - 6.0 * f2 + vec2<f32>(4.0)) / 6.0;
    let w2 = (-3.0 * f3 + 3.0 * f2 + 3.0 * f + vec2<f32>(1.0)) / 6.0;
    let w3 = f3 / 6.0;
    let g0 = w0 + w1;
    let g1 = w2 + w3;
    let h0 = (base - vec2<f32>(0.5) + w1 / g0) * texel;
    let h1 = (base + vec2<f32>(1.5) + w3 / g1) * texel;
    let top = first(vec2<f32>(h0.x, h0.y)) * g0.x + first(vec2<f32>(h1.x, h0.y)) * g1.x;
    let bottom = first(vec2<f32>(h0.x, h1.y)) * g0.x + first(vec2<f32>(h1.x, h1.y)) * g1.x;
    return top * g0.y + bottom * g1.y;
}
";

/// The write: the blurred picture, graded by saturation `p[0]`, brightness `p[1]` and contrast `p[2]`, given grain of strength
/// `p[3]` and mixed with the tint `p[4..8]` (straight colour, by its alpha). `REDUCTION` is how many times smaller the picture is
/// than the output: 1 reads it as it is, more reads it through the spline.
const RESOLVE: &str = "fn pcg(value: u32) -> u32 {
    let state = value * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {
    var c = first(uv);
    if (REDUCTION > 1.0) {
        c = spline(uv);
    }
    let luma = dot(c.rgb, vec3<f32>(0.213, 0.715, 0.072));
    let saturated = clamp(vec3<f32>(luma) + (c.rgb - vec3<f32>(luma)) * p[0], vec3<f32>(0.0), vec3<f32>(1.0));
    let lit = clamp(saturated * p[1], vec3<f32>(0.0), vec3<f32>(1.0));
    let graded = clamp((lit - vec3<f32>(0.5)) * p[2] + vec3<f32>(0.5), vec3<f32>(0.0), vec3<f32>(1.0));
    let tinted = mix(graded, vec3<f32>(p[4], p[5], p[6]), p[7]);
    let pixel = vec2<u32>(max(floor((uv - node_rect().xy) / target_texel()), vec2<f32>(0.0)));
    let hash = pcg(pixel.x ^ pcg(pixel.y));
    let grain = (f32(hash) / 4294967295.0 - 0.5) * p[3] * 0.0625;
    return vec4<f32>(clamp(tinted + vec3<f32>(grain), vec3<f32>(0.0), vec3<f32>(1.0)), c.a);
}
";

/// The source of the resolve for a picture `reduction` times smaller than the output.
fn resolve_source(reduction: u32) -> String {
    format!("const REDUCTION: f32 = {reduction}.0;\n\n{SPLINE}\n{RESOLVE}")
}

/// How the blur looks: what the plugin's `config.kdl` block sets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// The blur radius in logical pixels, 0 to [`MAX_RADIUS`]; 0 is no blur.
    pub radius: f64,
    /// How many times the sweeps run, 1 to [`MAX_PASSES`].
    pub passes: u32,
    /// The least divisor of full resolution the sweeps run at: one of [`DOWNSCALES`]. A wide blur runs at a larger one.
    pub downscale: u32,
    /// Grain, 0 (none) to 1.
    pub noise: f64,
    /// The tint as straight red, green, blue and alpha, each 0 to 1; alpha 0 is no tint.
    pub tint: [f64; 4],
    /// The saturation gain, 0 (grey) to 2; 1 changes nothing.
    pub saturation: f64,
    /// The brightness gain, 0 to 2; 1 changes nothing.
    pub brightness: f64,
    /// The contrast gain about mid grey, 0 to 2; 1 changes nothing.
    pub contrast: f64,
}

impl Default for Settings {
    /// A 12 pixel radius, three sweeps at half resolution at least, no grain, no tint and no grade.
    fn default() -> Self {
        Self {
            radius: 12.0,
            passes: 3,
            downscale: 2,
            noise: 0.0,
            tint: [0.0; 4],
            saturation: 1.0,
            brightness: 1.0,
            contrast: 1.0,
        }
    }
}

/// What a pass reads with `first(uv)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// The layers below the window.
    Backdrop,
    /// The node's own pixels: what a `filter` blur reads. Only the renderers' filter blur uses it.
    #[doc(hidden)]
    Content,
    /// The picture an earlier pass drew, by its index.
    Pass(u8),
}

impl Input {
    /// The input as the effect wire spells it.
    #[must_use]
    pub fn spelling(self) -> String {
        match self {
            Self::Backdrop => "backdrop".to_owned(),
            Self::Content => "content".to_owned(),
            Self::Pass(index) => format!("pass:{index}"),
        }
    }
}

/// One pass of the program.
#[derive(Clone, Debug, PartialEq)]
pub struct PassPlan {
    pub source: String,
    pub first: Input,
    /// The divisor of full resolution its picture is drawn at.
    pub downscale: u32,
    pub params: Vec<f64>,
}

/// The program of a blur: its passes and how far around the window they read in logical pixels. Pass it to
/// [`masked_resolve`] or [`alpha_masked_resolve`] to replace the last pass with one that draws only part of the window.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub passes: Vec<PassPlan>,
    pub pad: f64,
    /// How many times smaller than the output the sweeps' picture is: the resolve at the end of the program is made for it.
    #[doc(hidden)]
    pub reduction: u32,
}

/// The variance, in physical pixels squared along one axis, that reducing a picture to `1 / reduction` of the output and reading
/// it back through the spline spends: each halving spends 1.75 pixels squared of the picture it reads (the 13 taps' offsets and
/// the four pixels each averages), and the spline 1/3 pixel squared of the picture it reads. Nothing is spent at full resolution.
fn spent_variance(reduction: u32) -> f64 {
    if reduction <= 1 {
        return 0.0;
    }
    let (mut variance, mut pixel) = (0.0, 1.0);
    let mut size = 1;
    while size < reduction {
        variance += 1.75 * pixel * pixel;
        pixel *= 2.0;
        size *= 2;
    }
    variance + f64::from(reduction).powi(2) / 3.0
}

/// How many halvings the picture is reduced by and how many sweeps run: the fewest halvings, at least those `downscale` asks
/// for, at which a sweep of the blur has a sigma of at most [`MAX_SIGMA`] pixels of the reduced picture. The program holds
/// [`MAX_PROGRAM_PASSES`] passes, so the sweeps that fit are all that run when the radius needs the most halvings, and each
/// of them is then wider so that the blur is the same.
fn shape(radius: f64, passes: u32, downscale: u32) -> (u32, u32) {
    let least = DOWNSCALES
        .iter()
        .rposition(|scale| *scale <= downscale.max(1))
        .unwrap_or(0);
    let last = DOWNSCALES.len() - 1;
    for (halvings, scale) in DOWNSCALES.iter().enumerate().skip(least) {
        let sweeps = passes.min(((MAX_PROGRAM_PASSES - 1 - halvings) / 2) as u32).max(1);
        let sigma = radius / 2.0 * (f64::from(passes) / f64::from(sweeps)).sqrt();
        if sigma * REFERENCE_SCALE / f64::from(*scale) <= MAX_SIGMA || halvings == last {
            return (halvings as u32, sweeps);
        }
    }
    (last as u32, 1)
}

/// The program that blurs the layers below a node with `settings`, or `None` for a radius of 0, which blurs nothing. Every value
/// is brought into its range first; a downscale that is not one of [`DOWNSCALES`] is the largest of them below it.
#[must_use]
pub fn plan(settings: &Settings) -> Option<Plan> {
    plan_over(settings, Input::Backdrop)
}

/// How far around a node the program of `settings` reads, in logical pixels: the `pad` of its [`Plan`], without building the
/// program. `None` for a radius of 0, which blurs nothing.
#[must_use]
pub fn pad(settings: &Settings) -> Option<f64> {
    let (radius, passes, _, reduction) = measured(settings)?;
    Some(pad_of(radius, passes, reduction))
}

/// The settings' radius in range, passes in range, sweeps that fit and the reduction, or `None` when nothing is blurred.
fn measured(settings: &Settings) -> Option<(f64, u32, u32, u32)> {
    let radius = if settings.radius.is_finite() {
        settings.radius.clamp(0.0, MAX_RADIUS)
    } else {
        0.0
    };
    if radius <= 0.0 {
        return None;
    }
    let passes = settings.passes.clamp(1, MAX_PASSES);
    let (halvings, sweeps) = shape(radius, passes, settings.downscale);
    Some((radius, passes, sweeps, DOWNSCALES[halvings as usize]))
}

fn pad_of(radius: f64, passes: u32, reduction: u32) -> f64 {
    (3.5 * (radius / 2.0 * f64::from(passes).sqrt())).ceil() + 5.0 * f64::from(reduction) + 1.0
}

/// The program that blurs `source` (the backdrop, or the node's own pixels) with `settings`: [`plan`] for any first input.
/// The renderers' filter blur is the one caller that reads the node's own pixels.
#[doc(hidden)]
#[must_use]
pub fn plan_over(settings: &Settings, source: Input) -> Option<Plan> {
    let (radius, passes, sweeps, reduction) = measured(settings)?;
    let unit = |value: f64| if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 };
    let gain = |value: f64| if value.is_finite() { value.clamp(0.0, 2.0) } else { 1.0 };
    let mut passes_of: Vec<PassPlan> = Vec::new();
    let mut last = source;
    let push = |passes: &mut Vec<PassPlan>, source: String, first: Input, scale: u32, params: Vec<f64>| {
        passes.push(PassPlan {
            source,
            first,
            downscale: scale,
            params,
        });
        Input::Pass((passes.len() - 1) as u8)
    };
    let mut scale = 1;
    while scale < reduction {
        scale *= 2;
        last = push(&mut passes_of, REDUCE.to_owned(), last, scale, Vec::new());
    }
    // Each sweep has the sigma of the blur in logical pixels, split over the sweeps that run, and its share of what the
    // filters spend.
    let sigma = radius / 2.0 * (f64::from(passes) / f64::from(sweeps)).sqrt();
    let spent = spent_variance(reduction) / f64::from(sweeps);
    let reduction_param = f64::from(reduction);
    for _ in 0..sweeps {
        last = push(
            &mut passes_of,
            SWEEP.to_owned(),
            last,
            reduction,
            vec![sigma, spent, 1.0, 0.0, reduction_param],
        );
        last = push(
            &mut passes_of,
            SWEEP.to_owned(),
            last,
            reduction,
            vec![sigma, spent, 0.0, 1.0, reduction_param],
        );
    }
    let [red, green, blue, alpha] = settings.tint.map(unit);
    push(
        &mut passes_of,
        resolve_source(reduction),
        last,
        1,
        vec![
            gain(settings.saturation),
            gain(settings.brightness),
            gain(settings.contrast),
            unit(settings.noise),
            red,
            green,
            blue,
            alpha,
        ],
    );
    Some(Plan {
        passes: passes_of,
        pad: pad_of(radius, passes, reduction),
        reduction,
    })
}

/// The most rectangles a masked resolve tests; a region of more is drawn as the one rectangle that holds them all.
pub const MAX_MASK_RECTS: usize = 32;

/// The resolve of `plan`, drawn only inside `rects`: each `[x, y, width, height]` in logical pixels from the window's
/// top-left, as a window's `blur_region` gives them. It is the plan's own resolve behind a test of the pixel's place, and
/// draws nothing outside the rectangles. More than [`MAX_MASK_RECTS`] are tested as the one rectangle that holds them all.
#[must_use]
pub fn masked_resolve(rects: &[[f64; 4]], plan: &Plan) -> String {
    let bounded;
    let rects = if rects.len() > MAX_MASK_RECTS {
        let left = rects.iter().map(|rect| rect[0]).fold(f64::INFINITY, f64::min);
        let top = rects.iter().map(|rect| rect[1]).fold(f64::INFINITY, f64::min);
        let right = rects
            .iter()
            .map(|rect| rect[0] + rect[2])
            .fold(f64::NEG_INFINITY, f64::max);
        let bottom = rects
            .iter()
            .map(|rect| rect[1] + rect[3])
            .fold(f64::NEG_INFINITY, f64::max);
        bounded = [[left, top, right - left, bottom - top]];
        &bounded[..]
    } else {
        rects
    };
    let corners: Vec<String> = rects
        .iter()
        .map(|[x, y, width, height]| format!("vec4<f32>({x:.3}, {y:.3}, {:.3}, {:.3})", x + width, y + height))
        .collect();
    let count = corners.len();
    let resolve = resolve_source(plan.reduction).replacen("fn draw(", "fn resolve(", 1);
    format!(
        "{resolve}
fn inside(uv: vec2<f32>) -> bool {{
    let at = (uv - node_rect().xy) / logical_pixel();
    var rects = array<vec4<f32>, {count}>({});
    for (var i = 0; i < {count}; i++) {{
        if (all(at >= rects[i].xy) && all(at < rects[i].zw)) {{
            return true;
        }}
    }}
    return false;
}}

fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {{
    if (!inside(uv)) {{
        return vec4<f32>(0.0);
    }}
    return resolve(uv, p, t);
}}
",
        corners.join(", ")
    )
}

/// The resolve of `plan`, drawn only where the node's own pixels are more opaque than `alpha` (0 to 1): the plan's own
/// resolve behind a test of `second(uv)`, which the pass reads as `content`. A layer surface with transparent gaps
/// (`layer-rules`'s `ignore-alpha`) is not blurred in them.
#[must_use]
pub fn alpha_masked_resolve(alpha: f64, plan: &Plan) -> String {
    let resolve = resolve_source(plan.reduction).replacen("fn draw(", "fn resolve(", 1);
    format!(
        "{resolve}
fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {{
    if (second(uv).a <= {alpha:.3}) {{
        return vec4<f32>(0.0);
    }}
    return resolve(uv, p, t);
}}
"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_reduces_to_a_quarter_and_sweeps_three_times() {
        let plan = plan(&Settings::default()).expect("a blur");
        assert_eq!(
            plan.reduction, 4,
            "a sweep of sigma 6 logical pixels is 3 pixels of a half-size picture at scale 2: too wide"
        );
        let shape: Vec<(Input, u32)> = plan.passes.iter().map(|pass| (pass.first, pass.downscale)).collect();
        assert_eq!(
            shape,
            [
                (Input::Backdrop, 2),
                (Input::Pass(0), 4),
                (Input::Pass(1), 4),
                (Input::Pass(2), 4),
                (Input::Pass(3), 4),
                (Input::Pass(4), 4),
                (Input::Pass(5), 4),
                (Input::Pass(6), 4),
                (Input::Pass(7), 1),
            ]
        );
        assert_eq!(plan.pad, (3.5_f64 * 6.0 * 3.0_f64.sqrt()).ceil() + 5.0 * 4.0 + 1.0);
    }

    #[test]
    fn a_blur_of_the_nodes_own_pixels_reads_them_first_and_is_otherwise_the_same_program() {
        let settings = Settings::default();
        let over = plan_over(&settings, Input::Content).expect("a blur");
        let backdrop = plan(&settings).expect("a blur");
        assert_eq!(over.passes[0].first, Input::Content);
        assert_eq!(over.passes[0].first.spelling(), "content");
        assert_eq!(over.passes[1..], backdrop.passes[1..]);
        assert_eq!((over.pad, over.reduction), (backdrop.pad, backdrop.reduction));
    }

    #[test]
    fn the_pad_is_the_plans_without_building_it() {
        for radius in [0.5, 4.0, 12.0, 40.0, 100.0] {
            for downscale in [1, 2, 8] {
                let settings = Settings {
                    radius,
                    downscale,
                    ..Settings::default()
                };
                assert_eq!(
                    pad(&settings),
                    plan(&settings).map(|plan| plan.pad),
                    "radius {radius} downscale {downscale}"
                );
            }
        }
        assert_eq!(
            pad(&Settings {
                radius: 0.0,
                ..Settings::default()
            }),
            None
        );
    }

    #[test]
    fn a_wider_blur_is_made_on_a_smaller_picture_and_never_below_the_downscale_asked_for() {
        let reduction = |radius: f64, downscale: u32| {
            plan(&Settings {
                radius,
                downscale,
                ..Settings::default()
            })
            .expect("a blur")
            .reduction
        };
        assert_eq!(
            reduction(4.0, 1),
            1,
            "a narrow blur runs at full resolution when asked to"
        );
        assert_eq!(reduction(4.0, 2), 2);
        assert_eq!(
            reduction(100.0, 1),
            32,
            "the widest blur is made on a thirty-second of the picture"
        );
        assert_eq!(
            reduction(12.0, 8),
            8,
            "a coarser picture than the blur needs is what was asked for"
        );
        assert_eq!(reduction(12.0, 3), 4, "3 is taken as 2, and the radius needs 4");
    }

    #[test]
    fn the_passes_fit_a_program_and_keep_the_blur_the_same_when_sweeps_are_dropped() {
        let settings = Settings {
            radius: 100.0,
            passes: 8,
            downscale: 1,
            ..Settings::default()
        };
        let plan = plan(&settings).expect("a blur");
        assert!(plan.passes.len() <= MAX_PROGRAM_PASSES, "{} passes", plan.passes.len());
        let sweeps = plan.passes.iter().filter(|pass| pass.source == SWEEP).count() / 2;
        assert_eq!(sweeps, 7, "5 halvings and a resolve leave room for 7 sweeps of 8");
        let sigma = plan.passes[5].params[0];
        let total = sigma * (sweeps as f64).sqrt();
        assert!(
            (total - 50.0 * 8.0_f64.sqrt()).abs() < 1e-9,
            "7 sweeps of sigma {sigma} are the blur of 8 sweeps of 50: {total}"
        );
    }

    #[test]
    fn no_radius_is_no_program_and_odd_values_are_brought_into_range() {
        assert_eq!(
            plan(&Settings {
                radius: 0.0,
                ..Settings::default()
            }),
            None
        );
        let plan = plan(&Settings {
            downscale: 3,
            noise: 5.0,
            saturation: f64::NAN,
            radius: 2.0,
            ..Settings::default()
        })
        .expect("a blur");
        assert_eq!(plan.passes[0].downscale, 2, "3 is taken as 2");
        let resolve = plan.passes.last().expect("the resolve");
        assert_eq!(
            resolve.params[0], 1.0,
            "a saturation that is not a number changes nothing"
        );
        assert_eq!(resolve.params[3], 1.0, "grain is at most 1");
    }

    #[test]
    fn the_resolve_reads_the_picture_through_the_spline_only_when_it_is_reduced() {
        assert!(resolve_source(1).contains("const REDUCTION: f32 = 1.0;"));
        assert!(resolve_source(8).contains("const REDUCTION: f32 = 8.0;"));
        let plan = plan(&Settings::default()).expect("a blur");
        assert!(plan.passes.last().expect("the resolve").source.contains("spline(uv)"));
    }

    #[test]
    fn a_masked_resolve_tests_each_rectangle_and_more_than_the_most_as_one() {
        let plan = plan(&Settings {
            radius: 4.0,
            ..Settings::default()
        })
        .expect("a blur");
        let source = masked_resolve(&[[0.0, 10.0, 40.0, 20.0], [-10.0, 0.0, 5.5, 5.0]], &plan);
        assert!(source.contains("fn resolve(uv: vec2<f32>"), "{source}");
        assert_eq!(source.matches("fn draw(").count(), 1, "{source}");
        assert!(
            source.contains(
                "array<vec4<f32>, 2>(vec4<f32>(0.000, 10.000, 40.000, 30.000), vec4<f32>(-10.000, 0.000, -4.500, 5.000))"
            ),
            "{source}"
        );
        let comb: Vec<[f64; 4]> = (0..=MAX_MASK_RECTS)
            .map(|at| [at as f64 * 2.0, 4.0, 1.0, 3.0])
            .collect();
        let source = masked_resolve(&comb, &plan);
        assert!(
            source.contains("array<vec4<f32>, 1>(vec4<f32>(0.000, 4.000, 65.000, 7.000))"),
            "{source}"
        );
    }

    #[test]
    fn an_alpha_masked_resolve_tests_the_contents_alpha_against_the_threshold() {
        let plan = plan(&Settings {
            radius: 4.0,
            ..Settings::default()
        })
        .expect("a blur");
        let source = alpha_masked_resolve(0.25, &plan);
        assert!(source.contains("fn resolve(uv: vec2<f32>"), "{source}");
        assert_eq!(source.matches("fn draw(").count(), 1, "{source}");
        assert!(source.contains("if (second(uv).a <= 0.250) {"), "{source}");
    }
}
