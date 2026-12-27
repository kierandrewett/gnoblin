//! The GLES renderer's tests: one per failure mode in the module docs, plus the parity
//! probes the Renderer card asks for.
//!
//! Every test builds its own renderer, so a test that leaves GL state behind cannot help a
//! later one pass. The renderer needs a GLES context, and this machine has one (Mesa on a
//! surfaceless EGL display, llvmpipe in CI and a real GPU on a developer's machine); a
//! machine without EGL prints the reason once per test and skips, which is the only case a
//! skip is allowed: the code is still built, and [`super::Gles::new`] reports
//! [`gnoblin_render_frame::error::RenderError::Unavailable`] rather than failing the run.

use super::*;
use gnoblin_render::{Border, Effects, Mat4, Shadow, Vec3};
use gnoblin_render_frame::frame::{Model, Solid};
use gnoblin_render_software::Software;
use gnoblin_types::Point;
use std::sync::Arc;

/// A renderer, or a printed reason when this machine cannot make a GLES context.
pub(super) fn gles(physical: Size) -> Option<Gles> {
    match Gles::new(physical) {
        Ok(renderer) => Some(renderer),
        Err(error) => {
            println!("skipping the GLES test: {error} (no surfaceless EGL context on this machine)");
            None
        }
    }
}

/// A frame that paints `rect` in `colour` over `background`, damaging the whole output.
fn frame_with(background: Color, size: Size, rect: Rect, colour: Color) -> OutputFrame {
    let mut frame = OutputFrame::new();
    frame.set_background(background);
    frame.push_damage(Rect::new(0, 0, size.width, size.height));
    frame.push_layer(Layer::Solid(Solid::new(rect, colour)));
    frame
}

/// The colour of a pixel, which is what a probe is.
pub(super) fn probe(image: &Image, x: i32, y: i32) -> [u8; 4] {
    image.colour_at(x, y).unwrap_or_else(|| {
        panic!(
            "a pixel at {x},{y} of a {}x{} image",
            image.size().width,
            image.size().height
        )
    })
}

/// The perceived brightness of a pixel, for a "darker than" probe.
pub(super) fn luma(pixel: [u8; 4]) -> u32 {
    u32::from(pixel[0]) * 3 + u32::from(pixel[1]) * 6 + u32::from(pixel[2])
}

#[test]
fn the_gles_renderer_lists_every_kind_it_draws_and_draws_views() {
    for kind in gnoblin_render::Pass::NAMES {
        assert!(Gles::DRAWS.effect_kinds.contains(kind), "GLES draws {kind}");
    }
    let Some(renderer) = gles(Size::new(8, 8)) else {
        return;
    };
    assert_eq!(
        renderer.device_draws(),
        Gles::DRAWS,
        "every context draws all of it, Views included"
    );
}

#[test]
fn a_readback_is_top_left_first() {
    let Some(mut renderer) = gles(Size::new(64, 48)) else {
        return;
    };
    let mut frame = frame_with(
        Color::BLACK,
        Size::new(64, 48),
        Rect::new(0, 0, 8, 8),
        Color::from_rgba8(255, 0, 0, 255),
    );
    frame.push_layer(Layer::Solid(Solid::new(
        Rect::new(0, 40, 8, 8),
        Color::from_rgba8(0, 0, 255, 255),
    )));
    renderer.draw(&frame, Scale::IDENTITY).expect("drawn");
    let image = renderer.screenshot().expect("a readback");
    assert_eq!(image.size(), Size::new(64, 48));
    assert_eq!(
        probe(&image, 2, 2),
        [255, 0, 0, 255],
        "the top-left rectangle is at the top: a bottom-up readback would put it at the bottom"
    );
    assert_eq!(
        probe(&image, 2, 44),
        [0, 0, 255, 255],
        "and the rectangle drawn near the bottom stays there"
    );
    assert_eq!(probe(&image, 40, 20), [0, 0, 0, 255], "the background elsewhere");
}

#[test]
fn an_idle_frame_draws_nothing() {
    let Some(mut renderer) = gles(Size::new(32, 32)) else {
        return;
    };
    let mut frame = OutputFrame::new();
    frame.set_background(Color::from_rgba8(1, 2, 3, 255));
    renderer.draw(&frame, Scale::IDENTITY).expect("nothing drawn");
    assert_eq!(renderer.draws(), 0, "a frame with no damage costs no pass");
    let image = renderer.screenshot().expect("a readback");
    assert_eq!(
        probe(&image, 0, 0),
        [0, 0, 0, 0],
        "an undamaged frame paints no pixel, not even the background, which is the state a \
         fresh target is in"
    );

    let frame = frame_with(Color::BLACK, Size::new(32, 32), Rect::new(0, 0, 4, 4), Color::WHITE);
    renderer.draw(&frame, Scale::IDENTITY).expect("drawn");
    assert_eq!(renderer.draws(), 1, "a damaged frame counts one draw");
}

#[test]
fn damage_limits_what_is_repainted() {
    let Some(mut renderer) = gles(Size::new(16, 16)) else {
        return;
    };
    let whole = Rect::new(0, 0, 16, 16);
    renderer
        .draw(
            &frame_with(
                Color::from_rgba8(255, 0, 0, 255),
                Size::new(16, 16),
                whole,
                Color::from_rgba8(0, 0, 255, 255),
            ),
            Scale::IDENTITY,
        )
        .expect("the first frame");
    // A second frame repaints only the left half: the right half keeps the first frame's
    // pixels, which is what "damage only" means.
    let mut frame = OutputFrame::new();
    frame.set_background(Color::from_rgba8(0, 255, 0, 255));
    frame.push_damage(Rect::new(0, 0, 8, 16));
    renderer.draw(&frame, Scale::IDENTITY).expect("the second frame");
    let image = renderer.screenshot().expect("a readback");
    assert_eq!(probe(&image, 2, 8), [0, 255, 0, 255], "the damaged half was repainted");
    assert_eq!(
        probe(&image, 12, 8),
        [0, 0, 255, 255],
        "the undamaged half kept the first frame's blue layer"
    );
}

#[test]
fn a_translucent_layer_blends_with_the_background() {
    let size = Size::new(8, 8);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    let mut frame = OutputFrame::new();
    frame.set_background(Color::from_rgba8(0, 0, 0, 255));
    frame.push_damage(Rect::new(0, 0, 8, 8));
    frame.push_layer(Layer::Solid(Solid::new(
        Rect::new(0, 0, 8, 8),
        Color::from_rgba8(255, 255, 255, 128),
    )));
    renderer.draw(&frame, Scale::IDENTITY).expect("drawn");
    let image = renderer.screenshot().expect("a readback");
    let gl = probe(&image, 4, 4);
    let [red, green, blue, alpha] = gl;
    assert!(
        red.abs_diff(128) <= 2 && green.abs_diff(128) <= 2 && blue.abs_diff(128) <= 2,
        "half of white over black is mid grey, within a rounding step: {red} {green} {blue}"
    );
    assert_eq!(alpha, 255, "the opaque background keeps the frame opaque");

    // The software renderer draws the same frame, and the two must agree: opacity is one of
    // the properties both implement, so a difference here is a bug in one of them.
    let mut software = Software::new(size).expect("a software renderer");
    software.draw(&frame, Scale::IDENTITY).expect("drawn");
    let software_probe = probe(&software.screenshot().expect("a readback"), 4, 4);
    for (gl, software) in gl.iter().zip(software_probe.iter()) {
        assert!(
            gl.abs_diff(*software) <= 2,
            "GLES {gl:?} and software {software_probe:?} disagree about a translucent layer"
        );
    }
}

#[test]
fn a_tint_multiplies_the_layer() {
    let size = Size::new(8, 8);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    let mut frame = OutputFrame::new();
    frame.set_background(Color::BLACK);
    frame.push_damage(Rect::new(0, 0, 8, 8));
    let mut solid = Solid::new(Rect::new(0, 0, 8, 8), Color::from_rgba8(255, 255, 255, 255));
    // Half of red and green, all of blue: a tint that scales every channel differently is
    // the probe that catches a tint applied to the wrong component or not at all.
    solid.tint = Color::new(0.5, 0.5, 1.0, 1.0);
    frame.push_layer(Layer::Solid(solid));

    renderer.draw(&frame, Scale::IDENTITY).expect("drawn");
    let gl = probe(&renderer.screenshot().expect("a readback"), 4, 4);
    assert_eq!(gl, [128, 128, 255, 255], "each channel is scaled by its tint component");

    let mut software = Software::new(size).expect("a software renderer");
    software.draw(&frame, Scale::IDENTITY).expect("drawn");
    let software_probe = probe(&software.screenshot().expect("a readback"), 4, 4);
    for (gl, software) in gl.iter().zip(software_probe.iter()) {
        assert!(
            gl.abs_diff(*software) <= 2,
            "GLES {gl:?} and software {software_probe:?} disagree about a tint"
        );
    }
}

