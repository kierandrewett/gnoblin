//! The program effect on Vulkan: the GLES cases (`gnoblin-render-gles/src/program_tests.rs`), drawn here. Passes over
//! offscreen pictures, their inputs, the pad they read and the glass the last draws. They need a Vulkan device like every
//! drawing test here, and print why and return on a machine that has none.

use std::time::Duration;

use gnoblin_render::{Pass, PassInput, Program, ProgramPass};

use super::*;

/// How far a channel may be from what a probe expects, in levels of 255.
const TOLERANCE: u8 = 4;

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];

/// A pass that inverts what it reads: red becomes cyan.
const INVERT: &str = "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {
    let c = first(uv);
    return vec4<f32>(c.a - c.rgb, c.a);
}";

/// A pass that passes its first input on.
const COPY: &str = "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {
    return first(uv);
}";

/// A pass that reads its first input `p[0]` logical pixels left of the node's left edge, at this row.
const LEFT_OF_NODE: &str = "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {
    return first(vec2<f32>(node_rect().x - p[0] * logical_pixel().x, uv.y));
}";

/// A pass that is green as strong as its first input's alpha.
const ALPHA_GREEN: &str = "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {
    return vec4<f32>(0.0, first(uv).a, 0.0, 1.0);
}";

/// A pass that mixes its two inputs half and half.
const MIX: &str = "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {
    return mix(first(uv), second(uv), 0.5);
}";

fn program_pass(source: &str, first: PassInput, downscale: u32, params: &[f32]) -> ProgramPass {
    ProgramPass::new(source, first, None, downscale, params)
}

/// A layer over `dst` of `colour` that carries `program`.
fn glass(dst: Rect, colour: Color, program: Program) -> Layer {
    let mut solid = Solid::new(dst, colour);
    solid.effects.push(Pass::Program(program)).expect("a program in range");
    Layer::Solid(solid)
}

fn plain(dst: Rect, colour: [u8; 4], secure: bool) -> Layer {
    let mut solid = Solid::new(dst, Color::from_rgba8(colour[0], colour[1], colour[2], colour[3]));
    solid.secure = secure;
    Layer::Solid(solid)
}

fn frame_of(size: Size, layers: Vec<Layer>) -> OutputFrame {
    let mut frame = frame(Color::BLACK, size);
    for layer in layers {
        frame.push_layer(layer);
    }
    frame
}

