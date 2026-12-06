//! The plugin's blur against the blur the renderers drew themselves (`Pass::Blur`), on GLES and on Vulkan: the same scene drawn
//! both ways, compared pixel by pixel over the window. Each prints its largest difference. A machine with no GLES or no Vulkan
//! prints why and skips that renderer. Each renderer also draws the blur behind a region of the window only (a client's
//! `ext-background-effect-v1` region): the whole window's blur inside it, the unblurred backdrop outside it.
//!
//! The two are not bit-identical, and the bound says by how much they may differ:
//!
//! - At full resolution the built-in blur grades its last vertical sweep as it writes it; the program writes the sweep into a
//!   picture of 8 bits a channel and grades that, so a channel may round once more.
//! - At a fraction of the resolution the built-in blur steps its taps by the reduced picture's own pixels, rounded up from the
//!   area; the program steps them by logical pixels. Over a window of a few hundred pixels the two steps differ by under one
//!   per cent.

#[path = "../src/program.rs"]
#[allow(dead_code)]
mod program;

use std::time::Duration;

use gnoblin_render::{BlurParams, Effects, Pass, PassInput, Program, ProgramPass};
use gnoblin_render_frame::frame::{Layer, OutputFrame, Solid};
use gnoblin_render_frame::image::Image;
use gnoblin_types::{Color, Rect, Scale, Size};

use program::{Input, Settings};

/// The output the scenes are drawn on.
const SIZE: Size = Size::new(160, 128);

/// The window whose backdrop is blurred.
const WINDOW: Rect = Rect::new(40, 32, 80, 64);

/// The largest difference of a channel, in levels of 255, the two blurs may have anywhere in the window.
const TOLERANCE: u8 = 3;

/// The blur as the renderer's own effect.
fn built_in(settings: &Settings) -> Pass {
    Pass::Blur(BlurParams {
        radius: settings.radius as f32,
        passes: settings.passes,
        downscale: 1.0 / settings.downscale as f32,
        tint: Color::new(
            settings.tint[0] as f32,
            settings.tint[1] as f32,
            settings.tint[2] as f32,
            settings.tint[3] as f32,
        ),
        brightness: settings.brightness as f32,
        contrast: settings.contrast as f32,
        saturation: settings.saturation as f32,
        noise: settings.noise as f32,
    })
}

/// The blur as the plugin's program; `resolve`, when given, is the source of the last pass instead of the plan's.
fn programmed_with(settings: &Settings, resolve: Option<&str>) -> Pass {
    let plan = program::plan(settings).expect("a blur");
    let last = plan.passes.len() - 1;
    let passes = plan
        .passes
        .iter()
        .enumerate()
        .map(|(at, pass)| {
            let first = match pass.first {
                Input::Backdrop => PassInput::Backdrop,
                Input::Pass(index) => PassInput::Pass(index),
            };
            let params: Vec<f32> = pass.params.iter().map(|value| *value as f32).collect();
            let source = resolve.filter(|_| at == last).unwrap_or(pass.source);
            ProgramPass::new(source, first, None, pass.downscale, &params)
        })
        .collect();
    Pass::Program(Program::new(passes, plan.pad as f32))
}

/// The blur as the plugin's program.
fn programmed(settings: &Settings) -> Pass {
    programmed_with(settings, None)
}

/// The region the masked check blurs behind, from the window's top-left: its left half, and a piece of its right half.
const REGION: [[f64; 4]; 2] = [[0.0, 0.0, 40.0, 64.0], [60.0, 40.0, 20.0, 24.0]];