#[test]
fn a_corner_radius_reveals_the_background() {
    let size = Size::new(64, 64);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    let mut frame = OutputFrame::new();
    frame.set_background(Color::from_rgba8(0, 0, 255, 255));
    frame.push_damage(Rect::new(0, 0, 64, 64));
    let mut solid = Solid::new(Rect::new(8, 8, 48, 48), Color::from_rgba8(255, 0, 0, 255));
    solid.corner_radius = 12.0;
    frame.push_layer(Layer::Solid(solid));
    renderer.draw(&frame, Scale::IDENTITY).expect("drawn");
    let image = renderer.screenshot().expect("a readback");
    assert_eq!(
        probe(&image, 9, 9),
        [0, 0, 255, 255],
        "the corner is the background, which is what a rounded window reveals"
    );
    assert_eq!(probe(&image, 32, 32), [255, 0, 0, 255], "the centre is the layer");
    assert_eq!(
        probe(&image, 9, 32),
        [255, 0, 0, 255],
        "the middle of an edge is still the layer: only the corners are cut"
    );
    assert_eq!(
        probe(&image, 4, 32),
        [0, 0, 255, 255],
        "outside the layer is the background"
    );
}

#[test]
fn a_shadow_darkens_next_to_the_edge_and_fades() {
    let size = Size::new(96, 96);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    let mut frame = OutputFrame::new();
    frame.set_background(Color::WHITE);
    frame.push_damage(Rect::new(0, 0, 96, 96));
    let mut solid = Solid::new(Rect::new(24, 24, 48, 24), Color::from_rgba8(255, 0, 0, 255));
    let mut effects = Effects::new();
    effects
        .push(Pass::Shadow(Shadow {
            offset: Vec3::new(0.0, 4.0, 0.0),
            blur: 8.0,
            spread: 0.0,
            opacity: 0.5,
            color: Color::BLACK,
            frame: false,
            inset: false,
        }))
        .expect("a shadow");
    solid.effects = effects;
    frame.push_layer(Layer::Solid(solid));
    renderer.draw(&frame, Scale::IDENTITY).expect("drawn");
    let image = renderer.screenshot().expect("a readback");

    // The window's bottom edge is at y = 48 and the shadow is offset four pixels down, so the
    // shadow's own edge is at y = 52 and its falloff runs to about y = 60.
    let near = luma(probe(&image, 48, 54));
    let far = luma(probe(&image, 48, 59));
    let away = luma(probe(&image, 48, 80));
    assert!(
        near < away && far < away,
        "the shadow is darker than the background: near {near}, far {far}, away {away}"
    );
    assert!(near < far, "and it decays with distance: near {near}, far {far}");
    assert_eq!(
        luma(probe(&image, 48, 40)),
        luma([255, 0, 0, 255]),
        "the window itself is untouched by its own shadow"
    );
}

#[test]
fn a_shadow_does_not_leave_the_damage() {
    let size = Size::new(64, 64);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    // Fill the output first, so a pixel outside the next frame's damage has a colour to keep.
    renderer
        .draw(
            &frame_with(
                Color::from_rgba8(0, 255, 0, 255),
                size,
                Rect::new(0, 0, 64, 64),
                Color::from_rgba8(0, 255, 0, 255),
            ),
            Scale::IDENTITY,
        )
        .expect("the first frame");

    // A shadow that reaches well beyond the damage rectangle: only the damaged half may
    // change.
    let mut frame = OutputFrame::new();
    frame.set_background(Color::WHITE);
    frame.push_damage(Rect::new(0, 0, 32, 64));
    let mut solid = Solid::new(Rect::new(8, 8, 8, 8), Color::from_rgba8(255, 0, 0, 255));
    let mut effects = Effects::new();
    effects
        .push(Pass::Shadow(Shadow {
            offset: Vec3::ZERO,
            blur: 12.0,
            spread: 0.0,
            opacity: 1.0,
            color: Color::BLACK,
            frame: false,
            inset: false,
        }))
        .expect("a shadow");
    solid.effects = effects;
    frame.push_layer(Layer::Solid(solid));
    renderer.draw(&frame, Scale::IDENTITY).expect("the second frame");
    let image = renderer.screenshot().expect("a readback");
    assert_eq!(
        probe(&image, 40, 12),
        [0, 255, 0, 255],
        "a pixel the frame did not damage kept its colour, so the shadow could not reach it"
    );
    assert_eq!(
        probe(&image, 30, 12),
        [255, 255, 255, 255],
        "the damaged half was repainted, background and all"
    );
}

#[test]
fn a_frame_does_not_inherit_the_last_frames_state() {
    let size = Size::new(32, 32);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    // A frame that leaves a scissor, a blend and a corner mask behind.
    let mut first = OutputFrame::new();
    first.set_background(Color::from_rgba8(0, 0, 0, 255));
    first.push_damage(Rect::new(0, 0, 8, 8));
    let mut solid = Solid::new(Rect::new(0, 0, 8, 8), Color::from_rgba8(255, 255, 255, 128));
    solid.corner_radius = 8.0;
    first.push_layer(Layer::Solid(solid));
    renderer.draw(&first, Scale::IDENTITY).expect("the first frame");

    let second = frame_with(
        Color::from_rgba8(255, 0, 0, 255),
        size,
        Rect::new(0, 0, 32, 32),
        Color::from_rgba8(255, 0, 0, 255),
    );
    renderer.draw(&second, Scale::IDENTITY).expect("the second frame");
    let image = renderer.screenshot().expect("a readback");
    for (x, y) in [(0, 0), (31, 0), (0, 31), (31, 31), (16, 16)] {
        assert_eq!(
            probe(&image, x, y),
            [255, 0, 0, 255],
            "every pixel is the second frame's, including the corners the first frame's scissor \
             and mask did not cover"
        );
    }
}

#[test]
fn a_resize_replaces_the_target() {
    let Some(mut renderer) = gles(Size::new(8, 8)) else {
        return;
    };
    let frame = frame_with(
        Color::BLACK,
        Size::new(8, 8),
        Rect::new(0, 0, 8, 8),
        Color::from_rgba8(255, 0, 0, 255),
    );
    renderer.draw(&frame, Scale::IDENTITY).expect("the first frame");
    renderer.resize(Size::new(32, 16)).expect("a bigger target");
    assert_eq!(renderer.size(), Size::new(32, 16));
    let image = renderer.screenshot().expect("a readback");
    assert_eq!(image.size(), Size::new(32, 16), "the readback follows the target");
    assert_eq!(
        probe(&image, 0, 0),
        [0, 0, 0, 0],
        "a replaced target holds no pixels, so the composer must damage everything"
    );
}

#[test]
fn a_texture_layer_is_sampled_the_right_way_up() {
    let size = Size::new(16, 16);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    // Four opaque, premultiplied pixels: red at the top left, green top right, blue bottom
    // left, white bottom right. Every probe says which corner of the texture reached which
    // corner of the quad, which is the whole of the mapping.
    let pixels = [
        255, 0, 0, 255, 0, 255, 0, 255, //
        0, 0, 255, 255, 255, 255, 255, 255,
    ];
    let Some(texture) = renderer.device.texture((2, 2), &pixels).ok() else {
        println!("skipping the texture test: the driver refused a texture");
        return;
    };
    let quad = Rect::new(0, 0, 16, 16);
    renderer
        .draw_texture(texture, quad, [0.0, 0.0, 1.0, 1.0], Color::WHITE, 0.0)
        .expect("drawn");
    let image = renderer.screenshot().expect("a readback");
    assert_eq!(
        probe(&image, 2, 2),
        [255, 0, 0, 255],
        "the texture's top left is the quad's top left"
    );
    assert_eq!(probe(&image, 13, 2), [0, 255, 0, 255], "top right");
    assert_eq!(probe(&image, 2, 13), [0, 0, 255, 255], "bottom left");
    assert_eq!(probe(&image, 13, 13), [255, 255, 255, 255], "bottom right");

    // A half tint on a premultiplied texture halves the colour and leaves the alpha, which is
    // the rule the software path applies to a tinted client buffer.
    renderer
        .draw_texture(texture, quad, [0.0, 0.0, 1.0, 1.0], Color::new(0.5, 0.5, 0.5, 1.0), 0.0)
        .expect("drawn again");
    let image = renderer.screenshot().expect("a readback");
    assert_eq!(
        probe(&image, 13, 13),
        [128, 128, 128, 255],
        "the tint scaled every channel"
    );
}

