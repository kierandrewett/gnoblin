//! The blur as an effect program: the passes, their WGSL and their numbers.
//!
//! This module reads nothing of the SDK, so the parity tests (`tests/parity.rs`) build the same passes into the renderers'
//! own `Program` and compare them with the blur the renderers used to draw themselves.
//!
//! # The passes
//!
//! 1. **Reduce** (when `downscale` is 2, 4 or 8): the backdrop halved, then halved again, until it is `1 / downscale` of the
//!    program's area. Each halving is one bilinear tap at the middle of four pixels: a two by two box.
//! 2. **Sweeps**, `passes` times: a horizontal and then a vertical separable Gaussian of nine taps, `radius / 3` logical pixels
//!    apart, weighted `exp(-i² / 4.5) / 3.7514` (a Gaussian of sigma 1.5 taps, normalised): together a Gaussian of sigma
//!    `radius / 2`.
//! 3. **Resolve**, at full resolution: the blurred picture read back with linear filtering, graded (saturation, brightness,
//!    contrast about mid grey), mixed with the tint by its alpha, and given grain: the PCG hash of each pixel's position from
//!    the window's own top-left, so the grain moves with the window and every renderer draws the same.
//!
//! The program reads as far around the window as its sweeps reach, which is its `pad`: `passes * (ceil(radius * 4 / 3) + 1)`
//! logical pixels.

/// The most sweeps (each a horizontal and a vertical pass) a blur makes.
pub const MAX_PASSES: u32 = 8;

/// The largest radius, in logical pixels.
pub const MAX_RADIUS: f64 = 100.0;

/// The divisors of full resolution the sweeps may run at.
pub const DOWNSCALES: [u32; 4] = [1, 2, 4, 8];

/// One halving of the picture: a bilinear tap at the middle of the four pixels each new pixel covers.
pub const REDUCE: &str = "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {
    return first(uv);
}
";

/// One sweep of the separable Gaussian: nine taps along `(p[1], p[2])`, `p[0] / 3` logical pixels apart.
pub const SWEEP: &str = "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {
    let step = vec2<f32>(p[1], p[2]) * (p[0] / 3.0) * logical_pixel();
    var total = vec4<f32>(0.0);
    for (var i = -4; i <= 4; i++) {
        let x = f32(i);
        total += first(uv + step * x) * (exp(-0.5 * x * x / 2.25) / 3.7514);
    }
    return total;
}
";

/// The write: the blurred picture, graded by saturation `p[0]`, brightness `p[1]` and contrast `p[2]`, given grain of strength
/// `p[3]` and mixed with the tint `p[4..8]` (straight colour, by its alpha).
pub const RESOLVE: &str = "fn pcg(value: u32) -> u32 {
    let state = value * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {
    let c = first(uv);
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

/// How the blur looks: what the plugin's `config.kdl` block sets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// The blur radius in logical pixels, 0 to [`MAX_RADIUS`]; 0 is no blur.
    pub radius: f64,
    /// How many times the sweeps run, 1 to [`MAX_PASSES`].
    pub passes: u32,
    /// The divisor of full resolution the sweeps run at: one of [`DOWNSCALES`].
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
    /// A 12 pixel radius, three sweeps at half resolution, no grain, no tint and no grade.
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
    /// The picture an earlier pass drew, by its index.
    Pass(u8),
}

impl Input {
    /// The input as the effect wire spells it.
    #[must_use]
    pub fn spelling(self) -> String {
        match self {
            Self::Backdrop => "backdrop".to_owned(),
            Self::Pass(index) => format!("pass:{index}"),
        }
    }
}

/// One pass of the program.
#[derive(Clone, Debug, PartialEq)]
pub struct PassPlan {
    pub source: &'static str,
    pub first: Input,
    /// The divisor of full resolution its picture is drawn at.
    pub downscale: u32,
    pub params: Vec<f64>,
}

/// The program of a blur: its passes, and how far around the window they read, in logical pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub passes: Vec<PassPlan>,
    pub pad: f64,
}