/// Draws `frame` until the worker has built every pass in it, then reads the target back. The draws before the last find a
/// pass still compiling, and their reports are dropped.
fn render(vulkan: &mut Vulkan, frame: &OutputFrame) -> Image {
    for _ in 0..4000 {
        vulkan.draw(frame, Scale::IDENTITY).expect("the frame");
        if vulkan.drawing.shaders.borrow().pending() == 0 {
            vulkan.draw(frame, Scale::IDENTITY).expect("the frame");
            return vulkan.screenshot().expect("a readback");
        }
        frame.shader_timings().take();
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the worker did not answer in 20 s");
}

#[track_caller]
fn assert_pixel(image: &Image, x: i32, y: i32, want: [u8; 4], what: &str) {
    let got = image.colour_at(x, y).expect("a pixel");
    assert!(
        got.iter().zip(want).all(|(got, want)| got.abs_diff(want) <= TOLERANCE),
        "{what}: the pixel at {x},{y} is {got:?}, want {want:?}"
    );
}

/// Red above, blue below, over the whole 64 by 64 output.
fn red_over_blue() -> Vec<Layer> {
    vec![
        plain(Rect::new(0, 0, 64, 32), RED, false),
        plain(Rect::new(0, 32, 64, 32), BLUE, false),
    ]
}

#[test]
fn a_one_pass_program_draws_its_glass_from_the_backdrop_over_the_node_only() {
    let size = Size::new(64, 64);
    let Some(mut vulkan) = renderer(size) else { return };
    let mut layers = red_over_blue();
    let program = Program::new(vec![program_pass(INVERT, PassInput::Backdrop, 1, &[])], 0.0);
    layers.push(glass(Rect::new(16, 16, 32, 32), Color::TRANSPARENT, program));
    let image = render(&mut vulkan, &frame_of(size, layers));
    assert_pixel(
        &image,
        24,
        20,
        [0, 255, 255, 255],
        "red behind the node is drawn inverted",
    );
    assert_pixel(
        &image,
        24,
        44,
        [255, 255, 0, 255],
        "blue behind it too, the right way up",
    );
    assert_pixel(&image, 4, 4, RED, "outside the node the frame is untouched");
    assert_pixel(&image, 4, 60, BLUE, "below too");
    clean(&vulkan);
}

#[test]
fn a_chain_of_reduced_passes_keeps_the_picture_upright() {
    let size = Size::new(64, 64);
    let Some(mut vulkan) = renderer(size) else { return };
    let mut layers = red_over_blue();
    // Half size, then a quarter, then back to full: every picture between flips the rows if anything does.
    let program = Program::new(
        vec![
            program_pass(COPY, PassInput::Backdrop, 2, &[]),
            program_pass(COPY, PassInput::Pass(0), 4, &[]),
            program_pass(INVERT, PassInput::Pass(1), 1, &[]),
        ],
        0.0,
    );
    layers.push(glass(Rect::new(0, 0, 64, 64), Color::TRANSPARENT, program));
    let image = render(&mut vulkan, &frame_of(size, layers));
    assert_pixel(
        &image,
        32,
        8,
        [0, 255, 255, 255],
        "the top stays red behind, inverted to cyan",
    );
    assert_pixel(
        &image,
        32,
        56,
        [255, 255, 0, 255],
        "the bottom stays blue behind, inverted to yellow",
    );
    clean(&vulkan);
}

#[test]
fn a_program_reads_the_backdrop_as_far_as_its_pad_and_no_further() {
    let size = Size::new(64, 64);
    let Some(mut vulkan) = renderer(size) else { return };
    let scene = |pad: f32| {
        // Six pixels left of the node: the middle of the stripe, so the bilinear tap reads two red texels.
        let program = Program::new(vec![program_pass(LEFT_OF_NODE, PassInput::Backdrop, 1, &[6.0])], pad);
        frame_of(
            size,
            vec![
                plain(Rect::new(0, 0, 64, 64), WHITE, false),
                // A red stripe four to eight pixels left of the node.
                plain(Rect::new(24, 0, 4, 64), RED, false),
                glass(Rect::new(32, 16, 16, 16), Color::TRANSPARENT, program),
            ],
        )
    };
    let padded = render(&mut vulkan, &scene(8.0));
    assert_pixel(&padded, 40, 24, RED, "within the pad the stripe is read");
    // With no pad the area is the node itself, and a read left of it is the nearest edge pixel: white.
    let tight = render(&mut vulkan, &scene(0.0));
    assert_pixel(&tight, 40, 24, WHITE, "without a pad nothing outside the node is read");
    clean(&vulkan);
}

#[test]
fn a_secure_window_is_black_in_a_programs_backdrop() {
    let size = Size::new(64, 64);
    let Some(mut vulkan) = renderer(size) else { return };
    let scene = |secure: bool| {
        let program = Program::new(vec![program_pass(COPY, PassInput::Backdrop, 1, &[])], 0.0);
        frame_of(
            size,
            vec![
                plain(Rect::new(0, 0, 64, 64), WHITE, false),
                plain(Rect::new(0, 0, 32, 64), RED, secure),
                glass(Rect::new(0, 0, 64, 64), Color::TRANSPARENT, program),
            ],
        )
    };
    let open = render(&mut vulkan, &scene(false));
    assert_pixel(&open, 8, 8, RED, "an ordinary window is read as it is");
    let secret = render(&mut vulkan, &scene(true));
    assert_pixel(
        &secret,
        8,
        8,
        BLACK,
        "a secure window reads black in every pass's backdrop",
    );
    assert_pixel(&secret, 48, 8, WHITE, "what is not secure is read as it is");
    clean(&vulkan);
}

#[test]
fn a_program_reads_the_nodes_own_pixels_and_its_content_is_drawn_over_the_glass() {
    let size = Size::new(32, 32);
    let Some(mut vulkan) = renderer(size) else { return };
    let program = Program::new(vec![program_pass(ALPHA_GREEN, PassInput::Content, 1, &[])], 0.0);
    let layer = glass(Rect::new(8, 8, 16, 16), Color::new(1.0, 1.0, 1.0, 0.5), program);
    let image = render(&mut vulkan, &frame_of(size, vec![layer]));
    // The glass is green at the content's alpha (0.5); the half-white content goes over it.
    assert_pixel(
        &image,
        16,
        16,
        [128, 191, 128, 255],
        "the content's alpha made the glass",
    );
    assert_pixel(&image, 2, 2, BLACK, "outside the node nothing is drawn");
    clean(&vulkan);
}

#[test]
fn a_pass_reads_two_inputs() {
    let size = Size::new(64, 64);
    let Some(mut vulkan) = renderer(size) else { return };
    let mut layers = red_over_blue();
    let program = Program::new(
        vec![
            program_pass(INVERT, PassInput::Backdrop, 1, &[]),
            ProgramPass::new(MIX, PassInput::Backdrop, Some(PassInput::Pass(0)), 1, &[]),
        ],
        0.0,
    );
    layers.push(glass(Rect::new(0, 0, 64, 64), Color::TRANSPARENT, program));
    let image = render(&mut vulkan, &frame_of(size, layers));
    // Red and its inverse, cyan, half and half.
    assert_pixel(
        &image,
        32,
        8,
        [128, 128, 128, 255],
        "the backdrop and the first pass are mixed",
    );
    clean(&vulkan);
}

#[test]
fn a_program_whose_pass_does_not_compile_is_reported_and_the_layer_still_draws() {
    let size = Size::new(32, 32);
    let Some(mut vulkan) = renderer(size) else { return };
    let broken = "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> { return nothing; }";
    let program = Program::new(vec![program_pass(broken, PassInput::Backdrop, 1, &[])], 0.0);
    let key = program.key();
    let frame = frame_of(
        size,
        vec![
            plain(Rect::new(0, 0, 32, 32), BLUE, false),
            glass(Rect::new(8, 8, 16, 16), Color::WHITE, program),
        ],
    );
    let image = render(&mut vulkan, &frame);
    assert_pixel(
        &image,
        16,
        16,
        WHITE,
        "the layer's own colour is drawn without the glass",
    );
    let report = frame.shader_timings().take();
    assert!(
        report
            .refused
            .iter()
            .any(|(refused, reason)| *refused == key && reason == "compile-failed"),
        "the program is reported refused: {report:?}"
    );
    clean(&vulkan);
}

#[test]
fn the_cost_of_a_program_is_reported_under_its_key() {
    let size = Size::new(32, 32);
    let Some(mut vulkan) = renderer(size) else { return };
    let program = Program::new(
        vec![
            program_pass(COPY, PassInput::Backdrop, 2, &[]),
            program_pass(INVERT, PassInput::Pass(0), 1, &[]),
        ],
        0.0,
    );
    let key = program.key();
    let frame = frame_of(
        size,
        vec![
            plain(Rect::new(0, 0, 32, 32), BLUE, false),
            glass(Rect::new(8, 8, 16, 16), Color::TRANSPARENT, program),
        ],
    );
    render(&mut vulkan, &frame);
    let report = frame.shader_timings().take();
    assert!(
        report.costs.iter().any(|cost| cost.key == key),
        "the program's passes are timed under the program's key: {report:?}"
    );
    clean(&vulkan);
}

/// The program the pool tests draw: a half-size copy of the backdrop, inverted back at full size.
fn reduced_invert() -> Program {
    Program::new(
        vec![
            program_pass(COPY, PassInput::Backdrop, 2, &[]),
            program_pass(INVERT, PassInput::Pass(0), 1, &[]),
        ],
        4.0,
    )
}

#[test]
fn a_steady_program_makes_no_images() {
    let size = Size::new(64, 64);
    let Some(mut vulkan) = renderer(size) else { return };
    let mut layers = red_over_blue();
    layers.push(glass(Rect::new(8, 8, 48, 48), Color::TRANSPARENT, reduced_invert()));
    let frame = frame_of(size, layers);
    render(&mut vulkan, &frame);
    let made = vulkan.blur_images.made();
    assert!(made > 0, "the first frames made images for the program's passes");
    for _ in 0..3 {
        vulkan.draw(&frame, Scale::IDENTITY).expect("a steady frame");
    }
    assert_eq!(
        vulkan.blur_images.made(),
        made,
        "a steady frame asks the pool for the images it already has"
    );
    assert!(vulkan.footprint().scratch > 0, "the pool's images are counted");
    assert_eq!(
        vulkan.footprint().releasable,
        vulkan.footprint().scratch,
        "and can be given back"
    );
    clean(&vulkan);
}

#[test]
fn a_program_nobody_damaged_costs_nothing() {
    let size = Size::new(64, 64);
    let Some(mut vulkan) = renderer(size) else { return };
    let glass_at = Rect::new(40, 40, 20, 20);
    let mut layers = red_over_blue();
    layers.push(glass(glass_at, Color::TRANSPARENT, reduced_invert()));
    render(&mut vulkan, &frame_of(size, layers));
    assert!(
        vulkan.blur_images.len() > 0,
        "the first frames made images for the program"
    );
    // The next frame damages a corner nowhere near the program's layer, or what it reads.
    let mut corner = OutputFrame::new();
    corner.set_background(Color::BLACK);
    corner.push_damage(Rect::new(0, 0, 8, 8));
    for layer in red_over_blue() {
        corner.push_layer(layer);
    }
    corner.push_layer(glass(glass_at, Color::TRANSPARENT, reduced_invert()));
    let before = vulkan.blur_images.made();
    vulkan.draw(&corner, Scale::IDENTITY).expect("the second frame");
    assert_eq!(
        vulkan.blur_images.made(),
        before,
        "no image was made for a program nobody reads"
    );
    clean(&vulkan);
}
