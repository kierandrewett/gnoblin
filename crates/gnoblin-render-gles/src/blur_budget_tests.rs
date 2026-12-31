//! The blur program against the shader watchdog's budget, at the sizes the desktop draws it.
//!
//! A pass that costs more than [`SHADER_FRAME_BUDGET`] for [`FRAMES_OVER_BUDGET`] frames in a row is switched off, so a
//! blur that is too slow at a real output size draws nothing rather than drawing late. Each test is one blur the shell
//! draws, on a 1920x1080 output at scale 1 and a 3840x2160 output at scale 2 (the same 1920x1080 logical scene):
//!
//! 1. A bar across the top of the output blurs the layers below it.
//! 2. A card blurs the layers below it.
//! 3. A 1280x800 window blurs its own picture with a filter.

use super::tests::{gles, probe};
use super::*;
use gnoblin_render::{Effects, FilterParams, PassInput, Program, ProgramPass};
use gnoblin_render_frame::frame::Solid;
use gnoblin_render_frame::shader::SHADER_FRAME_BUDGET;
use std::time::Instant;

/// The program of the shell's blur settings (24 logical pixels, three sweeps) over the layers below a node.
fn backdrop_program() -> Program {
    let settings = gnoblin_blur::Settings {
        radius: 24.0,
        ..gnoblin_blur::Settings::default()
    };
    let plan = gnoblin_blur::plan(&settings).expect("a blur of 24 pixels is a plan");
    let passes = plan
        .passes
        .iter()
        .map(|pass| {
            let first = match pass.first {
                gnoblin_blur::Input::Backdrop => PassInput::Backdrop,
                gnoblin_blur::Input::Content => PassInput::Content,
                gnoblin_blur::Input::Pass(index) => PassInput::Pass(index),
            };
            let params: Vec<f32> = pass.params.iter().map(|value| *value as f32).collect();
            ProgramPass::new(&pass.source, first, None, pass.downscale, &params)
        })
        .collect();
    Program::new(passes, plan.pad as f32)
}

fn glass(dst: Rect, program: Program) -> Layer {
    let mut solid = Solid::new(dst, Color::TRANSPARENT);
    let mut effects = Effects::new();
    effects.push(Pass::Program(program)).expect("a program in range");
    solid.effects = effects;
    Layer::Solid(solid)
}

/// Stripes, so a blur has an edge to work on.
fn wallpaper() -> Vec<Layer> {
    (0..48)
        .map(|stripe| {
            let shade = if stripe % 2 == 0 { 40 } else { 200 };
            Layer::Solid(Solid::new(
                Rect::new(stripe * 40, 0, 40, 1080),
                Color::from_rgba8(shade, 90, 255 - shade, 255),
            ))
        })
        .collect()
}

/// Draws the scene twice (the first draw compiles the program) and holds the second, with its readback, to the budget.
fn within_budget(what: &str, extra: Vec<Layer>) {
    for (physical, scale) in [(Size::new(1920, 1080), 1), (Size::new(3840, 2160), 2)] {
        let Some(mut renderer) = gles(physical) else {
            return;
        };
        let mut frame = OutputFrame::new();
        frame.set_background(Color::BLACK);
        frame.push_damage(Rect::new(0, 0, physical.width, physical.height));
        for layer in wallpaper().into_iter().chain(extra.iter().cloned()) {
            frame.push_layer(layer);
        }
        renderer
            .draw(&frame, Scale::integral(scale))
            .expect("the first frame draws");
        let started = Instant::now();
        renderer
            .draw(&frame, Scale::integral(scale))
            .expect("the second frame draws");
        let image = renderer.screenshot().expect("a readback");
        let elapsed = started.elapsed();
        if renderer.is_software() {
            // A CPU rasteriser cannot meet a GPU's budget at these sizes (the watchdog switches the blur off there), so
            // the time is printed for the record and the frame must still draw.
            println!("{what} at scale {scale} took {elapsed:?} on {}", renderer.driver());
        } else {
            assert!(
                elapsed < SHADER_FRAME_BUDGET,
                "{what} at scale {scale} took {elapsed:?} on {}, over the {SHADER_FRAME_BUDGET:?} the watchdog allows",
                renderer.driver()
            );
            let report = frame.shader_timings().take();
            assert!(
                report.refused.is_empty(),
                "{what} at scale {scale} was refused: {report:?}"
            );
        }
        assert_ne!(probe(&image, 100, 10), [0, 0, 0, 0], "{what} at scale {scale} draws");
    }
}

#[test]
fn a_bar_across_the_output_blurs_inside_the_shader_budget() {
    within_budget("the bar", vec![glass(Rect::new(0, 0, 1920, 40), backdrop_program())]);
}

#[test]
fn a_card_blurs_inside_the_shader_budget() {
    within_budget(
        "the card",
        vec![glass(Rect::new(760, 300, 400, 300), backdrop_program())],
    );
}

#[test]
fn a_window_filter_blurs_inside_the_shader_budget() {
    let mut window = Solid::new(Rect::new(320, 140, 1280, 800), Color::from_rgba8(230, 120, 30, 255));
    let mut effects = Effects::new();
    effects
        .push(Pass::Filter(FilterParams {
            blur: 24.0,
            ..FilterParams::default()
        }))
        .expect("a filter in range");
    window.effects = effects;
    within_budget("the window", vec![Layer::Solid(window)]);
}
