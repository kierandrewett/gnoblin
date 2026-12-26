//! How smooth the plugin's blur is, on GLES and on Vulkan, at scale 1 and at scale 2.
//!
//! A blur of a high-contrast backdrop is compared with the Gaussian it stands for, computed in floating point from the pixels
//! the renderer drew behind the window. A blur that samples too sparsely shows as a comb: a hard edge turns into a staircase,
//! fine stripes leak through as a pattern, and a ramp gets steps. The checks measure those three against the reference, and
//! nothing here depends on the golden pictures.
//!
//! `GNOBLIN_BLUR_DUMP=DIR` writes each case's window as `DIR/RENDERER-scaleN-NAME.ppm` (the blur, the reference and the
//! backdrop side by side) for looking at.

use gnoblin_blur as program;

use std::path::PathBuf;
use std::time::Duration;

use gnoblin_render::{Effects, Pass, PassInput, Program, ProgramPass};
use gnoblin_render_frame::frame::{Layer, OutputFrame, Solid};
use gnoblin_render_frame::image::Image;
use gnoblin_types::{Color, Rect, Scale, Size};

use program::{Input, Settings};

/// The logical size of the scene.
const SCENE: Size = Size::new(320, 200);

/// The window whose backdrop is blurred, in logical pixels.
const WINDOW: Rect = Rect::new(20, 20, 280, 160);

/// The part of the window the checks look at, in logical pixels: far enough inside it that the blur never reads past the
/// output's edge, which a reference cannot know how to treat.
const INTERIOR: Rect = Rect::new(60, 60, 200, 80);

/// Where the bands of the backdrop begin, in logical pixels: stripes, black, white, a ramp.
const STRIPES_END: i32 = 110;
const EDGE: i32 = 160;
const RAMP_START: i32 = 210;

/// The row the profiles are read along, in logical pixels: clear of the bar across the picture.
const PROFILE_ROW: i32 = 80;

/// The blur as the plugin's program.
fn programmed(settings: &Settings) -> Pass {
    let plan = program::plan(settings).expect("a blur");
    let passes = plan
        .passes
        .iter()
        .map(|pass| {
            let first = match pass.first {
                Input::Backdrop => PassInput::Backdrop,
                Input::Content => PassInput::Content,
                Input::Pass(index) => PassInput::Pass(index),
            };
            let params: Vec<f32> = pass.params.iter().map(|value| *value as f32).collect();
            ProgramPass::new(&pass.source, first, None, pass.downscale, &params)
        })
        .collect();
    Pass::Program(Program::new(passes, plan.pad as f32))
}

fn grey(level: f32) -> Color {
    Color::new(level, level, level, 1.0)
}

/// The backdrop: stripes two pixels wide, a hard edge from black to white, and a ramp from black to white, with a white bar
/// across the lot. The window over it carries `effect`.
fn scene(effect: Option<Pass>, scale: u32) -> OutputFrame {
    let mut frame = OutputFrame::new();
    frame.set_background(Color::BLACK);
    frame.push_damage(Rect::new(0, 0, SCENE.width * scale, SCENE.height * scale));
    let solid = |x: i32, y: i32, width: u32, height: u32, colour: Color| {
        Layer::Solid(Solid::new(Rect::new(x, y, width, height), colour))
    };
    for x in (0..STRIPES_END).step_by(4) {
        frame.push_layer(solid(x, 0, 2, SCENE.height, grey(1.0)));
    }
    frame.push_layer(solid(EDGE, 0, (RAMP_START - EDGE) as u32, SCENE.height, grey(1.0)));
    for x in RAMP_START..SCENE.width as i32 {
        let level = (x - RAMP_START) as f32 / (SCENE.width as i32 - RAMP_START - 1) as f32;
        frame.push_layer(solid(x, 0, 1, SCENE.height, grey(level)));
    }
    frame.push_layer(solid(0, 100, SCENE.width, 4, grey(1.0)));
    let mut window = Solid::new(WINDOW, Color::TRANSPARENT);
    if let Some(effect) = effect {
        let mut effects = Effects::new();
        effects.push(effect).expect("one effect");
        window.effects = effects;
    }
    frame.push_layer(Layer::Solid(window));
    frame
}

/// A picture as rows of luma in 0 to 255.
struct Luma {
    width: usize,
    height: usize,
    rows: Vec<f64>,
}