/// Stripes of six colours, four pixels wide, under a window that carries `effect` (if any) over its transparent self.
fn scene(effect: Option<Pass>) -> OutputFrame {
    let mut frame = OutputFrame::new();
    frame.set_background(Color::BLACK);
    frame.push_damage(Rect::new(0, 0, SIZE.width, SIZE.height));
    let colours = [
        Color::new(1.0, 0.0, 0.0, 1.0),
        Color::new(0.0, 1.0, 0.0, 1.0),
        Color::new(0.0, 0.0, 1.0, 1.0),
        Color::new(1.0, 1.0, 1.0, 1.0),
        Color::new(1.0, 1.0, 0.0, 1.0),
        Color::new(0.1, 0.1, 0.1, 1.0),
    ];
    for (at, x) in (0..SIZE.width).step_by(4).enumerate() {
        frame.push_layer(Layer::Solid(Solid::new(
            Rect::new(x as i32, 0, 4, SIZE.height),
            colours[at % colours.len()],
        )));
    }
    // A square across the stripes, so the vertical sweeps have an edge to blur too.
    frame.push_layer(Layer::Solid(Solid::new(
        Rect::new(56, 48, 24, 24),
        Color::new(0.0, 0.0, 0.0, 1.0),
    )));
    let mut window = Solid::new(WINDOW, Color::TRANSPARENT);
    let mut effects = Effects::new();
    if let Some(effect) = effect {
        effects.push(effect).expect("one effect");
    }
    window.effects = effects;
    frame.push_layer(Layer::Solid(window));
    frame
}

/// The largest difference of a channel between `left` and `right` over the window, and where it is.
fn worst(left: &Image, right: &Image) -> (u8, (i32, i32)) {
    let mut found = (0, (0, 0));
    for y in WINDOW.y..WINDOW.y + WINDOW.height as i32 {
        for x in WINDOW.x..WINDOW.x + WINDOW.width as i32 {
            let a = left.colour_at(x, y).expect("a pixel");
            let b = right.colour_at(x, y).expect("a pixel");
            let difference = a.iter().zip(&b).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
            if difference > found.0 {
                found = (difference, (x, y));
            }
        }
    }
    found
}

/// The settings every renderer is compared under: the defaults, full resolution, an eighth, and a grade, a tint and grain.
fn cases() -> Vec<(&'static str, Settings)> {
    vec![
        ("the defaults", Settings::default()),
        (
            "full resolution",
            Settings {
                downscale: 1,
                passes: 2,
                radius: 8.0,
                ..Settings::default()
            },
        ),
        (
            "an eighth, one sweep",
            Settings {
                downscale: 8,
                passes: 1,
                radius: 20.0,
                ..Settings::default()
            },
        ),
        (
            "graded, tinted and grained",
            Settings {
                saturation: 1.4,
                brightness: 0.8,
                contrast: 1.2,
                tint: [0.2, 0.4, 0.9, 0.3],
                noise: 0.6,
                ..Settings::default()
            },
        ),
    ]
}

/// Draws the two scenes of every case with `draw` and compares them.
fn compare(renderer: &str, mut draw: impl FnMut(&OutputFrame) -> Image) {
    for (case, settings) in cases() {
        let reference = draw(&scene(Some(built_in(&settings))));
        let candidate = draw(&scene(Some(programmed(&settings))));
        let (difference, at) = worst(&reference, &candidate);
        println!("{renderer}, {case}: the largest difference is {difference} at {at:?}");
        assert!(
            difference <= TOLERANCE,
            "{renderer}, {case}: the program differs from the built-in blur by {difference} at {at:?}: {:?} against {:?}",
            candidate.colour_at(at.0, at.1),
            reference.colour_at(at.0, at.1),
        );
        // The window shows a blur at all: its middle is not one stripe's colour.
        let middle = candidate.colour_at(WINDOW.x + 41, WINDOW.y + 20).expect("a pixel");
        assert!(
            middle[..3]
                .iter()
                .filter(|channel| **channel > 8 && **channel < 247)
                .count()
                >= 2,
            "{renderer}, {case}: the window's middle is {middle:?}, which is not a blur of the stripes"
        );
    }
}

