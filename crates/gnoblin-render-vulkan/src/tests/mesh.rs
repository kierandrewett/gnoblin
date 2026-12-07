//! Golden pixels on the Vulkan renderer, the GLES renderer's cases (`gnoblin-render-gles/src/mesh_tests.rs`), for a layer bent by a mesh and for a layer drawn in three dimensions with its shadow, border and corners.
//!
//! Each test is one way the drawing could be wrong and still draw something plausible:
//!
//! 1. A bent layer is drawn where it was, unbent.
//! 2. A bent layer's border stays on the unbent rectangle.
//! 3. A bent surface's picture is not carried with its cells.
//! 4. A layer with an identity model loses its shadow, border or rounded corners next to the flat path.
//! 5. A layer pushed back in depth draws its border off its own plane.
//! 6. A bent layer with a program (a blur's glass) is composed flat, cut to its unbent rectangle.

use std::sync::Arc;

use gnoblin_render::{Border, Mat4, Mesh, Pass, PassInput, Program, ProgramPass, Shadow};
use gnoblin_render_frame::frame::Model;
use gnoblin_types::Vec3;

use super::*;

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 200, 0, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];

fn frame_of(size: Size, layers: Vec<Layer>) -> OutputFrame {
    let mut frame = OutputFrame::new();
    frame.set_background(Color::BLACK);
    frame.push_damage(Rect::new(0, 0, size.width, size.height));
    for layer in layers {
        frame.push_layer(layer);
    }
    frame
}

fn render(renderer: &mut Vulkan, frame: &OutputFrame) -> Image {
    renderer.draw(frame, Scale::IDENTITY).expect("the frame draws");
    let image = renderer.screenshot().expect("a readback");
    clean(renderer);
    image
}

fn probe(image: &Image, x: i32, y: i32) -> [u8; 4] {
    image.colour_at(x, y).expect("a pixel inside the picture")
}

/// A mesh of one cell whose top edge stays and whose bottom edge moves right by `shear`.
fn sheared(shear: f32) -> Mesh {
    Mesh::new(1, 1, vec![[0.0, 0.0], [0.0, 0.0], [shear, 0.0], [shear, 0.0]]).expect("a mesh in range")
}

fn bent(mut effects: Effects, mesh: Mesh) -> Effects {
    effects.set_mesh(Some(mesh));
    effects
}

fn border(width: f32) -> Pass {
    Pass::Border(Border {
        width,
        offset: 0.0,
        inset: false,
        color: Color::from_rgba8(GREEN[0], GREEN[1], GREEN[2], GREEN[3]),
    })
}

#[track_caller]
fn assert_near(got: [u8; 4], want: [u8; 4], tolerance: u8, what: &str) {
    assert!(
        got.iter().zip(want).all(|(got, want)| got.abs_diff(want) <= tolerance),
        "{what}: drew {got:?}, expected {want:?}"
    );
}

#[test]
fn a_bent_layer_moves_its_pixels_with_its_vertices() {
    let size = Size::new(48, 32);
    let Some(mut renderer) = renderer(size) else {
        return;
    };
    let mut solid = Solid::new(Rect::new(8, 8, 16, 16), Color::from_rgba8(255, 0, 0, 255));
    solid.effects = bent(Effects::new(), sheared(16.0));
    let image = render(&mut renderer, &frame_of(size, vec![Layer::Solid(solid)]));
    assert_near(
        probe(&image, 10, 9),
        RED,
        1,
        "the top edge stays, so its left end is still red",
    );
    assert_eq!(
        probe(&image, 10, 22),
        BLACK,
        "the bottom moved right 15 px, leaving its old left end"
    );
    assert_near(
        probe(&image, 36, 22),
        RED,
        1,
        "the bottom right is past the unbent rectangle",
    );
    assert_eq!(probe(&image, 36, 9), BLACK, "the top right does not move");
}

#[test]
fn a_bent_layers_border_follows_the_bent_edge() {
    let size = Size::new(48, 32);
    let Some(mut renderer) = renderer(size) else {
        return;
    };
    let mut solid = Solid::new(Rect::new(8, 8, 16, 16), Color::TRANSPARENT);
    let mut effects = Effects::new();
    effects.push(border(2.0)).expect("a pass in range");
    // Eight rows, so the border's own quad, which reaches past the layer, follows the shear closely.
    let mesh = Mesh::sampled(1, 8, |_, v| [v * 16.0, 0.0]).expect("a mesh in range");
    solid.effects = bent(effects, mesh);
    let image = render(&mut renderer, &frame_of(size, vec![Layer::Solid(solid)]));
    // At a row y the layer's left edge is at 8 + (y - 8), its border 2 px left of that.
    assert_near(
        probe(&image, 8, 9),
        GREEN,
        2,
        "the left border near the top barely moves",
    );
    assert_eq!(probe(&image, 7, 22), BLACK, "the left border at the bottom moved right");
    assert_near(
        probe(&image, 21, 22),
        GREEN,
        2,
        "the left border near the bottom is 14 px right",
    );
}

