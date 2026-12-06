//! The filter blur and the images it is drawn through, on the Vulkan renderer.
//!
//! The shared goldens (`gnoblin_render_frame::golden`) pin whole pictures; these say what each picture means, and what
//! the renderer does around them: a filter blur that does not spill past the layer's edge, that moves or loses what hangs
//! off the output, that does not fade with the layer, or that paints outside the damage. The compositor draws no backdrop
//! blur of its own: a plugin's program draws one.

use gnoblin_render::{FilterParams, Pass};

use super::*;

/// Draws `frame` on a fresh renderer and reads it back. `None` where this machine has no Vulkan.
fn drawn(frame: &OutputFrame, size: Size) -> Option<Image> {
    let mut vulkan = renderer(size)?;
    vulkan.draw(frame, Scale::IDENTITY).expect("the frame");
    let image = vulkan.screenshot().expect("a readback");
    clean(&vulkan);
    Some(image)
}

fn pixel(image: &Image, x: i32, y: i32) -> [u8; 4] {
    image.colour_at(x, y).expect("a pixel")
}

#[test]
fn a_filter_blur_spills_past_the_layers_edge_and_keeps_its_middle() {
    let size = Size::new(64, 40);
    let mut frame = frame(colour(240, 230, 210, 255), size);
    let mut layer = Solid::new(Rect::new(20, 10, 24, 20), colour(230, 120, 30, 255));
    layer
        .effects
        .push(Pass::Filter(FilterParams {
            blur: 8.0,
            ..FilterParams::default()
        }))
        .expect("a filter");
    frame.push_layer(Layer::Solid(layer));
    let Some(image) = drawn(&frame, size) else { return };
    assert!(
        pixel(&image, 32, 20)[1].abs_diff(120) <= 3,
        "the middle keeps its colour: {:?}",
        pixel(&image, 32, 20)
    );
    assert!(
        pixel(&image, 17, 20)[1] < 230,
        "the blur spills past the left edge: {:?}",
        pixel(&image, 17, 20)
    );
    assert!(
        pixel(&image, 46, 20)[1] < 230,
        "and past the right: {:?}",
        pixel(&image, 46, 20)
    );
    assert!(
        pixel(&image, 20, 20)[1] > 120,
        "the edge itself is softened to the backdrop"
    );
    assert_eq!(
        pixel(&image, 2, 2),
        [240, 230, 210, 255],
        "far from the layer nothing is blurred"
    );
}

#[test]
fn a_filter_blur_keeps_what_hangs_off_the_output_where_it_was() {
    let layer = |x: i32| {
        let mut solid = Solid::new(Rect::new(x, 6, 16, 10), colour(230, 120, 30, 255));
        solid
            .effects
            .push(Pass::Filter(FilterParams {
                blur: 4.0,
                ..FilterParams::default()
            }))
            .expect("a filter");
        Layer::Solid(solid)
    };
    let scene = |size: Size, x: i32| {
        let mut frame = frame(colour(240, 230, 210, 255), size);
        solid(
            &mut frame,
            Rect::new(0, 0, size.width, size.height),
            colour(240, 230, 210, 255),
        );
        frame.push_layer(layer(x));
        drawn(&frame, size)
    };
    let (Some(whole), Some(cut)) = (scene(Size::new(48, 24), 10), scene(Size::new(34, 24), -4)) else {
        return;
    };
    for y in 0..24 {
        for x in 0..34 {
            let (a, b) = (pixel(&cut, x, y), pixel(&whole, x + 14, y));
            assert!(
                a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 2),
                "a layer cut by the output's edge, at {x},{y}: {a:?} against {b:?}"
            );
        }
    }
    assert!(pixel(&cut, 0, 10)[1] < 200, "the cut layer is there");
}

#[test]
fn a_filter_blur_fades_with_the_layer() {
    let size = Size::new(40, 24);
    let draw = |opacity: f32| {
        let picture = bitmap(16, 10, |_, _| [230, 120, 30, 255]);
        let mut surface = Surface {
            source: SurfaceSource::Snapshot(std::sync::Arc::new(picture)),
            src: RectF {
                x: 0.0,
                y: 0.0,
                width: 16.0,
                height: 10.0,
            },
            dst: Rect::new(10, 6, 16, 10),
            transform: Transform::Normal,
            opacity,
            tint: Color::WHITE,
            corner_radius: 0.0,
            silhouette: None,
            effects: Effects::new(),
            model: None,
            secure: false,
            content: None,
        };
        surface
            .effects
            .push(Pass::Filter(FilterParams {
                blur: 4.0,
                ..FilterParams::default()
            }))
            .expect("a filter");
        let mut frame = frame(Color::BLACK, size);
        frame.push_layer(Layer::Surface(surface));
        drawn(&frame, size)
    };
    let (Some(full), Some(half)) = (draw(1.0), draw(0.5)) else {
        return;
    };
    for (x, y) in [(18, 11), (8, 11), (28, 11)] {
        let (a, b) = (pixel(&full, x, y), pixel(&half, x, y));
        for channel in 0..3 {
            assert!(
                (f32::from(b[channel]) * 2.0 - f32::from(a[channel])).abs() <= 3.0,
                "({x}, {y}) at half opacity is half of the opaque one: {b:?} against {a:?}"
            );
        }
    }
}

#[test]
fn a_filter_blur_paints_only_the_damage() {
    let size = Size::new(40, 24);
    let Some(mut vulkan) = renderer(size) else { return };
    let mut frame = OutputFrame::new();
    frame.set_background(Color::BLACK);
    frame.push_damage(Rect::new(0, 0, 18, 24));
    let mut layer = Solid::new(Rect::new(10, 6, 16, 10), colour(230, 120, 30, 255));
    layer
        .effects
        .push(Pass::Filter(FilterParams {
            blur: 4.0,
            ..FilterParams::default()
        }))
        .expect("a filter");
    frame.push_layer(Layer::Solid(layer));
    vulkan.draw(&frame, Scale::IDENTITY).expect("the frame");
    let image = vulkan.screenshot().expect("a readback");
    assert_ne!(pixel(&image, 12, 10), [0, 0, 0, 0], "the damaged part is drawn");
    assert_eq!(
        pixel(&image, 24, 10),
        [0, 0, 0, 0],
        "and the undamaged part keeps what it had"
    );
    clean(&vulkan);
}