/// Draws the blur behind [`REGION`] only, with `draw`: inside the region it is the whole window's blur, outside it the window
/// shows what is behind it unblurred.
fn masked(renderer: &str, mut draw: impl FnMut(&OutputFrame) -> Image) {
    let settings = Settings::default();
    let resolve = program::masked_resolve(&REGION);
    let whole = draw(&scene(Some(programmed(&settings))));
    let bare = draw(&scene(None));
    let candidate = draw(&scene(Some(programmed_with(&settings, Some(&resolve)))));
    let mut found = (0, (0, 0));
    for y in WINDOW.y..WINDOW.y + WINDOW.height as i32 {
        for x in WINDOW.x..WINDOW.x + WINDOW.width as i32 {
            let (left, top) = (f64::from(x - WINDOW.x) + 0.5, f64::from(y - WINDOW.y) + 0.5);
            let inside = REGION
                .iter()
                .any(|[rx, ry, width, height]| left >= *rx && left < rx + width && top >= *ry && top < ry + height);
            let expected = if inside { &whole } else { &bare };
            let a = candidate.colour_at(x, y).expect("a pixel");
            let b = expected.colour_at(x, y).expect("a pixel");
            let difference = a.iter().zip(&b).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
            if difference > found.0 {
                found = (difference, (x, y));
            }
        }
    }
    let (difference, at) = found;
    println!("{renderer}, masked: the largest difference is {difference} at {at:?}");
    assert!(
        difference <= TOLERANCE,
        "{renderer}, masked: the region's blur differs by {difference} at {at:?}"
    );
    // The region is blurred at all, and the rest is not: the two references differ in both parts.
    let blurred = whole.colour_at(WINDOW.x + 20, WINDOW.y + 20).expect("a pixel");
    let sharp = bare.colour_at(WINDOW.x + 20, WINDOW.y + 20).expect("a pixel");
    assert_ne!(blurred, sharp, "{renderer}: the blur changes the window's left half");
    let outside = (WINDOW.x + 50, WINDOW.y + 10);
    assert_eq!(
        candidate.colour_at(outside.0, outside.1),
        bare.colour_at(outside.0, outside.1),
        "{renderer}: outside the region the stripes show unblurred"
    );
    assert_ne!(
        whole.colour_at(outside.0, outside.1),
        bare.colour_at(outside.0, outside.1),
        "{renderer}: the whole-window blur would have changed that pixel"
    );
}

#[test]
fn the_plugins_blur_matches_the_built_in_blur_on_gles() {
    let mut renderer = match gnoblin_render_gles::Gles::new(SIZE) {
        Ok(renderer) => renderer,
        Err(error) => {
            println!("skipping GLES: {error}");
            return;
        }
    };
    let mut draw = |frame: &OutputFrame| {
        renderer.draw(frame, Scale::IDENTITY).expect("the frame");
        renderer.screenshot().expect("a readback")
    };
    compare("GLES", &mut draw);
    masked("GLES", &mut draw);
}

#[test]
fn the_plugins_blur_matches_the_built_in_blur_on_vulkan() {
    use gnoblin_render_vulkan::{PipelineCacheLocation, Validation, Vulkan, VulkanError, VulkanOptions};
    let options = VulkanOptions {
        validation: Validation::Synchronized,
        pipeline_cache: PipelineCacheLocation::Off,
        ..VulkanOptions::default()
    };
    let mut renderer = match Vulkan::with_options(SIZE, &options) {
        Ok(renderer) => renderer,
        Err(error @ (VulkanError::NoLoader { .. } | VulkanError::NoDevice { .. })) => {
            println!("skipping Vulkan: {error}");
            return;
        }
        Err(error) => panic!("the Vulkan renderer could not be created: {error}"),
    };
    let mut draw = |frame: &OutputFrame| {
        // A program's pipelines are built on a worker: the frames before they are ready draw the window without it.
        for _ in 0..4000 {
            renderer.draw(frame, Scale::IDENTITY).expect("the frame");
            let report = frame.shader_timings().take();
            if !report.refused.iter().any(|(_, reason)| reason == "compiling") {
                return renderer.screenshot().expect("a readback");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the program's pipelines were not built in 20 s");
    };
    compare("Vulkan", &mut draw);
    masked("Vulkan", &mut draw);
}
