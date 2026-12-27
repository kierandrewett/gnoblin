//! A node scales about the pivot it names, on every renderer.
//!
//! A window of 80 by 60 logical pixels shows a flat picture on a 192 by 128 output, and its node is scaled to a half with
//! the pivot at the centre, at the top-left corner and at the bottom-right corner. Each frame is drawn by the software,
//! GLES (llvmpipe here) and Vulkan (lavapipe) renderers and read back, and the picture's edges must sit where the pivot
//! puts them: the corner of the pivot stays where it was and the opposite corner moves half way towards it.

use std::sync::Arc;

use gnoblin_animation::{PropertyValue, VisualProperty};
use gnoblin_backend::render::compose::{Composer, Content};
use gnoblin_backend::render::renderer::{AnyRenderer, RendererKind};
use gnoblin_render_frame::frame::{OutputFrame, SurfaceSource};
use gnoblin_render_frame::image::Image;
use gnoblin_types::{OutputId, Point, Rect, RectF, Scale, Size, WindowId};
use smithay::backend::renderer::utils::DamageBag;
use smithay::utils::{Buffer as BufferCoord, Rectangle, Transform};

const WIDTH: u32 = 192;
const HEIGHT: u32 = 128;

/// Where the window sits, and its size.
const WINDOW: Rect = Rect::new(40, 24, 80, 60);

/// The picture the window shows: one flat red, so its edges are the only edges in the frame.
fn picture() -> Arc<Image> {
    let size = Size::new(16, 12);
    let data = [255_u8, 0, 0, 255].repeat(size.width as usize * size.height as usize);
    Arc::new(Image::new(size, size.width as usize * 4, data).expect("an image of that size"))
}

/// The smallest rectangle, as `(left, top, right, bottom)` pixels (the last ones inside), that holds every pixel the
/// picture drew: a pixel with a colour channel lit, on the black the output is cleared to.
fn drawn_box(image: &Image) -> Option<(i32, i32, i32, i32)> {
    let size = image.size();
    let mut found: Option<(i32, i32, i32, i32)> = None;
    for y in 0..size.height as i32 {
        for x in 0..size.width as i32 {
            let [a, b, c, _] = image.pixel(Point::new(x, y))?;
            if a.max(b).max(c) > 128 {
                found = Some(match found {
                    None => (x, y, x, y),
                    Some((left, top, right, bottom)) => (left.min(x), top.min(y), right.max(x), bottom.max(y)),
                });
            }
        }
    }
    found
}

/// The frame `kind` draws of the window with its node scaled to a half about `pivot`, or `None` on a machine that cannot
/// create the renderer.
fn scaled_about(kind: RendererKind, pivot: (f32, f32)) -> Option<Image> {
    let mut renderer = AnyRenderer::new(kind, Size::new(WIDTH, HEIGHT)).ok()?;
    let mut composer = Composer::new();
    composer.set_reduced_motion(true);
    let output = OutputId::new(0);
    composer.set_output(output, Rect::new(0, 0, WIDTH, HEIGHT));

    let window = WindowId::new(1);
    composer.insert_window(window, WINDOW);
    let mut damage = DamageBag::new(4);
    damage.add([Rectangle::<i32, BufferCoord>::from_size((16, 12).into())]);
    composer.commit_window(
        window,
        Content {
            src: RectF::new(0.0, 0.0, 16.0, 12.0),
            size: WINDOW.size(),
            transform: Transform::Normal,
        },
        SurfaceSource::Snapshot(picture()),
        &damage.snapshot(),
        false,
    );
    let node = composer.window_node(window).expect("the window has a node");
    composer.with_scene(|scene| {
        for (property, value) in [
            (VisualProperty::ScaleX, 0.5),
            (VisualProperty::ScaleY, 0.5),
            (VisualProperty::PivotX, pivot.0),
            (VisualProperty::PivotY, pivot.1),
        ] {
            scene
                .set_property(node, property, PropertyValue::Number(value))
                .expect("the property is written");
        }
    });

    composer.damage_output(output);
    composer.begin_frame();
    let mut frame = OutputFrame::new();
    assert!(composer.compose(output, &mut frame), "the output is drawn");
    renderer
        .draw(&frame, Scale::IDENTITY)
        .unwrap_or_else(|error| panic!("{} refused the frame: {error:?}", kind.name()));
    composer.end_frame();
    Some(renderer.capture(true).expect("the frame is read back"))
}

/// Draws the three pivots on `kind` and checks each against the box the pivot puts the half-size picture in.
fn the_pivot_holds_its_corner_still(kind: RendererKind) {
    let draw = |pivot| scaled_about(kind, pivot);
    let (Some(centre), Some(top_left), Some(bottom_right)) = (draw((0.5, 0.5)), draw((0.0, 0.0)), draw((1.0, 1.0)))
    else {
        println!(
            "skipping the {} pivot test: this machine cannot create the renderer",
            kind.name()
        );
        return;
    };
    // The window covers x 40 to 119 and y 24 to 83. Half its size each way: 40 by 30 pixels. An edge may land a pixel
    // off where a renderer's rounding puts it.
    for (name, image, expected) in [
        ("the centre", &centre, (60, 39, 99, 68)),
        ("the top-left corner", &top_left, (40, 24, 79, 53)),
        ("the bottom-right corner", &bottom_right, (80, 54, 119, 83)),
    ] {
        let seen =
            drawn_box(image).unwrap_or_else(|| panic!("{}: nothing is drawn with the pivot at {name}", kind.name()));
        let close = |a: i32, b: i32| (a - b).abs() <= 1;
        assert!(
            close(seen.0, expected.0)
                && close(seen.1, expected.1)
                && close(seen.2, expected.2)
                && close(seen.3, expected.3),
            "{}: with the pivot at {name} the picture covers {seen:?}, not {expected:?}",
            kind.name()
        );
    }
    assert_ne!(
        drawn_box(&top_left),
        drawn_box(&centre),
        "{}: a corner pivot and a centre pivot draw different frames",
        kind.name()
    );
    assert_ne!(drawn_box(&top_left), drawn_box(&bottom_right));
}

#[test]
fn software_scales_about_the_pivot() {
    the_pivot_holds_its_corner_still(RendererKind::Software);
}

#[test]
fn gles_scales_about_the_pivot() {
    the_pivot_holds_its_corner_still(RendererKind::Gles);
}

#[test]
fn vulkan_scales_about_the_pivot() {
    the_pivot_holds_its_corner_still(RendererKind::Vulkan);
}