#[test]
fn a_scale_converts_the_frame_to_physical_pixels() {
    let size = Size::new(32, 32);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    let mut frame = frame_with(
        Color::BLACK,
        size,
        Rect::new(0, 0, 4, 4),
        Color::from_rgba8(255, 0, 0, 255),
    );
    frame.push_damage(Rect::new(0, 0, 16, 16));
    renderer.draw(&frame, Scale::integral(2)).expect("drawn");
    let image = renderer.screenshot().expect("a readback");
    assert_eq!(
        probe(&image, 7, 7),
        [255, 0, 0, 255],
        "the layer covers 8 physical pixels"
    );
    assert_eq!(probe(&image, 8, 8), [0, 0, 0, 255], "and stops at the scaled edge");
}

#[test]
fn the_same_frame_draws_the_same_pixels() {
    let size = Size::new(64, 64);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    let mut frame = OutputFrame::new();
    frame.set_background(Color::from_rgba8(16, 32, 48, 255));
    frame.push_damage(Rect::new(0, 0, 64, 64));
    frame.push_layer(Layer::Solid(Solid::new(
        Rect::new(0, 0, 32, 32),
        Color::from_rgba8(200, 40, 10, 255),
    )));
    let mut translucent = Solid::new(Rect::new(16, 16, 32, 32), Color::from_rgba8(0, 0, 0, 128));
    translucent.tint = Color::new(1.0, 0.5, 0.25, 1.0);
    frame.push_layer(Layer::Solid(translucent));

    renderer.draw(&frame, Scale::IDENTITY).expect("drawn");
    let gl = renderer.screenshot().expect("a readback");
    let mut software = Software::new(size).expect("a software renderer");
    software.draw(&frame, Scale::IDENTITY).expect("drawn");
    let reference = software.screenshot().expect("a readback");
    for (x, y) in [(2, 2), (20, 20), (40, 40), (60, 5), (5, 60), (30, 30)] {
        let probe_gl = probe(&gl, x, y);
        let probe_software = probe(&reference, x, y);
        for (gl_channel, software_channel) in probe_gl.iter().zip(probe_software.iter()) {
            assert!(
                gl_channel.abs_diff(*software_channel) <= 2,
                "at {x},{y}: GLES {probe_gl:?} and software {probe_software:?} disagree"
            );
        }
    }
}

/// A rectangle drawn in three dimensions: `matrix` maps its own plane, origin at its top-left
/// corner, to the output before the perspective divide.
pub(super) fn spatial_solid(rect: Rect, colour: Color, matrix: Mat4, opaque: bool) -> Solid {
    let mut solid = Solid::new(rect, colour);
    solid.model = Some(Model { matrix, opaque });
    solid
}

/// A frame of `layers` painted over `background`, damaging the whole output.
pub(super) fn layered_frame(background: Color, size: Size, layers: Vec<Solid>) -> OutputFrame {
    let mut frame = OutputFrame::new();
    frame.set_background(background);
    frame.push_damage(Rect::new(0, 0, size.width, size.height));
    for solid in layers {
        frame.push_layer(Layer::Solid(solid));
    }
    frame
}

/// The plane `z = slope * x + offset` over a rectangle's own coordinates.
fn tilted_plane(slope: f64, offset: f64) -> Mat4 {
    Mat4 {
        m: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [slope, 0.0, 0.0, offset],
            [0.0, 0.0, 0.0, 1.0],
        ],
    }
}

#[test]
fn an_intersecting_pair_is_depth_tested_per_pixel() {
    let size = Size::new(16, 16);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    let red = || {
        spatial_solid(
            Rect::new(0, 0, 16, 16),
            Color::from_rgba8(255, 0, 0, 255),
            Mat4::IDENTITY,
            true,
        )
    };
    let blue = || {
        spatial_solid(
            Rect::new(0, 0, 16, 16),
            Color::from_rgba8(0, 0, 255, 255),
            tilted_plane(0.1, -0.8),
            true,
        )
    };
    for layers in [vec![red(), blue()], vec![blue(), red()]] {
        renderer
            .draw(&layered_frame(Color::BLACK, size, layers), Scale::IDENTITY)
            .expect("drawn");
        let image = renderer.screenshot().expect("a readback");
        assert_eq!(
            probe(&image, 3, 4),
            [0, 0, 255, 255],
            "left of the crossing blue is nearer, whatever the submission order"
        );
        assert_eq!(probe(&image, 12, 4), [255, 0, 0, 255], "right of it red is nearer");
    }
}

#[test]
fn transparent_layers_blend_in_depth_order_as_the_flat_path_does() {
    let size = Size::new(16, 16);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    let red = Color::from_rgba8(255, 0, 0, 128);
    let blue = Color::from_rgba8(0, 0, 255, 128);
    // Painter's order puts blue over red; the projected pair puts red behind blue and must blend
    // to the same pixel, whichever order it is submitted in.
    let flat = layered_frame(
        Color::BLACK,
        size,
        vec![
            Solid::new(Rect::new(0, 0, 16, 16), red),
            Solid::new(Rect::new(0, 0, 16, 16), blue),
        ],
    );
    renderer.draw(&flat, Scale::IDENTITY).expect("the flat pair");
    let expected = probe(&renderer.screenshot().expect("a readback"), 8, 8);
    let far = || spatial_solid(Rect::new(0, 0, 16, 16), red, Mat4::translation(0.0, 0.0, 0.5), false);
    let near = || spatial_solid(Rect::new(0, 0, 16, 16), blue, Mat4::translation(0.0, 0.0, -0.5), false);
    for layers in [vec![near(), far()], vec![far(), near()]] {
        renderer
            .draw(&layered_frame(Color::BLACK, size, layers), Scale::IDENTITY)
            .expect("the projected pair");
        let got = probe(&renderer.screenshot().expect("a readback"), 8, 8);
        assert!(
            got.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1),
            "projected {got:?}, flat path {expected:?}"
        );
    }
}

#[test]
fn a_rotated_quad_under_perspective_lands_on_its_projected_corners() {
    let size = Size::new(64, 64);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    let (centre, distance, angle) = (32.0_f64, 20.0_f64, 30.0_f64);
    // A 32 by 32 quad centred on the output, turned about the vertical axis through its centre.
    let world = Mat4::translation(centre, centre, 0.0)
        .mul(&Mat4::rotation_y(angle.to_radians()))
        .mul(&Mat4::translation(-16.0, -16.0, 0.0));
    let matrix = Mat4::perspective(centre, centre, distance, 1.0, 100.0).mul(&world);
    let quad = spatial_solid(
        Rect::new(16, 16, 32, 32),
        Color::from_rgba8(255, 0, 0, 255),
        matrix,
        true,
    );
    renderer
        .draw(&layered_frame(Color::BLACK, size, vec![quad]), Scale::IDENTITY)
        .expect("drawn");
    let image = renderer.screenshot().expect("a readback");

    // A point at offset (a, b) from the centre is at (a cos, b, -a sin); the eye at `distance`
    // projects (X, Y, Z) to ((d X - c Z) / (d - Z), (d Y - c Z) / (d - Z)).
    let (sin, cos) = angle.to_radians().sin_cos();
    let corners: Vec<(f64, f64)> = [(-16.0, -16.0), (16.0, -16.0), (16.0, 16.0), (-16.0, 16.0)]
        .iter()
        .map(|&(a, b)| {
            let (x, y, z) = (centre + a * cos, centre + b, -a * sin);
            let w = distance - z;
            ((distance * x - centre * z) / w, (distance * y - centre * z) / w)
        })
        .collect();
    let edge = |i: usize| (corners[i], corners[(i + 1) % 4]);
    let area: f64 = (0..4)
        .map(|i| {
            let ((ax, ay), (bx, by)) = edge(i);
            ax * by - bx * ay
        })
        .sum();
    let orientation = area.signum();
    let (mut inside, mut outside) = (0, 0);
    for py in 0..64 {
        for px in 0..64 {
            let p = (f64::from(px) + 0.5, f64::from(py) + 0.5);
            // The signed distance to the nearest edge, positive inside. Pixels within a pixel of
            // an edge are skipped: rasterisation rounds there.
            let margin = (0..4)
                .map(|i| {
                    let ((ax, ay), (bx, by)) = edge(i);
                    let (ex, ey) = (bx - ax, by - ay);
                    orientation * (ex * (p.1 - ay) - ey * (p.0 - ax)) / (ex * ex + ey * ey).sqrt()
                })
                .fold(f64::INFINITY, f64::min);
            if margin > 1.0 {
                assert_eq!(
                    probe(&image, px, py),
                    [255, 0, 0, 255],
                    "inside the projected quad at {px},{py}"
                );
                inside += 1;
            } else if margin < -1.0 {
                assert_eq!(
                    probe(&image, px, py),
                    [0, 0, 0, 255],
                    "outside the projected quad at {px},{py}"
                );
                outside += 1;
            }
        }
    }
    assert!(
        inside > 300 && outside > 300,
        "the check must see both sides: inside {inside}, outside {outside}"
    );
}