impl Luma {
    fn of(image: &Image, scale: u32) -> Self {
        let (width, height) = ((SCENE.width * scale) as usize, (SCENE.height * scale) as usize);
        let mut rows = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                let [r, g, b, _] = image.colour_at(x as i32, y as i32).expect("a pixel");
                rows.push(0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b));
            }
        }
        Self { width, height, rows }
    }

    fn at(&self, x: usize, y: usize) -> f64 {
        self.rows[y * self.width + x]
    }

    /// The picture blurred by a Gaussian of `sigma` pixels, the edge clamped.
    fn gaussian(&self, sigma: f64) -> Self {
        let radius = (sigma * 5.0).ceil() as i64;
        let weights: Vec<f64> = (-radius..=radius)
            .map(|at| (-0.5 * (at as f64 / sigma).powi(2)).exp())
            .collect();
        let total: f64 = weights.iter().sum();
        let sweep = |from: &[f64], horizontal: bool| {
            let (width, height) = (self.width as i64, self.height as i64);
            let mut into = vec![0.0; from.len()];
            for y in 0..height {
                for x in 0..width {
                    let mut sum = 0.0;
                    for (at, weight) in (-radius..=radius).zip(&weights) {
                        let (sx, sy) = if horizontal {
                            ((x + at).clamp(0, width - 1), y)
                        } else {
                            (x, (y + at).clamp(0, height - 1))
                        };
                        sum += from[(sy * width + sx) as usize] * weight;
                    }
                    into[(y * width + x) as usize] = sum / total;
                }
            }
            into
        };
        let across = sweep(&self.rows, true);
        Self {
            width: self.width,
            height: self.height,
            rows: sweep(&across, false),
        }
    }
}

/// What a blur's picture measures against the reference.
#[derive(Debug)]
struct Measure {
    /// The root mean square and the largest difference from the reference over the interior, in levels of 255.
    rms: f64,
    worst: f64,
    /// Along the profile row: the largest step between neighbours, and the reference's.
    step: f64,
    reference_step: f64,
    /// How many times the profile across the hard edge turns back (a step of more than a level against the edge's direction).
    reversals: usize,
    /// Across the interior: the mean second difference along a row (how rough the picture is), and the reference's.
    rough: f64,
    reference_rough: f64,
}

fn measure(blur: &Luma, reference: &Luma, scale: u32) -> Measure {
    let s = scale as usize;
    let (left, top) = (INTERIOR.x as usize * s, INTERIOR.y as usize * s);
    let (right, bottom) = (left + INTERIOR.width as usize * s, top + INTERIOR.height as usize * s);
    let (mut square, mut worst, mut count) = (0.0, 0.0_f64, 0.0);
    let (mut rough, mut reference_rough) = (0.0, 0.0);
    for y in top..bottom {
        for x in left..right {
            let difference = blur.at(x, y) - reference.at(x, y);
            square += difference * difference;
            worst = worst.max(difference.abs());
            count += 1.0;
            rough += (blur.at(x - 1, y) - 2.0 * blur.at(x, y) + blur.at(x + 1, y)).abs();
            reference_rough += (reference.at(x - 1, y) - 2.0 * reference.at(x, y) + reference.at(x + 1, y)).abs();
        }
    }
    let row = PROFILE_ROW as usize * s;
    let largest_step = |picture: &Luma| {
        (left..right - 1)
            .map(|x| (picture.at(x + 1, row) - picture.at(x, row)).abs())
            .fold(0.0, f64::max)
    };
    let edge = (EDGE as usize * s - 12 * s)..(EDGE as usize * s + 12 * s);
    let reversals = edge
        .clone()
        .filter(|x| blur.at(*x + 1, row) - blur.at(*x, row) < -1.0)
        .count();
    Measure {
        rms: (square / count).sqrt(),
        worst,
        step: largest_step(blur),
        reference_step: largest_step(reference),
        reversals,
        rough: rough / count,
        reference_rough: reference_rough / count,
    }
}

/// Writes the window's part of `pictures` side by side as a binary PPM.
fn dump(name: &str, scale: u32, pictures: &[&Luma]) {
    let Some(dir) = std::env::var_os("GNOBLIN_BLUR_DUMP") else {
        return;
    };
    let s = scale as usize;
    let (left, top) = (WINDOW.x as usize * s, WINDOW.y as usize * s);
    let (width, height) = (WINDOW.width as usize * s, WINDOW.height as usize * s);
    let mut bytes = format!("P6\n{} {}\n255\n", width * pictures.len(), height).into_bytes();
    for y in top..top + height {
        for picture in pictures {
            for x in left..left + width {
                let value = picture.at(x, y).round().clamp(0.0, 255.0) as u8;
                bytes.extend_from_slice(&[value, value, value]);
            }
        }
    }
    let path = PathBuf::from(dir).join(format!("{name}.ppm"));
    std::fs::create_dir_all(path.parent().expect("a directory")).expect("the dump directory");
    std::fs::write(&path, bytes).expect("the dump is written");
}

/// The cases: what the shell asks for, and more of it.
fn cases() -> Vec<(&'static str, Settings)> {
    vec![
        ("defaults", Settings::default()),
        (
            "radius40",
            Settings {
                radius: 40.0,
                ..Settings::default()
            },
        ),
        (
            "radius100",
            Settings {
                radius: 100.0,
                ..Settings::default()
            },
        ),
        (
            "full",
            Settings {
                downscale: 1,
                passes: 2,
                radius: 8.0,
                ..Settings::default()
            },
        ),
    ]
}