/// The program that draws `settings`, or `None` for a radius of 0, which blurs nothing. Every value is brought into its range
/// first; a downscale that is not one of [`DOWNSCALES`] is the largest of them below it.
#[must_use]
pub fn plan(settings: &Settings) -> Option<Plan> {
    let radius = if settings.radius.is_finite() {
        settings.radius.clamp(0.0, MAX_RADIUS)
    } else {
        0.0
    };
    if radius <= 0.0 {
        return None;
    }
    let sweeps = settings.passes.clamp(1, MAX_PASSES);
    let downscale = DOWNSCALES
        .iter()
        .copied()
        .rfind(|scale| *scale <= settings.downscale.max(1))
        .unwrap_or(1);
    let unit = |value: f64| if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 };
    let gain = |value: f64| if value.is_finite() { value.clamp(0.0, 2.0) } else { 1.0 };
    let mut passes: Vec<PassPlan> = Vec::new();
    let mut last = Input::Backdrop;
    let push = |passes: &mut Vec<PassPlan>, source: &'static str, first: Input, scale: u32, params: Vec<f64>| {
        passes.push(PassPlan {
            source,
            first,
            downscale: scale,
            params,
        });
        Input::Pass((passes.len() - 1) as u8)
    };
    let mut scale = 1;
    while scale < downscale {
        scale *= 2;
        last = push(&mut passes, REDUCE, last, scale, Vec::new());
    }
    for _ in 0..sweeps {
        last = push(&mut passes, SWEEP, last, downscale, vec![radius, 1.0, 0.0]);
        last = push(&mut passes, SWEEP, last, downscale, vec![radius, 0.0, 1.0]);
    }
    let [red, green, blue, alpha] = settings.tint.map(unit);
    push(
        &mut passes,
        RESOLVE,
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
    let reach = (radius * 4.0 / 3.0).ceil() + 1.0;
    Some(Plan {
        passes,
        pad: f64::from(sweeps) * reach,
    })
}

/// The most rectangles a masked resolve tests; a region of more is drawn as the one rectangle that holds them all.
pub const MAX_MASK_RECTS: usize = 32;

/// The resolve of a blur that is drawn only inside `rects`: each `[x, y, width, height]` in logical pixels from the window's
/// top-left, as a window's `blur_region` gives them. It is [`RESOLVE`] behind a test of the pixel's place, and draws nothing
/// outside the rectangles. More than [`MAX_MASK_RECTS`] are tested as the one rectangle that holds them all.
#[must_use]
pub fn masked_resolve(rects: &[[f64; 4]]) -> String {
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
    let resolve = RESOLVE.replacen("fn draw(", "fn resolve(", 1);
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

/// The resolve of a blur that is drawn only where the node's own pixels are more opaque than `alpha` (0 to 1): [`RESOLVE`] behind
/// a test of `second(uv)`, which the pass reads as `content`. A layer surface with transparent gaps (`layer-rules`'s
/// `ignore-alpha`) is not blurred in them.
#[must_use]
pub fn alpha_masked_resolve(alpha: f64) -> String {
    let resolve = RESOLVE.replacen("fn draw(", "fn resolve(", 1);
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
    fn the_default_is_three_sweeps_at_half_resolution_after_one_halving() {
        let plan = plan(&Settings::default()).expect("a blur");
        let shape: Vec<(Input, u32)> = plan.passes.iter().map(|pass| (pass.first, pass.downscale)).collect();
        assert_eq!(
            shape,
            [
                (Input::Backdrop, 2),
                (Input::Pass(0), 2),
                (Input::Pass(1), 2),
                (Input::Pass(2), 2),
                (Input::Pass(3), 2),
                (Input::Pass(4), 2),
                (Input::Pass(5), 2),
                (Input::Pass(6), 1),
            ]
        );
        assert_eq!(plan.pad, 3.0 * 17.0, "three sweeps of ceil(16) + 1");
    }

    #[test]
    fn the_most_passes_at_an_eighth_fit_a_programs_twenty() {
        let settings = Settings {
            passes: 99,
            downscale: 8,
            ..Settings::default()
        };
        let plan = plan(&settings).expect("a blur");
        assert_eq!(plan.passes.len(), 3 + 16 + 1);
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
    fn a_masked_resolve_tests_each_rectangle_and_more_than_the_most_as_one() {
        let source = masked_resolve(&[[0.0, 10.0, 40.0, 20.0], [-10.0, 0.0, 5.5, 5.0]]);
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
        let source = masked_resolve(&comb);
        assert!(
            source.contains("array<vec4<f32>, 1>(vec4<f32>(0.000, 4.000, 65.000, 7.000))"),
            "{source}"
        );
    }

    #[test]
    fn an_alpha_masked_resolve_tests_the_contents_alpha_against_the_threshold() {
        let source = alpha_masked_resolve(0.25);
        assert!(source.contains("fn resolve(uv: vec2<f32>"), "{source}");
        assert_eq!(source.matches("fn draw(").count(), 1, "{source}");
        assert!(source.contains("if (second(uv).a <= 0.250) {"), "{source}");
    }
}