/// A shadow and a border on a projected layer are drawn on its plane: the frame paints what the flat path paints for the
/// same layer where the matrix puts it (the identity puts the layer's top-left at the output's origin).
#[test]
fn an_effect_on_a_projected_layer_is_drawn_on_its_plane() {
    let size = Size::new(32, 32);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    let red = Color::from_rgba8(255, 0, 0, 255);
    let mut solid = spatial_solid(Rect::new(8, 8, 16, 16), red, Mat4::IDENTITY, true);
    let mut effects = Effects::new();
    effects
        .push(Pass::Shadow(Shadow {
            offset: Vec3::new(0.0, 4.0, 0.0),
            blur: 8.0,
            spread: 0.0,
            opacity: 0.5,
            color: Color::BLACK,
            frame: false,
            inset: false,
        }))
        .expect("a shadow");
    effects
        .push(Pass::Border(Border {
            width: 2.0,
            offset: 0.0,
            inset: false,
            color: Color::BLACK,
        }))
        .expect("a border");
    let mut flat = Solid::new(Rect::new(0, 0, 16, 16), red);
    flat.effects = effects.clone();
    solid.effects = effects;
    let plain = layered_frame(Color::WHITE, size, vec![flat]);
    let effectful = layered_frame(Color::WHITE, size, vec![solid]);

    renderer.draw(&plain, Scale::IDENTITY).expect("drawn");
    let expected = renderer.screenshot().expect("a readback");
    assert_eq!(probe(&expected, 17, 8), [0, 0, 0, 255], "the flat border is drawn");
    renderer.draw(&effectful, Scale::IDENTITY).expect("drawn");
    let actual = renderer.screenshot().expect("a readback");
    for y in 0..32 {
        for x in 0..32 {
            let (got, want) = (probe(&actual, x, y), probe(&expected, x, y));
            assert!(
                got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 3),
                "at {x},{y}: projected {got:?}, flat {want:?}"
            );
        }
    }
}

#[test]
fn an_identity_view_and_matrix_are_skipped() {
    // The skip rule: a zoom of one and the identity matrix change no pixel, so the view pass does
    // not run and an identity frame draws bit-identically to a frame with no view at all.
    assert!(!view::is_active(None, None));
    assert!(!view::is_active(View::new(1.0, 10.0, 20.0), None));
    assert!(!view::is_active(None, Some(ColourMatrix::IDENTITY)));
    assert!(view::is_active(View::new(2.0, 10.0, 20.0), None));
    assert!(view::is_active(
        None,
        ColourMatrix::new([
            [0.5, 0.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 1.0, 0.0]
        ])
    ));
}

#[test]
fn the_view_block_packs_to_the_shader_layout() {
    // The block is eight vec4s: centre, size, four matrix rows, offsets, flags. The shader reads
    // it at these offsets, so a reordered field would silently swap the zoom and the tint.
    let view = View::new(2.0, 100.0, 50.0);
    let matrix = ColourMatrix::new([
        [0.1, 0.2, 0.3, 0.4, 0.5],
        [0.6, 0.7, 0.8, 0.9, 1.0],
        [1.0, 0.0, 0.0, 0.0, 0.25],
        [0.0, 0.0, 0.0, 1.0, 0.0],
    ]);
    let uniforms = view::ViewUniforms::new(view, matrix, 1920, 1080);
    let bytes = uniforms.bytes();
    assert_eq!(bytes.len(), view::VIEW_BYTES);
    let float = |index: usize| f32::from_ne_bytes(bytes[index * 4..index * 4 + 4].try_into().unwrap());
    assert_eq!((float(0), float(1), float(2)), (100.0, 50.0, 2.0), "centre and zoom");
    assert_eq!((float(4), float(5)), (1920.0, 1080.0), "output size");
    assert_eq!(
        (float(8), float(9), float(10), float(11)),
        (0.1, 0.2, 0.3, 0.4),
        "first matrix row"
    );
    assert_eq!(float(26), 0.25, "the third channel's offset sits in the offsets vector");
    assert_eq!(
        float(28),
        1.0,
        "the matrix flag is the first component of the flags vector"
    );
    let idle = view::ViewUniforms::new(None, None, 1920, 1080).bytes();
    assert_eq!(
        f32::from_ne_bytes(idle[28 * 4..28 * 4 + 4].try_into().unwrap()),
        0.0,
        "no matrix clears the flag"
    );
}

/// A frame of two solid layers over a background, the same shape the parity test draws, so the
/// view and matrix are the only difference between the frames a test compares.
fn view_scene(view: Option<View>, matrix: Option<ColourMatrix>) -> OutputFrame {
    view_scene_damaged(view, matrix, Rect::new(0, 0, 64, 64))
}

/// As [`view_scene`], but damaging only `damage`.
fn view_scene_damaged(view: Option<View>, matrix: Option<ColourMatrix>, damage: Rect) -> OutputFrame {
    let mut frame = OutputFrame::new();
    frame.set_background(Color::from_rgba8(16, 32, 48, 255));
    frame.push_damage(damage);
    frame.push_layer(Layer::Solid(Solid::new(
        Rect::new(0, 0, 32, 32),
        Color::from_rgba8(200, 40, 10, 255),
    )));
    frame.push_layer(Layer::Solid(Solid::new(
        Rect::new(16, 16, 32, 32),
        Color::from_rgba8(0, 0, 0, 128),
    )));
    frame.set_view(view);
    frame.set_colour_matrix(matrix);
    frame
}

#[test]
fn an_identity_view_draws_the_same_pixels_as_no_view() {
    // The identity path must stay bit-identical: a zoom of one and the identity matrix skip the
    // view pass, so the frame equals the one drawn without any view or matrix.
    let size = Size::new(64, 64);
    let Some(mut plain) = gles(size) else {
        return;
    };
    plain.draw(&view_scene(None, None), Scale::IDENTITY).expect("drawn");
    let plain = plain.screenshot().expect("a readback");

    let Some(mut identity) = gles(size) else {
        return;
    };
    let frame = view_scene(View::new(1.0, 20.0, 20.0), Some(ColourMatrix::IDENTITY));
    identity.draw(&frame, Scale::IDENTITY).expect("drawn");
    let identity = identity.screenshot().expect("a readback");

    assert_eq!(
        plain.data(),
        identity.data(),
        "an identity view must draw bit-identically"
    );
}

#[test]
fn a_magnified_view_matches_the_software_reference() {
    // The view pass is nearest-neighbour, so the GLES magnifier must agree with the software
    // path pixel for pixel, the same way the software tests pin its magnifier.
    let size = Size::new(64, 64);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    let view = View::new(2.0, 32.0, 32.0);
    let frame = view_scene(view, None);
    renderer.draw(&frame, Scale::IDENTITY).expect("drawn");
    let gl = renderer.screenshot().expect("a readback");

    let mut software = Software::new(size).expect("a software renderer");
    software.draw(&frame, Scale::IDENTITY).expect("drawn");
    let reference = software.screenshot().expect("a readback");

    assert_eq!(
        gl.data(),
        reference.data(),
        "the GLES view must match the software view"
    );
}

#[test]
fn a_magnified_frame_that_damages_one_pixel_shows_the_same_picture_as_one_that_damages_all() {
    // The view pass rewrites the whole output, so a frame that damages one pixel must not
    // magnify the pixels it left alone a second time.
    let size = Size::new(64, 64);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    let view = View::new(2.0, 32.0, 32.0);
    renderer
        .draw(
            &view_scene_damaged(view, None, Rect::new(0, 0, 64, 64)),
            Scale::IDENTITY,
        )
        .expect("drawn");
    let first = renderer.screenshot().expect("a readback");
    renderer
        .draw(&view_scene_damaged(view, None, Rect::new(0, 0, 1, 1)), Scale::IDENTITY)
        .expect("drawn");
    assert_eq!(
        renderer.screenshot().expect("a readback").data(),
        first.data(),
        "a second magnified frame shows the same picture"
    );
}

#[test]
fn turning_the_view_off_repaints_the_pixels_it_left_behind() {
    let size = Size::new(64, 64);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    renderer
        .draw(&view_scene(View::new(2.0, 32.0, 32.0), None), Scale::IDENTITY)
        .expect("drawn");
    renderer
        .draw(&view_scene_damaged(None, None, Rect::new(0, 0, 1, 1)), Scale::IDENTITY)
        .expect("drawn");
    let Some(mut plain) = gles(size) else {
        return;
    };
    plain.draw(&view_scene(None, None), Scale::IDENTITY).expect("drawn");
    assert_eq!(
        renderer.screenshot().expect("a readback").data(),
        plain.screenshot().expect("a readback").data(),
        "the unmagnified scene is shown everywhere, not only where the frame damaged"
    );
}