/// The most a case's blur may differ from the Gaussian it stands for, in levels of 255: the root mean square and the largest
/// difference over the interior. A renderer measures about a third of these (GLES on llvmpipe: 0.4 to 1.0 and 1.7 to 4.4 for
/// the first three cases); the blur this one replaced measured 45.8 for the defaults at scale 2 and 8.4 to 11.2 for a radius of
/// 40. The widest blur works on a thirty-second of the picture and is looser, at about 11 (a spline of ten pixels is a coarse
/// read of a Gaussian of 87).
fn limits(name: &str) -> (f64, f64) {
    match name {
        "defaults" | "full" => (2.0, 6.0),
        "radius40" => (2.5, 10.0),
        _ => (16.0, 40.0),
    }
}

/// Holds one case to its limits, and to the three signs of a comb: a step across a ramp that the reference does not have, a
/// profile that turns back across the hard edge, and a picture rougher than the quantisation of eight bits.
fn check(label: &str, name: &str, measured: &Measure) {
    let (rms, worst) = limits(name);
    assert!(
        measured.rms <= rms,
        "{label}: rms {:.2} over {rms}: {measured:?}",
        measured.rms
    );
    assert!(
        measured.worst <= worst,
        "{label}: worst {:.2} over {worst}: {measured:?}",
        measured.worst
    );
    assert_eq!(measured.reversals, 0, "{label}: the edge turns back: {measured:?}");
    assert!(
        measured.step <= measured.reference_step * 1.25 + 2.0,
        "{label}: a step of {:.1} where the reference has {:.1}: {measured:?}",
        measured.step,
        measured.reference_step
    );
    assert!(
        measured.rough <= 1.2,
        "{label}: rough {:.2}: {measured:?}",
        measured.rough
    );
}

fn check_all(renderer: &str, mut draw: impl FnMut(&OutputFrame, u32) -> Image) {
    for scale in [1_u32, 2] {
        let bare = Luma::of(&draw(&scene(None, scale), scale), scale);
        for (name, settings) in cases() {
            let blurred = Luma::of(&draw(&scene(Some(programmed(&settings)), scale), scale), scale);
            // The sigma of the whole blur: each sweep is a Gaussian of half the radius, in logical pixels.
            let sigma = settings.radius / 2.0 * f64::from(settings.passes).sqrt() * f64::from(scale);
            let reference = bare.gaussian(sigma);
            let measured = measure(&blurred, &reference, scale);
            println!("{renderer} scale {scale} {name}: {measured:.3?}");
            dump(
                &format!("{renderer}-scale{scale}-{name}"),
                scale,
                &[&bare, &blurred, &reference],
            );
            check(&format!("{renderer} scale {scale} {name}"), name, &measured);
        }
    }
}

#[test]
fn the_blur_is_smooth_on_gles() {
    let mut renderers = std::collections::HashMap::new();
    for scale in [1_u32, 2] {
        match gnoblin_render_gles::Gles::new(Size::new(SCENE.width * scale, SCENE.height * scale)) {
            Ok(renderer) => {
                renderers.insert(scale, renderer);
            }
            Err(error) => {
                println!("skipping GLES: {error}");
                return;
            }
        }
    }
    check_all("gles", |frame, scale| {
        let renderer = renderers.get_mut(&scale).expect("a renderer of the scale");
        renderer.draw(frame, Scale::integral(scale)).expect("the frame");
        renderer.screenshot().expect("a readback")
    });
}

#[test]
fn the_blur_is_smooth_on_vulkan() {
    use gnoblin_render_vulkan::{PipelineCacheLocation, Validation, Vulkan, VulkanError, VulkanOptions};
    let options = VulkanOptions {
        validation: Validation::Synchronized,
        pipeline_cache: PipelineCacheLocation::Off,
        ..VulkanOptions::default()
    };
    let mut renderers = std::collections::HashMap::new();
    for scale in [1_u32, 2] {
        let size = Size::new(SCENE.width * scale, SCENE.height * scale);
        match Vulkan::with_options(size, &options) {
            Ok(renderer) => {
                renderers.insert(scale, renderer);
            }
            Err(error @ (VulkanError::NoLoader { .. } | VulkanError::NoDevice { .. })) => {
                println!("skipping Vulkan: {error}");
                return;
            }
            Err(error) => panic!("the Vulkan renderer could not be created: {error}"),
        }
    }
    check_all("vulkan", |frame, scale| {
        let renderer = renderers.get_mut(&scale).expect("a renderer of the scale");
        // A program's pipelines are built on a worker: the frames before they are ready draw the window without it.
        for _ in 0..4000 {
            renderer.draw(frame, Scale::integral(scale)).expect("the frame");
            let report = frame.shader_timings().take();
            if !report.refused.iter().any(|(_, reason)| reason == "compiling") {
                return renderer.screenshot().expect("a readback");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the program's pipelines were not built in 20 s");
    });
}
