//! The program effect on GLES: passes over offscreen pictures, their inputs, the pad they read and the glass the last draws.

use super::tests::{gles, probe};
use super::*;
use gnoblin_render::{Effects, PassInput, Program, ProgramPass, Shadow, Vec3};
use gnoblin_render_frame::frame::Solid;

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

fn program_pass(source: &str, first: PassInput, downscale: u32, params: &[f32]) -> ProgramPass {
    ProgramPass::new(source, first, None, downscale, params)
}

/// A transparent layer over `dst` that carries `program`: everything it shows is the program's glass.
fn glass(dst: Rect, colour: Color, program: Program) -> Layer {
    let mut solid = Solid::new(dst, colour);
    let mut effects = Effects::new();
    effects.push(Pass::Program(program)).expect("a program in range");
    solid.effects = effects;
    Layer::Solid(solid)
}

fn plain(dst: Rect, colour: [u8; 4], secure: bool) -> Layer {
    let mut solid = Solid::new(dst, Color::from_rgba8(colour[0], colour[1], colour[2], colour[3]));
    solid.secure = secure;
    Layer::Solid(solid)
}

fn frame_of(size: Size, layers: Vec<Layer>) -> OutputFrame {
    let mut frame = OutputFrame::new();
    frame.set_background(Color::BLACK);
    frame.push_damage(Rect::new(0, 0, size.width, size.height));
    for layer in layers {
        frame.push_layer(layer);
    }
    frame
}

fn render(renderer: &mut Gles, frame: &OutputFrame) -> Image {
    renderer.draw(frame, Scale::IDENTITY).expect("the frame draws");
    renderer.screenshot().expect("a readback")
}

#[track_caller]
fn assert_pixel(image: &Image, x: i32, y: i32, want: [u8; 4], what: &str) {
    let got = probe(image, x, y);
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
    let Some(mut renderer) = gles(size) else {
        return;
    };
    let mut layers = red_over_blue();
    let program = Program::new(vec![program_pass(INVERT, PassInput::Backdrop, 1, &[])], 0.0);
    layers.push(glass(Rect::new(16, 16, 32, 32), Color::TRANSPARENT, program));
    let image = render(&mut renderer, &frame_of(size, layers));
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
}

#[test]
fn a_chain_of_reduced_passes_keeps_the_picture_upright() {
    let size = Size::new(64, 64);
    let Some(mut renderer) = gles(size) else {
        return;
    };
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
    let image = render(&mut renderer, &frame_of(size, layers));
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
}

#[test]
fn a_program_reads_the_backdrop_as_far_as_its_pad_and_no_further() {
    let size = Size::new(64, 64);
    let Some(mut renderer) = gles(size) else {
        return;
    };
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
    let padded = render(&mut renderer, &scene(8.0));
    assert_pixel(&padded, 40, 24, RED, "within the pad the stripe is read");
    // With no pad the area is the node itself, and a read left of it is the nearest edge pixel: white.
    let tight = render(&mut renderer, &scene(0.0));
    assert_pixel(&tight, 40, 24, WHITE, "without a pad nothing outside the node is read");
}

#[test]
fn a_secure_window_is_black_in_a_programs_backdrop() {
    let size = Size::new(64, 64);
    let Some(mut renderer) = gles(size) else {
        return;
    };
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
    let open = render(&mut renderer, &scene(false));
    assert_pixel(&open, 8, 8, RED, "an ordinary window is read as it is");
    let secret = render(&mut renderer, &scene(true));
    assert_pixel(
        &secret,
        8,
        8,
        BLACK,
        "a secure window reads black in every pass's backdrop",
    );
    assert_pixel(&secret, 48, 8, WHITE, "what is not secure is read as it is");
}

#[test]
fn a_program_reads_the_nodes_own_pixels_and_its_content_is_drawn_over_the_glass() {
    let size = Size::new(32, 32);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    let program = Program::new(vec![program_pass(ALPHA_GREEN, PassInput::Content, 1, &[])], 0.0);
    let layer = glass(Rect::new(8, 8, 16, 16), Color::new(1.0, 1.0, 1.0, 0.5), program);
    let image = render(&mut renderer, &frame_of(size, vec![layer]));
    // The glass is green at the content's alpha (0.5); the half-white content goes over it.
    assert_pixel(
        &image,
        16,
        16,
        [128, 191, 128, 255],
        "the content's alpha made the glass",
    );
    assert_pixel(&image, 2, 2, BLACK, "outside the node nothing is drawn");
}