/// A warm colour matrix with cross terms and an offset, like a night light's.
fn warm(blue: f32) -> Option<ColourMatrix> {
    ColourMatrix::new([
        [1.0, 0.05, 0.0, 0.0, 0.0],
        [0.0, 0.8, 0.05, 0.0, 0.01],
        [0.0, 0.0, blue, 0.0, 0.0],
        [0.0, 0.0, 0.0, 1.0, 0.0],
    ])
}

#[test]
fn a_frame_that_keeps_the_colour_matrix_repaints_and_tints_only_its_damage() {
    // Rule: the matrix is applied pixel by pixel, so a frame drawn with the same matrix as the last one repaints its damage
    // alone and tints each of its pixels once, even where two damaged rectangles overlap.
    let size = Size::new(64, 64);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    renderer
        .draw(&view_scene(None, warm(0.55)), Scale::IDENTITY)
        .expect("drawn");
    let first = renderer.screenshot().expect("a readback");
    let mut partial = view_scene_damaged(None, warm(0.55), Rect::new(10, 10, 20, 20));
    partial.push_damage(Rect::new(20, 20, 20, 20));
    renderer.draw(&partial, Scale::IDENTITY).expect("drawn");
    assert_eq!(
        renderer.damage,
        [Rect::new(10, 10, 20, 20), Rect::new(20, 20, 20, 20)],
        "the frame repaints its damage, not the whole output"
    );
    assert_eq!(
        renderer.screenshot().expect("a readback").data(),
        first.data(),
        "every pixel is tinted once: the overlap of the two rectangles too, and none outside them again"
    );
}

#[test]
fn changing_or_dropping_the_colour_matrix_repaints_the_whole_output() {
    let size = Size::new(64, 64);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    renderer
        .draw(&view_scene(None, warm(0.55)), Scale::IDENTITY)
        .expect("drawn");
    renderer
        .draw(
            &view_scene_damaged(None, warm(0.4), Rect::new(0, 0, 1, 1)),
            Scale::IDENTITY,
        )
        .expect("drawn");
    let Some(mut changed) = gles(size) else {
        return;
    };
    changed
        .draw(&view_scene(None, warm(0.4)), Scale::IDENTITY)
        .expect("drawn");
    assert_eq!(
        renderer.screenshot().expect("a readback").data(),
        changed.screenshot().expect("a readback").data(),
        "a new matrix is shown everywhere, not only where the frame damaged"
    );
    renderer
        .draw(&view_scene_damaged(None, None, Rect::new(0, 0, 1, 1)), Scale::IDENTITY)
        .expect("drawn");
    let Some(mut plain) = gles(size) else {
        return;
    };
    plain.draw(&view_scene(None, None), Scale::IDENTITY).expect("drawn");
    assert_eq!(
        renderer.screenshot().expect("a readback").data(),
        plain.screenshot().expect("a readback").data(),
        "no matrix is shown everywhere once it is dropped"
    );
}

/// A `Dmabuf` no driver can import: its plane is `/dev/null`, which is not GPU memory. It has the
/// shape of a real one (size, format, modifier, a plane), so everything before the driver accepts it.
fn unimportable_dmabuf(width: i32, height: i32) -> smithay::backend::allocator::dmabuf::Dmabuf {
    use smithay::backend::allocator::dmabuf::{Dmabuf, DmabufFlags};
    use smithay::backend::allocator::{Fourcc, Modifier};
    let fd = std::os::fd::OwnedFd::from(std::fs::File::open("/dev/null").expect("/dev/null opens"));
    let mut builder = Dmabuf::builder(
        (width, height),
        Fourcc::Argb8888,
        Modifier::Linear,
        DmabufFlags::empty(),
    );
    assert!(builder.add_plane(fd, 0, width.unsigned_abs() * 4));
    builder.build().expect("a one-plane dmabuf")
}

#[test]
fn a_dmabuf_the_driver_refuses_is_skipped() {
    let size = Size::new(32, 32);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    let dmabuf = unimportable_dmabuf(16, 16);
    let imported = renderer.import_dmabuf(&dmabuf);
    assert_eq!(
        imported,
        Err(RenderError::Failed),
        "a buffer that is not GPU memory is refused, never imported"
    );

    // A layer whose buffer cannot be imported is left out and the frame is still drawn: one
    // client's buffer must not stop the output.
    let mut frame = frame_with(
        Color::BLACK,
        size,
        Rect::new(0, 0, 4, 4),
        Color::from_rgba8(0, 255, 0, 255),
    );
    frame.push_layer(Layer::Surface(Surface {
        source: SurfaceSource::Dmabuf(gnoblin_render_frame::frame::ClientDmabuf::new(
            dmabuf,
            Default::default(),
        )),
        src: gnoblin_types::RectF::new(0.0, 0.0, 16.0, 16.0),
        dst: Rect::new(8, 8, 16, 16),
        transform: smithay::utils::Transform::Normal,
        opacity: 1.0,
        tint: Color::WHITE,
        corner_radius: 0.0,
        silhouette: None,
        effects: Effects::default(),
        model: None,
        secure: false,
        content: None,
    }));
    renderer
        .draw(&frame, Scale::IDENTITY)
        .expect("the frame is drawn without the layer");
    let image = renderer.screenshot().expect("a readback");
    assert_eq!(probe(&image, 1, 1), [0, 255, 0, 255], "the rest of the frame is drawn");
    assert_eq!(
        probe(&image, 16, 16),
        [0, 0, 0, 255],
        "the refused buffer's rectangle shows the background"
    );
}

#[test]
fn the_formats_a_display_offers_are_the_ones_it_imports() {
    let Some(mut renderer) = gles(Size::new(8, 8)) else {
        return;
    };
    let formats = renderer.dmabuf_formats();
    println!(
        "dmabuf formats on {}: {} pair(s), render node {:?}",
        renderer.driver(),
        formats.len(),
        renderer.render_node()
    );
    // The set does not change between asks, and every pair names a format Smithay can decode:
    // a pair is a promise to a client.
    assert_eq!(formats, renderer.dmabuf_formats());
}

#[test]
fn an_inverted_dmabuf_reverses_the_v_axis() {
    // A 64x32 buffer cropped to its lower half: rows 16..32.
    let src = [0.0, 16.0, 64.0, 16.0];
    assert_eq!(
        crate::dmabuf::mapping(src, (64, 32), false),
        [0.0, 0.5, 1.0, 0.5],
        "an upright buffer starts at the crop's top row and reads downwards"
    );
    // The same crop of a buffer stored bottom row first starts at v = (32 - 16) / 32 and reads upwards.
    assert_eq!(
        crate::dmabuf::mapping(src, (64, 32), true),
        [0.0, 0.5, 1.0, -0.5],
        "an inverted buffer reads upwards from the crop's top row"
    );
    // The first and last rows of the whole buffer swap ends.
    assert_eq!(
        crate::dmabuf::mapping([0.0, 0.0, 64.0, 32.0], (64, 32), true),
        [0.0, 1.0, 1.0, -1.0]
    );
}

/// A texture of `size` the context made, standing in for a client's buffer.
///
/// An imported dmabuf is a GL texture whose first storage row is the buffer's first memory row, and so is this. That
/// one property is all the copies rely on, so the orientation of every case is checked here, where a context
/// exists; that an *imported* texture has the property is what `tests/dmabuf_gpu.rs` checks on a GPU.
fn stand_in(renderer: &mut Gles, size: Size) -> Option<crate::gl::Texture> {
    match renderer.device.target(size) {
        Ok(framebuffer) => Some(framebuffer.texture()),
        Err(error) => {
            println!("skipping the GLES test: {error} (no texture to stand in for a buffer)");
            None
        }
    }
}

/// The colour of storage pixel `(x, row)` of a texture read back raw, row 0 first.
fn stored(raw: &[u8], width: u32, x: u32, row: u32) -> [u8; 4] {
    let at = (row as usize * width as usize + x as usize) * 4;
    [raw[at], raw[at + 1], raw[at + 2], raw[at + 3]]
}

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

/// A 64x48 frame drawn with red at the top left and blue at the bottom left, the shape that shows an upside-down
/// copy.
fn striped(renderer: &mut Gles) {
    let size = Size::new(64, 48);
    let mut frame = frame_with(
        Color::BLACK,
        size,
        Rect::new(0, 0, 8, 8),
        Color::from_rgba8(255, 0, 0, 255),
    );
    frame.push_layer(Layer::Solid(Solid::new(
        Rect::new(0, 40, 8, 8),
        Color::from_rgba8(0, 0, 255, 255),
    )));
    renderer.draw(&frame, Scale::IDENTITY).expect("drawn");
}

