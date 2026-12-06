//! What the plugin's blur costs the GPU against the blur the renderers drew themselves (`Pass::Blur`), on GLES and on Vulkan.
//! It is a measurement, not a check, so it is ignored by default; run it on a machine with a real GPU, in release:
//!
//! ```text
//! cargo test --release -p gnoblin-plugin-blur --test gpu_time -- --ignored --nocapture
//! ```
//!
//! Each case draws a 1920 by 1080 output with a 1280 by 800 translucent window over stripes that move one pixel a frame (so no
//! renderer can keep an old picture), [`FRAMES`] frames after [`WARM_UP`], and reads every frame back so the time is the GPU's
//! work done. It prints, per renderer and per case, the median time of a frame with no blur, with the built-in blur, with the
//! plugin's program and with the program masked to a region of two rectangles, the extra each costs over no blur, and the
//! renderer's own timer of the program's passes (`ShaderTimings`: GPU timer queries where the driver has them).

#[path = "../src/program.rs"]
#[allow(dead_code)]
mod program;

use std::time::{Duration, Instant};

use gnoblin_render::{BlurParams, Effects, Pass, PassInput, Program, ProgramPass};
use gnoblin_render_frame::frame::{Layer, OutputFrame, Solid};
use gnoblin_render_frame::shader::ShaderReport;
use gnoblin_types::{Color, Rect, Scale, Size};

use program::{Input, Settings};

/// The output the frames are drawn on.
const SIZE: Size = Size::new(1920, 1080);

/// The window whose backdrop is blurred.
const WINDOW: Rect = Rect::new(320, 140, 1280, 800);

/// The frames drawn and thrown away before the measured ones: pipelines, caches and clocks settle.
const WARM_UP: usize = 30;

/// The frames measured in each case.
const FRAMES: usize = 200;

/// The region of the masked case, from the window's top-left: a bar along its top and a panel on its left.
const REGION: [[f64; 4]; 2] = [[0.0, 0.0, 1280.0, 48.0], [0.0, 48.0, 320.0, 752.0]];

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