#[test]
fn a_program_whose_pass_does_not_compile_is_reported_and_the_layer_still_draws() {
    let size = Size::new(32, 32);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    let broken = "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> { return nothing; }";
    let program = Program::new(vec![program_pass(broken, PassInput::Backdrop, 1, &[])], 0.0);
    let key = program.key();
    let frame = frame_of(
        size,
        vec![
            plain(Rect::new(0, 0, 32, 32), BLUE, false),
            glass(Rect::new(8, 8, 16, 16), Color::new(1.0, 1.0, 1.0, 1.0), program),
        ],
    );
    let image = render(&mut renderer, &frame);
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
}

#[test]
fn a_programs_backdrop_is_copied_from_the_frame_where_the_damage_covers_it_and_equals_the_layers_below_drawn_again() {
    let size = Size::new(64, 64);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    // The glass reads its backdrop two pixels left of its left edge, inside its own shadow (spread 2): a backdrop taken
    // after the layer started drawing would be dark there.
    let scene = |secure: bool, damage: &[Rect]| {
        let program = Program::new(vec![program_pass(LEFT_OF_NODE, PassInput::Backdrop, 1, &[2.0])], 6.0);
        let mut glass = glass(Rect::new(16, 16, 32, 32), Color::TRANSPARENT, program);
        if let Layer::Solid(solid) = &mut glass {
            let mut effects = Effects::new();
            effects
                .push(Pass::Shadow(Shadow {
                    offset: Vec3::new(0.0, 2.0, 0.0),
                    blur: 1.0,
                    spread: 2.0,
                    opacity: 1.0,
                    color: Color::from_rgba8(0, 0, 0, 255),
                    frame: false,
                    inset: false,
                }))
                .expect("a shadow in range");
            for pass in solid.effects.passes() {
                effects.push(pass.clone()).expect("the program in range");
            }
            solid.effects = effects;
        }
        let mut frame = OutputFrame::new();
        frame.set_background(Color::BLACK);
        for rect in damage {
            frame.push_damage(*rect);
        }
        frame.push_layer(plain(Rect::new(0, 0, 64, 64), WHITE, false));
        frame.push_layer(plain(Rect::new(0, 0, 64, 24), RED, false));
        frame.push_layer(plain(Rect::new(40, 0, 24, 64), BLUE, false));
        // Left of the glass, within its pad, when secure; otherwise away from both.
        let small = if secure {
            Rect::new(8, 40, 8, 8)
        } else {
            Rect::new(0, 60, 4, 4)
        };
        frame.push_layer(plain(small, RED, secure));
        frame.push_layer(glass);
        frame
    };
    let whole = [Rect::new(0, 0, 64, 64)];
    // Two halves that each cut through the program's area: neither holds the whole backdrop.
    let halves = [Rect::new(0, 0, 32, 64), Rect::new(32, 0, 32, 64)];

    let before = renderer.program_backdrops_drawn;
    let copied = render(&mut renderer, &scene(false, &whole));
    assert_eq!(
        renderer.program_backdrops_drawn, before,
        "with the whole area damaged the backdrop is copied out of the frame, not drawn again"
    );
    let drawn = render(&mut renderer, &scene(false, &halves));
    assert_eq!(
        renderer.program_backdrops_drawn,
        before + 1,
        "with the area split across damage rectangles the layers below are drawn again"
    );
    for y in 0..64 {
        for x in 0..64 {
            let (copy, draw) = (probe(&copied, x, y), probe(&drawn, x, y));
            assert!(
                copy.iter()
                    .zip(draw)
                    .all(|(copy, draw)| copy.abs_diff(draw) <= TOLERANCE),
                "the pixel at {x},{y} is {copy:?} from the copied backdrop and {draw:?} from the drawn one"
            );
        }
    }
    assert_pixel(
        &copied,
        24,
        20,
        RED,
        "the red band left of the glass, without the glass's shadow",
    );
    assert_pixel(
        &copied,
        24,
        44,
        WHITE,
        "the white left of the glass, without the shadow",
    );

    let secret = render(&mut renderer, &scene(true, &whole));
    assert_eq!(
        renderer.program_backdrops_drawn,
        before + 2,
        "a secure window under the area is drawn black in a backdrop of its own, never copied"
    );
    assert_pixel(
        &secret,
        24,
        44,
        BLACK,
        "the secure window left of the glass reads black",
    );
    assert_pixel(&secret, 9, 44, RED, "and the frame itself still shows it");
}