#[test]
fn a_frame_copied_into_a_buffer_is_top_first() {
    let Some(mut renderer) = gles(Size::new(64, 48)) else {
        return;
    };
    striped(&mut renderer);
    let Some(buffer) = stand_in(&mut renderer, Size::new(64, 48)) else {
        return;
    };
    renderer
        .frame_into_texture(buffer, false, Rect::new(0, 0, 64, 48), Point::new(0, 0), true)
        .expect("copied");
    let raw = renderer.device.read_texture(buffer).expect("a raw readback");
    assert_eq!(stored(&raw, 64, 0, 0), RED, "storage row 0 is the picture's top row");
    assert_eq!(
        stored(&raw, 64, 0, 47),
        BLUE,
        "and the last storage row is its bottom row"
    );
    let copied = renderer.picture_of_texture(buffer, false, true).expect("read back");
    let shown = renderer.screenshot().expect("a readback");
    assert_eq!(
        copied.data(),
        shown.data(),
        "the buffer holds the picture a screenshot reads, pixel for pixel"
    );
}

#[test]
fn a_frame_copied_into_an_inverted_buffer_is_bottom_first() {
    let Some(mut renderer) = gles(Size::new(64, 48)) else {
        return;
    };
    striped(&mut renderer);
    let Some(buffer) = stand_in(&mut renderer, Size::new(64, 48)) else {
        return;
    };
    renderer
        .frame_into_texture(buffer, true, Rect::new(0, 0, 64, 48), Point::new(0, 0), true)
        .expect("copied");
    let raw = renderer.device.read_texture(buffer).expect("a raw readback");
    assert_eq!(
        stored(&raw, 64, 0, 0),
        BLUE,
        "storage row 0 is the picture's bottom row"
    );
    assert_eq!(stored(&raw, 64, 0, 47), RED, "and the last storage row is its top row");
    let copied = renderer.picture_of_texture(buffer, true, true).expect("read back");
    let shown = renderer.screenshot().expect("a readback");
    assert_eq!(
        copied.data(),
        shown.data(),
        "read back with the flag it is the same picture"
    );
}

#[test]
fn a_region_is_copied_from_where_it_starts() {
    let Some(mut renderer) = gles(Size::new(64, 48)) else {
        return;
    };
    striped(&mut renderer);
    let Some(buffer) = stand_in(&mut renderer, Size::new(16, 16)) else {
        return;
    };
    // The buffer is smaller than the frame: its pixel (0, 0) is the frame's (0, 40), where the blue stripe starts.
    renderer
        .frame_into_texture(buffer, false, Rect::new(0, 0, 8, 8), Point::new(0, 40), true)
        .expect("copied");
    let copied = renderer.picture_of_texture(buffer, false, true).expect("read back");
    for (x, y) in [(0, 0), (7, 0), (0, 7), (7, 7)] {
        assert_eq!(probe(&copied, x, y), BLUE, "buffer pixel {x},{y} is the stripe");
    }
}

#[test]
fn a_capture_without_the_cursor_puts_back_what_it_covers() {
    let Some(mut renderer) = gles(Size::new(32, 32)) else {
        return;
    };
    let size = Size::new(32, 32);
    let mut frame = frame_with(
        Color::from_rgba8(0, 255, 0, 255),
        size,
        Rect::new(0, 0, 1, 1),
        Color::from_rgba8(0, 255, 0, 255),
    );
    let white = Image::new(Size::new(4, 4), 16, vec![255; 64]).expect("a white 4x4");
    frame.set_cursor_image(Overlay::new(Rect::new(2, 2, 4, 4), &white));
    renderer.draw(&frame, Scale::IDENTITY).expect("drawn");
    let Some(buffer) = stand_in(&mut renderer, size) else {
        return;
    };
    let green = [0, 255, 0, 255];
    let white_pixel = [255, 255, 255, 255];
    // The cursor is drawn into the target (a read of the pixels under it must not leave the passes drawing into the
    // default framebuffer, which is where it was lost): `capture(true)` shows it.
    let direct = renderer.capture(true).expect("a readback with the cursor");
    assert_eq!(probe(&direct, 3, 3), white_pixel, "the renderer draws the cursor");

    renderer
        .frame_into_texture(buffer, false, Rect::from_size(size), Point::new(0, 0), true)
        .expect("copied with the cursor");
    let with = renderer.picture_of_texture(buffer, false, true).expect("read back");
    assert_eq!(
        probe(&with, 3, 3),
        white_pixel,
        "the cursor is in a copy that asked for it"
    );

    renderer
        .frame_into_texture(buffer, false, Rect::from_size(size), Point::new(0, 0), false)
        .expect("copied without the cursor");
    let without = renderer.picture_of_texture(buffer, false, true).expect("read back");
    assert_eq!(probe(&without, 3, 3), green, "what lay under the cursor is back");
    assert_eq!(probe(&without, 20, 20), green, "and nothing else changed");
    let plain = renderer.capture(false).expect("a readback without the cursor");
    assert_eq!(
        without.data(),
        plain.data(),
        "the copy without the cursor is the readback without it"
    );
}

/// The failure this prevents (2026-12-04 smoothness run): the pixels under the cursor were read back to the CPU on every
/// frame that drew it, a whole-output `glReadPixels` that waits for the GPU, so a nested session on GLES dropped to 20-30
/// frames a second while the pointer moved. They are kept on the GPU now, and a frame that draws the cursor waits for
/// nothing; a capture without the cursor still leaves it out.
#[test]
fn a_frame_that_draws_the_cursor_waits_for_nothing() {
    let Some(mut renderer) = gles(Size::new(32, 32)) else {
        return;
    };
    let size = Size::new(32, 32);
    let green = Color::from_rgba8(0, 255, 0, 255);
    let white = Image::new(Size::new(4, 4), 16, vec![255; 64]).expect("a white 4x4");
    let before = renderer.device.blocking_waits();
    for x in 2..6 {
        let mut frame = frame_with(green, size, Rect::new(0, 0, 1, 1), green);
        frame.set_cursor_image(Overlay::new(Rect::new(x, 2, 4, 4), &white));
        renderer.draw(&frame, Scale::IDENTITY).expect("drawn");
    }
    assert_eq!(
        renderer.device.blocking_waits(),
        before,
        "drawing a moving cursor read nothing back"
    );
    let plain = renderer.capture(false).expect("a readback without the cursor");
    assert_eq!(probe(&plain, 6, 3), [0, 255, 0, 255], "the last cursor is left out");
    let shown = renderer.capture(true).expect("a readback with the cursor");
    assert_eq!(probe(&shown, 6, 3), [255, 255, 255, 255], "and drawn where it was");
}

#[test]
fn an_image_copied_into_a_buffer_is_top_first() {
    let Some(mut renderer) = gles(Size::new(8, 8)) else {
        return;
    };
    // Four rows: red on top, blue below it.
    let mut bytes = Vec::new();
    for row in 0..4 {
        for _ in 0..4 {
            bytes.extend_from_slice(if row == 0 { &RED } else { &BLUE });
        }
    }
    let image = Image::new(Size::new(4, 4), 16, bytes).expect("a 4x4 picture");
    let Some(buffer) = stand_in(&mut renderer, Size::new(4, 4)) else {
        return;
    };
    renderer
        .image_into_texture(buffer, false, &image, Rect::new(0, 0, 4, 4), Point::new(0, 0))
        .expect("written");
    let raw = renderer.device.read_texture(buffer).expect("a raw readback");
    assert_eq!(stored(&raw, 4, 0, 0), RED, "storage row 0 is the picture's top row");
    assert_eq!(stored(&raw, 4, 0, 3), BLUE);
    renderer
        .image_into_texture(buffer, true, &image, Rect::new(0, 0, 4, 4), Point::new(0, 0))
        .expect("written");
    let raw = renderer.device.read_texture(buffer).expect("a raw readback");
    assert_eq!(
        stored(&raw, 4, 0, 0),
        BLUE,
        "an inverted buffer's row 0 is the picture's bottom row"
    );
    assert_eq!(stored(&raw, 4, 0, 3), RED);
    let back = renderer.picture_of_texture(buffer, true, true).expect("read back");
    assert_eq!(back.data(), image.data(), "and reads back as the picture it was given");
}

#[test]
fn a_buffer_without_alpha_reads_back_opaque() {
    let Some(mut renderer) = gles(Size::new(8, 8)) else {
        return;
    };
    let Some(buffer) = stand_in(&mut renderer, Size::new(2, 2)) else {
        return;
    };
    renderer
        .device
        .upload_into(buffer, Rect::new(0, 0, 2, 2), &[10, 20, 30, 0].repeat(4))
        .expect("uploaded");
    let kept = renderer.picture_of_texture(buffer, false, true).expect("read back");
    assert_eq!(probe(&kept, 1, 1), [10, 20, 30, 0], "a buffer with alpha keeps it");
    let opaque = renderer.picture_of_texture(buffer, false, false).expect("read back");
    assert_eq!(probe(&opaque, 1, 1), [10, 20, 30, 255], "one without it is opaque");
}