#[test]
fn a_bent_surface_carries_its_picture_with_its_cells() {
    let size = Size::new(48, 24);
    let Some(mut renderer) = renderer(size) else {
        return;
    };
    // Left half red, right half blue.
    let mut pixels = Vec::new();
    for _ in 0..8 {
        for x in 0..16 {
            pixels.extend_from_slice(if x < 8 { &[255, 0, 0, 255] } else { &[0, 0, 255, 255] });
        }
    }
    let picture = Arc::new(Image::new(Size::new(16, 8), 64, pixels).expect("an image that holds its rows"));
    let mesh = Mesh::new(1, 1, vec![[16.0, 0.0]; 4]).expect("a mesh in range");
    let layer = Layer::Surface(Surface {
        source: SurfaceSource::Snapshot(picture),
        src: RectF {
            x: 0.0,
            y: 0.0,
            width: 16.0,
            height: 8.0,
        },
        dst: Rect::new(4, 8, 16, 8),
        transform: smithay::utils::Transform::Normal,
        opacity: 1.0,
        tint: Color::WHITE,
        corner_radius: 0.0,
        silhouette: None,
        effects: bent(Effects::new(), mesh),
        model: None,
        secure: false,
        content: None,
    });
    let image = render(&mut renderer, &frame_of(size, vec![layer]));
    assert_eq!(probe(&image, 6, 12), BLACK, "the whole picture moved 16 px right");
    assert_near(probe(&image, 22, 12), RED, 1, "its red half is 16 px right");
    assert_near(
        probe(&image, 33, 12),
        [0, 0, 255, 255],
        1,
        "its blue half is 16 px right",
    );
}

/// A pass that inverts the backdrop: the glass over blue is yellow.
const INVERT: &str = "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {
    let c = first(uv);
    return vec4<f32>(c.a - c.rgb, c.a);
}";