/// The plugin's program; `resolve`, when given, is the source of its last pass instead of the plan's.
fn programmed(settings: &Settings, resolve: Option<&str>) -> Pass {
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

/// Stripes of six colours, eight pixels wide and moved `shift` pixels, under the window, which carries `effect` (if any).
fn scene(effect: Option<&Pass>, shift: usize) -> OutputFrame {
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
    let offset = (shift % 48) as i32;
    for (at, x) in (0..SIZE.width + 48).step_by(8).enumerate() {
        frame.push_layer(Layer::Solid(Solid::new(
            Rect::new(x as i32 - offset, 0, 8, SIZE.height),
            colours[at % colours.len()],
        )));
    }
    let mut window = Solid::new(WINDOW, Color::new(0.0, 0.0, 0.0, 0.2));
    let mut effects = Effects::new();
    if let Some(effect) = effect {
        effects.push(effect.clone()).expect("one effect");
    }
    window.effects = effects;
    frame.push_layer(Layer::Solid(window));
    frame
}

/// The cases measured: the defaults, full resolution, an eighth, and a wide blur at a quarter.
fn cases() -> Vec<(&'static str, Settings)> {
    vec![
        ("defaults (r12, 3 sweeps, 1/2)", Settings::default()),
        (
            "full resolution (r8, 2 sweeps, 1/1)",
            Settings {
                downscale: 1,
                passes: 2,
                radius: 8.0,
                ..Settings::default()
            },
        ),
        (
            "an eighth (r20, 1 sweep, 1/8)",
            Settings {
                downscale: 8,
                passes: 1,
                radius: 20.0,
                ..Settings::default()
            },
        ),
        (
            "wide (r40, 4 sweeps, 1/4)",
            Settings {
                downscale: 4,
                passes: 4,
                radius: 40.0,
                ..Settings::default()
            },
        ),
    ]
}

/// The median of `times`.
fn median(times: &mut [Duration]) -> Duration {
    times.sort_unstable();
    times[times.len() / 2]
}

/// Milliseconds, for the table.
fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

/// What one way of drawing cost: the median frame, and the median the renderer timed the program's passes at (zero when it
/// drew none).
struct Cost {
    frame: Duration,
    passes: Duration,
}

/// Draws [`WARM_UP`] and then [`FRAMES`] frames of `effect` with `draw`, which draws one frame, reads it back and answers what
/// the renderer reported of its shader passes.
fn measure(effect: Option<&Pass>, draw: &mut impl FnMut(&OutputFrame) -> ShaderReport) -> Cost {
    for shift in 0..WARM_UP {
        draw(&scene(effect, shift));
    }
    let mut frames = Vec::with_capacity(FRAMES);
    let mut passes = Vec::with_capacity(FRAMES);
    for shift in 0..FRAMES {
        let frame = scene(effect, WARM_UP + shift);
        let started = Instant::now();
        let report = draw(&frame);
        frames.push(started.elapsed());
        assert!(
            report.refused.is_empty(),
            "the renderer refused the program: {:?}",
            report.refused
        );
        passes.push(report.costs.iter().map(|cost| cost.elapsed).sum());
    }
    Cost {
        frame: median(&mut frames),
        passes: median(&mut passes),
    }
}

/// Measures every case with `draw` and prints the table.
fn table(renderer: &str, mut draw: impl FnMut(&OutputFrame) -> ShaderReport) {
    let region = program::masked_resolve(&REGION);
    let bare = measure(None, &mut draw);
    println!(
        "{renderer}: {}x{} output, {}x{} window, median of {FRAMES} frames (draw and read back); no blur {:.3} ms",
        SIZE.width,
        SIZE.height,
        WINDOW.width,
        WINDOW.height,
        ms(bare.frame)
    );
    println!(
        "{renderer}: {:<38} {:>10} {:>10} {:>10} {:>13} {:>13}",
        "case", "built-in", "program", "masked", "program-pass", "masked-pass"
    );
    for (case, settings) in cases() {
        let built = measure(Some(&built_in(&settings)), &mut draw);
        let whole = measure(Some(&programmed(&settings, None)), &mut draw);
        let masked = measure(Some(&programmed(&settings, Some(&region))), &mut draw);
        let extra = |cost: &Cost| ms(cost.frame.saturating_sub(bare.frame));
        println!(
            "{renderer}: {case:<38} {:>7.3} ms {:>7.3} ms {:>7.3} ms {:>10.3} ms {:>10.3} ms",
            extra(&built),
            extra(&whole),
            extra(&masked),
            ms(whole.passes),
            ms(masked.passes),
        );
    }
}

#[test]
#[ignore = "a measurement for a machine with a real GPU: run with --ignored --nocapture, in release"]
fn gpu_time_of_the_plugins_blur_and_the_built_in_blur_on_gles() {
    let mut renderer = match gnoblin_render_gles::Gles::new(SIZE) {
        Ok(renderer) => renderer,
        Err(error) => {
            println!("skipping GLES: {error}");
            return;
        }
    };
    println!("GLES: {}", renderer.driver());
    table("GLES", |frame| {
        renderer.draw(frame, Scale::IDENTITY).expect("the frame");
        renderer.screenshot().expect("a readback");
        frame.shader_timings().take()
    });
}

#[test]
#[ignore = "a measurement for a machine with a real GPU: run with --ignored --nocapture, in release"]
fn gpu_time_of_the_plugins_blur_and_the_built_in_blur_on_vulkan() {
    use gnoblin_render_vulkan::{Vulkan, VulkanError};
    let mut renderer = match Vulkan::new(SIZE) {
        Ok(renderer) => renderer,
        Err(error @ (VulkanError::NoLoader { .. } | VulkanError::NoDevice { .. })) => {
            println!("skipping Vulkan: {error}");
            return;
        }
        Err(error) => panic!("the Vulkan renderer could not be created: {error}"),
    };
    println!("Vulkan: {:?}", renderer.device());
    table("Vulkan", |frame| {
        // A program's pipelines are built on a worker: the frames before they are ready draw the window without it.
        for _ in 0..4000 {
            renderer.draw(frame, Scale::IDENTITY).expect("the frame");
            let report = frame.shader_timings().take();
            if !report.refused.iter().any(|(_, reason)| reason == "compiling") {
                renderer.screenshot().expect("a readback");
                return report;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the program's pipelines were not built in 20 s");
    });
}