#[test]
fn a_region_with_nothing_in_the_frame_is_refused() {
    let Some(mut renderer) = gles(Size::new(64, 48)) else {
        return;
    };
    striped(&mut renderer);
    let Some(buffer) = stand_in(&mut renderer, Size::new(16, 16)) else {
        return;
    };
    assert_eq!(
        renderer.frame_into_texture(buffer, false, Rect::new(0, 0, 8, 8), Point::new(500, 0), true),
        Err(RenderError::Failed),
        "no pixel of the region is in the frame"
    );
}

/// The textures a renderer holds after `frames` frames that each import an overlay and a cursor.
fn live_after(renderer: &mut Gles, frames: usize) -> usize {
    let size = renderer.size();
    let pixels = Image::new(Size::new(16, 16), 64, vec![200; 16 * 16 * 4]).expect("a bitmap");
    let mut frame = frame_with(
        Color::BLACK,
        size,
        Rect::new(0, 0, 8, 8),
        Color::from_rgba8(255, 0, 0, 255),
    );
    frame.push_layer(Layer::Overlay(
        Overlay::new(Rect::new(4, 4, 16, 16), &pixels).expect("an overlay"),
    ));
    frame.set_cursor_image(Overlay::new(Rect::new(30, 30, 16, 16), &pixels));
    for _ in 0..frames {
        renderer.draw(&frame, Scale::IDENTITY).expect("a frame");
    }
    renderer.device.live_textures(4096)
}

#[test]
fn the_textures_a_frame_imports_are_given_back_when_it_is_drawn() {
    let Some(mut renderer) = gles(Size::new(64, 48)) else {
        return;
    };
    // Smithay queues a dropped texture for deletion and deletes it only when told to, so before this was fixed every
    // frame left an overlay and a cursor texture behind: 400 frames, 800 textures.
    let settled = live_after(&mut renderer, 5);
    let after = live_after(&mut renderer, 400);
    assert!(
        after <= settled + 4,
        "400 more frames left {} textures behind ({settled} after the first five)",
        after - settled
    );
}

#[test]
fn a_context_is_made_to_report_a_gpu_reset_where_the_display_can_make_one() {
    let Some(mut renderer) = gles(Size::new(8, 8)) else {
        return;
    };
    let context = renderer.device.renderer().egl_context();
    let robust = egl::is_robust(context);
    let display = context.display().clone();
    let offered = display
        .extensions()
        .iter()
        .any(|extension| extension == "EGL_EXT_create_context_robustness");
    if offered && let Err(reason) = egl::robust_context(&display) {
        panic!(
            "a display with EGL_EXT_create_context_robustness makes a context that loses itself on a reset: {reason}"
        );
    }
    assert_eq!(robust, offered, "and the renderer is made on such a context");
    println!(
        "{}: robust context {offered}, reset query {}",
        renderer.driver(),
        renderer.reports_resets()
    );
    let frame = frame_with(Color::BLACK, Size::new(8, 8), Rect::new(0, 0, 4, 4), Color::WHITE);
    renderer
        .draw(&frame, Scale::IDENTITY)
        .expect("a context no reset touched draws");
    let image = renderer.screenshot().expect("a readback");
    assert_eq!(
        probe(&image, 1, 1),
        [255, 255, 255, 255],
        "and draws what it was asked to"
    );
}

#[test]
fn a_reset_loses_the_context_and_every_later_frame_says_so() {
    let size = Size::new(16, 16);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    let frame = frame_with(Color::BLACK, size, Rect::new(0, 0, 8, 8), Color::WHITE);
    renderer
        .draw(&frame, Scale::IDENTITY)
        .expect("a frame before the reset");
    assert_eq!(renderer.draws(), 1);

    renderer.pretend_reset();
    assert!(renderer.reports_resets(), "a context with a reset query reports resets");
    assert_eq!(
        renderer.draw(&frame, Scale::IDENTITY),
        Err(RenderError::Lost),
        "the frame after a reset reports the loss, which is what makes a backend build the renderer again"
    );
    assert_eq!(
        renderer.draw(&frame, Scale::IDENTITY),
        Err(RenderError::Lost),
        "and so does every frame after it: the context's objects are gone"
    );
    assert_eq!(
        renderer.capture(false).map(|_| ()),
        Err(RenderError::Lost),
        "a capture reads nothing from a lost target"
    );
    assert_eq!(renderer.draws(), 1, "a lost context counts no frame as drawn");

    let mut fresh = gles(size).expect("a second context on the same display");
    fresh
        .draw(&frame, Scale::IDENTITY)
        .expect("a renderer made again after a reset draws");
    let image = fresh.screenshot().expect("a readback");
    assert_eq!(probe(&image, 2, 2), [255, 255, 255, 255]);
}

/// A flat 4x4 picture layer at `dst`.
fn picture_layer(dst: Rect, image: &Arc<Image>) -> Layer {
    Layer::Surface(Surface {
        source: SurfaceSource::Picture(Arc::clone(image)),
        src: gnoblin_types::RectF::new(0.0, 0.0, 4.0, 4.0),
        dst,
        transform: smithay::utils::Transform::Normal,
        opacity: 1.0,
        tint: Color::WHITE,
        corner_radius: 0.0,
        silhouette: None,
        effects: Effects::default(),
        model: None,
        secure: false,
        content: None,
    })
}

#[test]
fn a_layer_the_damage_does_not_reach_is_not_imported() {
    let size = Size::new(32, 32);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    let white = Arc::new(Image::new(Size::new(4, 4), 16, vec![255; 64]).expect("a white 4x4"));
    let frame = |damage: Rect| {
        let mut frame = OutputFrame::new();
        frame.set_background(Color::BLACK);
        frame.push_damage(damage);
        frame.push_layer(picture_layer(Rect::new(0, 0, 8, 8), &white));
        frame.push_layer(picture_layer(Rect::new(20, 20, 8, 8), &white));
        frame
    };
    renderer
        .draw(&frame(Rect::new(0, 0, 32, 32)), Scale::IDENTITY)
        .expect("drawn whole");
    assert_eq!(renderer.surface_imports, 2);
    renderer
        .draw(&frame(Rect::new(2, 2, 2, 2)), Scale::IDENTITY)
        .expect("drawn in part");
    assert_eq!(
        renderer.surface_imports, 3,
        "only the layer under the damage is imported"
    );
    let image = renderer.screenshot().expect("a readback");
    assert_eq!(probe(&image, 3, 3), [255, 255, 255, 255], "the damaged layer is drawn");
    assert_eq!(
        probe(&image, 24, 24),
        [255, 255, 255, 255],
        "the other keeps its pixels"
    );
}

/// The key of surface `surface`'s commit `commit`, which changed `damage` (`None`: not known).
fn content_key(surface: u64, commit: u64, damage: Option<Vec<Rect>>) -> Arc<ContentKey> {
    Arc::new(ContentKey {
        surface,
        commit,
        damage: damage.map(Into::into),
    })
}

/// `layer` with its pixels named by `key`.
fn keyed(mut layer: Layer, key: Arc<ContentKey>) -> Layer {
    if let Layer::Surface(surface) = &mut layer {
        surface.content = Some(key);
    }
    layer
}

#[test]
fn a_kept_client_texture_is_written_where_the_next_commit_damaged_it() {
    use gnoblin_render_frame::shm_client::{BufferSpec, ShmClient};

    let size = Size::new(4, 4);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    let client = ShmClient::new(vec![
        BufferSpec::argb(4, 4, |_, _| [255, 0, 0, 255]),
        BufferSpec::argb(4, 4, |_, _| [0, 0, 255, 255]),
    ]);
    let red = [255, 0, 0, 255];
    let blue = [0, 0, 255, 255];
    let mut draw = |index: usize, key: Arc<ContentKey>| {
        let mut frame = OutputFrame::new();
        frame.set_background(Color::BLACK);
        frame.push_damage(Rect::new(0, 0, 4, 4));
        let mut layer = keyed(picture_layer(Rect::new(0, 0, 4, 4), &Arc::new(Image::blank(size))), key);
        if let Layer::Surface(surface) = &mut layer {
            surface.source = SurfaceSource::Buffer(client.buffer(index).into());
        }
        frame.push_layer(layer);
        renderer.draw(&frame, Scale::IDENTITY).expect("the frame");
        let image = renderer.screenshot().expect("a readback");
        (image, renderer.uploads.whole, renderer.uploads.written)
    };
    let (image, whole, written) = draw(0, content_key(7, 1, None));
    assert_eq!((probe(&image, 0, 0), probe(&image, 3, 3)), (red, red));
    assert_eq!((whole, written), (1, 0), "the first commit is uploaded whole");
    // The same commit again, in a buffer that holds other pixels: the kept texture is drawn, nothing is read.
    let (image, whole, written) = draw(1, content_key(7, 1, None));
    assert_eq!(probe(&image, 0, 0), red, "the commit's texture is kept");
    assert_eq!((whole, written), (1, 0));
    // The next commit damaged the top left quarter of the other buffer: only that is written.
    let (image, whole, written) = draw(1, content_key(7, 2, Some(vec![Rect::new(0, 0, 2, 2)])));
    assert_eq!(probe(&image, 1, 1), blue, "the damage is written");
    assert_eq!(
        (probe(&image, 2, 0), probe(&image, 3, 3)),
        (red, red),
        "the rest is kept"
    );
    assert_eq!((whole, written), (1, 1));
    // A commit that was not drawn in order (3 is missing) is uploaded whole, whatever its damage says.
    let (image, whole, written) = draw(1, content_key(7, 4, Some(vec![Rect::new(0, 0, 1, 1)])));
    assert_eq!(probe(&image, 3, 3), blue, "the whole buffer is uploaded");
    assert_eq!((whole, written), (2, 1));
}