/// [`render`] once the worker has built every program pass of `frame`: the draws before find a pass still compiling and
/// leave the program out, and their reports are dropped.
fn render_compiled(renderer: &mut Vulkan, frame: &OutputFrame) -> Image {
    for _ in 0..4000 {
        renderer.draw(frame, Scale::IDENTITY).expect("the frame draws");
        if renderer.drawing.shaders.borrow().pending() == 0 {
            return render(renderer, frame);
        }
        frame.shader_timings().take();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("the worker did not answer in 20 s");
}

#[test]
fn a_bent_layer_with_a_program_bends_its_glass_pixels_and_corners_once() {
    let size = Size::new(48, 32);
    let Some(mut renderer) = renderer(size) else {
        return;
    };
    let background = Layer::Solid(Solid::new(Rect::new(0, 0, 48, 32), Color::from_rgba8(0, 0, 255, 255)));
    // A rounded half-transparent red square at (8, 8) with a program that inverts its backdrop, moved 8 px right whole by
    // its mesh: it is drawn over (16, 8) to (32, 24), orange where its red is over its yellow glass.
    let mut solid = Solid::new(Rect::new(8, 8, 16, 16), Color::from_rgba8(255, 0, 0, 128));
    solid.corner_radius = 6.0;
    let mut effects = Effects::new();
    let program = Program::new(vec![ProgramPass::new(INVERT, PassInput::Backdrop, None, 1, &[])], 0.0);
    effects.push(Pass::Program(program)).expect("a program in range");
    let mesh = Mesh::new(1, 1, vec![[8.0, 0.0]; 4]).expect("a mesh in range");
    solid.effects = bent(effects, mesh);
    let image = render_compiled(&mut renderer, &frame_of(size, vec![background, Layer::Solid(solid)]));
    const BLUE: [u8; 4] = [0, 0, 255, 255];
    const ORANGE: [u8; 4] = [255, 127, 0, 255];
    assert_near(
        probe(&image, 11, 15),
        BLUE,
        1,
        "the strip the layer moved out of shows what is under it, not the glass",
    );
    assert_near(
        probe(&image, 20, 15),
        ORANGE,
        3,
        "the layer's middle: its red over its glass",
    );
    assert_near(
        probe(&image, 28, 15),
        ORANGE,
        3,
        "the strip the layer moved into shows its pixels and glass, past its unbent rectangle",
    );
    assert_near(
        probe(&image, 16, 8),
        BLUE,
        1,
        "the top-left corner is cut where the layer is drawn",
    );
    assert_near(probe(&image, 31, 23), BLUE, 1, "and the bottom-right corner");
    assert_near(
        probe(&image, 23, 9),
        ORANGE,
        3,
        "the unbent rectangle's top-right corner is the bent layer's straight top edge, not cut",
    );
    assert_near(probe(&image, 36, 15), BLUE, 1, "nothing is drawn past the bent layer");
}

/// A rounded red rectangle with a shadow and a green border, flat or on a model.
fn dressed(model: Option<Model>) -> Layer {
    let mut solid = Solid::new(Rect::new(12, 12, 24, 24), Color::from_rgba8(255, 0, 0, 255));
    solid.corner_radius = 8.0;
    let mut effects = Effects::new();
    effects
        .push(Pass::Shadow(Shadow {
            offset: Vec3::new(0.0, 4.0, 0.0),
            blur: 4.0,
            spread: 0.0,
            opacity: 1.0,
            color: Color::from_rgba8(255, 255, 255, 200),
            frame: false,
            inset: false,
        }))
        .expect("a pass in range");
    effects.push(border(2.0)).expect("a pass in range");
    solid.effects = effects;
    solid.model = model;
    Layer::Solid(solid)
}

#[test]
fn a_layer_in_three_dimensions_keeps_its_shadow_border_and_corners() {
    let size = Size::new(48, 48);
    let Some(mut renderer) = renderer(size) else {
        return;
    };
    let flat = render(&mut renderer, &frame_of(size, vec![dressed(None)]));
    // The model maps the layer's own plane, origin at its top-left, to the output. An opaque layer writes depth: its
    // shadow, drawn first on the same plane, must not hide its own pixels.
    for opaque in [false, true] {
        let model = Model {
            matrix: Mat4::translation(12.0, 12.0, 0.0),
            opaque,
        };
        let spatial = render(&mut renderer, &frame_of(size, vec![dressed(Some(model))]));
        for (x, y, what) in [
            (24, 24, "fill"),
            (11, 24, "left border"),
            (24, 36, "bottom border"),
            (12, 12, "cut corner"),
            (14, 14, "inside the corner's curve"),
            (24, 40, "shadow below"),
            (24, 6, "above the shadow"),
        ] {
            assert_near(
                probe(&spatial, x, y),
                probe(&flat, x, y),
                3,
                &format!("the 3D (opaque {opaque}) {what} at {x},{y} matches the flat path"),
            );
        }
    }
    assert_near(probe(&flat, 24, 24), RED, 1, "the flat fill");
    assert_near(probe(&flat, 11, 24), GREEN, 2, "the flat border");
    let corner = probe(&flat, 12, 12);
    assert!(corner[0] < 128 && corner[1] < 128, "the flat corner is cut: {corner:?}");
    let shadow = probe(&flat, 24, 40);
    assert!(shadow[0] > 40, "the flat shadow shows below the rectangle: {shadow:?}");
}

#[test]
fn a_layer_pushed_back_draws_its_border_on_its_plane() {
    let size = Size::new(64, 64);
    let Some(mut renderer) = renderer(size) else {
        return;
    };
    // A 32 x 32 square centred on the output, pushed back so perspective shrinks it to half.
    let (centre, distance) = (32.0_f64, 40.0_f64);
    let world = Mat4::translation(16.0, 16.0, -distance);
    let model = Model {
        matrix: Mat4::perspective(centre, centre, distance, 1.0, 1000.0).mul(&world),
        opaque: false,
    };
    let mut solid = Solid::new(Rect::new(16, 16, 32, 32), Color::from_rgba8(255, 0, 0, 255));
    let mut effects = Effects::new();
    effects.push(border(4.0)).expect("a pass in range");
    solid.effects = effects;
    solid.model = Some(model);
    let image = render(&mut renderer, &frame_of(size, vec![Layer::Solid(solid)]));
    // Half size: the square spans 24..40, its 4 px border 2 px outside it.
    assert_near(probe(&image, 32, 32), RED, 1, "the centre");
    assert_near(
        probe(&image, 23, 32),
        GREEN,
        2,
        "the left border, halved with its plane",
    );
    assert_eq!(probe(&image, 19, 32), BLACK, "outside the halved border");
    assert_eq!(probe(&image, 13, 32), BLACK, "where the unshrunk border would be");
}
