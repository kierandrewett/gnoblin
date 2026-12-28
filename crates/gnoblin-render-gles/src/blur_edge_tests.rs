//! A blur on a layer that lies against the output's edges, as a bar does.
//!
//! A bar is a layer as wide as the output, at its top, with the blur as its only effect: the layer's picture holds its own
//! translucent fill. The blur must read the layers below it and show them blurred whether the layer is clear of the output's
//! edges or against them, and whether the frame damages the whole layer or only a part of it (a clock ticking).
//!
//! The backdrop is vertical stripes, so what the blur shows at a column does not depend on the row: a layer anywhere on
//! the output shows the same blurred row of them, and a blur that is not drawn shows the stripes.

use super::tests::{gles, probe};
use super::*;
use gnoblin_render::{Effects, PassInput, Program, ProgramPass};
use gnoblin_render_frame::frame::{Solid, Surface, SurfaceSource};
use gnoblin_types::RectF;
use std::sync::Arc;

/// The output, in pixels: wider than the blur reaches, so the middle of a layer is clear of the sides.
const SIZE: Size = Size::new(192, 96);

/// How far a channel may be from the layer clear of the edges, in levels of 255.
const TOLERANCE: u8 = 4;

/// How far the blurred stripes may vary along a row, in levels of 255: the stripes alone swing by 255.
const FLAT: u8 = 24;

/// The columns whose blur does not depend on the output's sides: far enough from them that the blur never reads past one.
const COLUMNS: std::ops::Range<i32> = 64..128;

/// The plugin's default blur as a program that reads what is below its layer.
fn blur() -> Program {
    let plan = gnoblin_blur::plan(&gnoblin_blur::Settings::default()).expect("the default blur is a plan");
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

fn effects() -> Effects {
    let mut effects = Effects::new();
    effects.push(Pass::Program(blur())).expect("a program in range");
    effects
}

/// Black and white stripes four pixels wide over the whole output.
fn stripes() -> Vec<Layer> {
    (0..SIZE.width as i32 / 4)
        .map(|stripe| {
            let shade = if stripe % 2 == 0 { Color::BLACK } else { Color::WHITE };
            Layer::Solid(Solid::new(Rect::new(stripe * 4, 0, 4, SIZE.height), shade))
        })
        .collect()
}

/// A layer over `dst` whose only effect is the blur and whose own pixels are a translucent black: a solid colour, or a picture
/// of a surface as a plugin's buffer node is.
fn layer(dst: Rect, surface: bool) -> Layer {
    if !surface {
        let mut solid = Solid::new(dst, Color::new(0.0, 0.0, 0.0, 0.4));
        solid.effects = effects();
        return Layer::Solid(solid);
    }
    let pixels: Vec<u8> = (0..16).flat_map(|_| [0, 0, 0, 102]).collect();
    let picture = Arc::new(Image::new(Size::new(4, 4), 16, pixels).expect("a 4x4 picture"));
    Layer::Surface(Surface {
        source: SurfaceSource::Picture(picture),
        src: RectF::new(0.0, 0.0, 4.0, 4.0),
        dst,
        transform: smithay::utils::Transform::Normal,
        opacity: 1.0,
        tint: Color::WHITE,
        corner_radius: 0.0,
        silhouette: None,
        effects: effects(),
        model: None,
        secure: false,
        content: None,
    })
}

fn frame(dst: Rect, surface: bool, damage: Rect) -> OutputFrame {
    let mut frame = OutputFrame::new();
    frame.set_background(Color::BLACK);
    frame.push_damage(damage);
    for stripe in stripes() {
        frame.push_layer(stripe);
    }
    frame.push_layer(layer(dst, surface));
    frame
}

/// The red channel of row `y` over [`COLUMNS`].
fn row(image: &Image, y: i32) -> Vec<u8> {
    COLUMNS.map(|x| probe(image, x, y)[0]).collect()
}

/// Draws `dst` with a blur over the stripes, first with the whole output damaged and then, when `partly`, with a piece of the
/// layer alone damaged, and answers what the output shows.
fn drawn(renderer: &mut Gles, dst: Rect, surface: bool, partly: bool) -> Image {
    let whole = Rect::from_size(SIZE);
    renderer
        .draw(&frame(dst, surface, whole), Scale::IDENTITY)
        .expect("the frame draws");
    if partly {
        let clock = Rect::new(80, dst.y + 4, 24, 8);
        renderer
            .draw(&frame(dst, surface, clock), Scale::IDENTITY)
            .expect("the partly damaged frame draws");
    }
    renderer.screenshot().expect("a readback")
}

#[test]
fn a_blur_on_a_layer_against_the_outputs_edges_is_the_blur_of_one_clear_of_them() {
    let Some(mut renderer) = gles(SIZE) else {
        return;
    };
    let clear = Rect::new(48, 40, 96, 16);
    for surface in [false, true] {
        for partly in [false, true] {
            let what = format!(
                "{} layer, {} damage",
                if surface { "a surface" } else { "a solid" },
                if partly { "partial" } else { "whole" }
            );
            let reference = row(&drawn(&mut renderer, clear, surface, partly), clear.y + 8);
            let (low, high) = (reference.iter().min().copied(), reference.iter().max().copied());
            assert!(
                high.zip(low).is_some_and(|(high, low)| high - low <= FLAT),
                "{what}: a layer clear of the edges shows the stripes blurred, but its row is {reference:?}"
            );
            for (place, dst) in [
                ("across the top", Rect::new(0, 0, SIZE.width, 16)),
                ("across the middle", Rect::new(0, 40, SIZE.width, 16)),
                ("across the bottom", Rect::new(0, 80, SIZE.width, 16)),
                ("in the top middle", Rect::new(48, 0, 96, 16)),
                ("in the bottom middle", Rect::new(48, 80, 96, 16)),
            ] {
                let seen = row(&drawn(&mut renderer, dst, surface, partly), dst.y + 8);
                let worst = seen
                    .iter()
                    .zip(&reference)
                    .map(|(got, want)| got.abs_diff(*want))
                    .max()
                    .unwrap_or(0);
                assert!(
                    worst <= TOLERANCE,
                    "{what}, {place}: the row differs from the blur of a layer clear of the edges by {worst}: {seen:?} against {reference:?}"
                );
            }
        }
    }
}