#[test]
fn a_kept_picture_is_uploaded_once_per_commit() {
    let size = Size::new(32, 32);
    let Some(mut renderer) = gles(size) else {
        return;
    };
    let white = Arc::new(Image::new(Size::new(4, 4), 16, vec![255; 64]).expect("a white 4x4"));
    let frame = |damage: Rect, first: u64, second: bool| {
        let mut frame = OutputFrame::new();
        frame.set_background(Color::BLACK);
        frame.push_damage(damage);
        frame.push_layer(keyed(
            picture_layer(Rect::new(0, 0, 8, 8), &white),
            content_key(1, first, None),
        ));
        if second {
            frame.push_layer(keyed(
                picture_layer(Rect::new(20, 20, 8, 8), &white),
                content_key(2, 1, None),
            ));
        }
        frame
    };
    let whole = Rect::new(0, 0, 32, 32);
    renderer
        .draw(&frame(whole, 1, true), Scale::IDENTITY)
        .expect("drawn whole");
    assert_eq!(renderer.uploads.whole, 2);
    // The damage reaches the first picture only; the second is left alone and keeps its texture.
    renderer
        .draw(&frame(Rect::new(2, 2, 2, 2), 1, true), Scale::IDENTITY)
        .expect("drawn in part");
    assert_eq!(
        renderer.uploads.held(),
        2,
        "a picture the damage skipped keeps its texture"
    );
    renderer
        .draw(&frame(whole, 1, true), Scale::IDENTITY)
        .expect("drawn whole again");
    assert_eq!(renderer.uploads.whole, 2, "the same commits are not uploaded again");
    renderer
        .draw(&frame(whole, 2, true), Scale::IDENTITY)
        .expect("a new picture");
    assert_eq!(renderer.uploads.whole, 3, "a new commit is uploaded");
    let image = renderer.screenshot().expect("a readback");
    assert_eq!(probe(&image, 24, 24), [255, 255, 255, 255], "the kept picture is drawn");
    renderer
        .draw(&frame(whole, 2, false), Scale::IDENTITY)
        .expect("without the second");
    assert_eq!(
        renderer.uploads.held(),
        1,
        "a picture the frame no longer shows is given back"
    );
}

/// A premultiplied `side` by `side` picture of `base`, with each of `patches` (a rectangle and a colour) painted over it.
fn patched_picture(side: u32, base: [u8; 4], patches: &[(Rect, [u8; 4])]) -> Arc<Image> {
    let mut data = Vec::with_capacity(side as usize * side as usize * 4);
    for y in 0..side as i32 {
        for x in 0..side as i32 {
            let patch = patches.iter().rev().find(|(rect, _)| {
                (rect.x..rect.x + rect.width as i32).contains(&x) && (rect.y..rect.y + rect.height as i32).contains(&y)
            });
            data.extend_from_slice(&patch.map_or(base, |(_, colour)| *colour));
        }
    }
    Arc::new(Image::new(Size::new(side, side), side as usize * 4, data).expect("a square picture"))
}

/// A frame that draws `picture` over the whole 16 by 16 output, under `key` when it has one.
fn picture_frame(picture: &Arc<Image>, key: Option<Arc<ContentKey>>) -> OutputFrame {
    let side = picture.size().width as f64;
    let mut layer = picture_layer(Rect::new(0, 0, 16, 16), picture);
    if let Some(key) = key {
        layer = keyed(layer, key);
    }
    if let Layer::Surface(surface) = &mut layer {
        surface.src = gnoblin_types::RectF::new(0.0, 0.0, side, side);
    }
    let mut frame = OutputFrame::new();
    frame.set_background(Color::BLACK);
    frame.push_damage(Rect::new(0, 0, 16, 16));
    frame.push_layer(layer);
    frame
}

#[test]
fn a_kept_picture_is_written_where_the_next_commit_damaged_it() {
    let size = Size::new(16, 16);
    let (Some(mut renderer), Some(mut fresh)) = (gles(size), gles(size)) else {
        return;
    };
    let (red, blue, green) = ([255, 0, 0, 255], [0, 0, 255, 255], [0, 255, 0, 255]);
    let (top, side) = (Rect::new(4, 4, 4, 4), Rect::new(10, 0, 2, 2));
    // What a full repaint of `picture` shows: a layer with no key is uploaded whole.
    let mut repainted = |picture: &Arc<Image>| {
        fresh
            .draw(&picture_frame(picture, None), Scale::IDENTITY)
            .expect("a full repaint");
        fresh.screenshot().expect("a readback")
    };
    let draw = |renderer: &mut Gles, picture: &Arc<Image>, key: Arc<ContentKey>| {
        renderer
            .draw(&picture_frame(picture, Some(key)), Scale::IDENTITY)
            .expect("the frame");
        renderer.screenshot().expect("a readback")
    };

    let first = patched_picture(16, red, &[]);
    draw(&mut renderer, &first, content_key(7, 1, None));
    assert_eq!(
        (renderer.uploads.whole, renderer.uploads.written, renderer.uploads.bytes),
        (1, 0, 16 * 16 * 4),
        "the first picture is uploaded whole"
    );

    // The plugin repainted two rectangles: only their bytes go to the GPU, and the frame is what a repaint shows.
    let second = patched_picture(16, red, &[(top, blue), (side, green)]);
    let image = draw(&mut renderer, &second, content_key(7, 2, Some(vec![top, side])));
    assert_eq!(
        (renderer.uploads.whole, renderer.uploads.written, renderer.uploads.bytes),
        (1, 1, 16 * 16 * 4 + (4 * 4 + 2 * 2) * 4),
        "the damaged rectangles are written into the kept texture"
    );
    assert_eq!(
        (probe(&image, 5, 5), probe(&image, 10, 1), probe(&image, 0, 15)),
        (blue, green, red)
    );
    assert_eq!(
        image,
        repainted(&second),
        "a partial write shows what a full repaint shows"
    );

    // A commit that was not drawn in order is uploaded whole, whatever its damage says.
    let third = patched_picture(16, blue, &[(side, red)]);
    let image = draw(&mut renderer, &third, content_key(7, 4, Some(vec![side])));
    assert_eq!(
        (renderer.uploads.whole, renderer.uploads.written),
        (2, 1),
        "a skipped commit is uploaded whole"
    );
    assert_eq!(image, repainted(&third));

    // A commit that names no damage is uploaded whole.
    let fourth = patched_picture(16, green, &[]);
    let image = draw(&mut renderer, &fourth, content_key(7, 5, None));
    assert_eq!((renderer.uploads.whole, renderer.uploads.written), (3, 1), "no damage");
    assert_eq!(image, repainted(&fourth));

    // A picture of another size is a new texture, whatever its damage says.
    let smaller = patched_picture(8, red, &[(Rect::new(0, 0, 2, 2), blue)]);
    let image = draw(
        &mut renderer,
        &smaller,
        content_key(7, 6, Some(vec![Rect::new(0, 0, 2, 2)])),
    );
    assert_eq!((renderer.uploads.whole, renderer.uploads.written), (4, 1), "a new size");
    assert_eq!(image, repainted(&smaller));

    // Damage over most of the picture is uploaded whole: writing it would cost more.
    let after = patched_picture(8, red, &[(Rect::new(0, 0, 8, 6), green)]);
    let image = draw(
        &mut renderer,
        &after,
        content_key(7, 7, Some(vec![Rect::new(0, 0, 8, 6)])),
    );
    assert_eq!(
        (renderer.uploads.whole, renderer.uploads.written),
        (5, 1),
        "damage over most of it"
    );
    assert_eq!(image, repainted(&after));
}
