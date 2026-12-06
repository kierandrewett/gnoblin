//! The software renderer against the golden pictures every renderer is held to (`gnoblin_render_frame::golden`).
//!
//! Every case marked `software` is drawn here, shadow and blur included, and a case added to the shared list and marked
//! is checked on this renderer from the day it lands. A case the renderer draws differently, or not at all, is left
//! unmarked in `gnoblin_render_frame::golden` with the reason beside it. The pictures are the GPU renderers'
//! (`GNOBLIN_UPDATE_GOLDEN` is never set for `software`), so a difference is the software renderer's to explain.

use gnoblin_render_frame::golden;
use gnoblin_render_software::Software;
use gnoblin_types::Scale;

#[test]
fn every_marked_scene_matches_its_golden_on_the_software_renderer() {
    for case in golden::CASES
        .iter()
        .chain(&golden::COLOUR_CASES)
        .filter(|case| case.software)
    {
        let mut renderer = Software::new(golden::SIZE).expect("a software renderer");
        renderer.draw(&golden::frame_of(case), Scale::IDENTITY).expect("drawn");
        golden::check(case, "software", &renderer.screenshot().expect("a readback"));
    }
}

/// How far each marked case is from its golden, for the record: the check passes within the case's tolerance, and this
/// says how much of it is used.
#[test]
fn how_close_each_scene_is_to_its_golden() {
    for case in golden::CASES
        .iter()
        .chain(&golden::COLOUR_CASES)
        .filter(|case| case.software)
    {
        let mut renderer = Software::new(golden::SIZE).expect("a software renderer");
        renderer.draw(&golden::frame_of(case), Scale::IDENTITY).expect("drawn");
        let image = renderer.screenshot().expect("a readback");
        let mut worst = 0;
        for (index, want) in golden::golden(case).iter().enumerate() {
            let (x, y) = (
                (index as u32 % golden::SIZE.width) as i32,
                (index as u32 / golden::SIZE.width) as i32,
            );
            let got = image.colour_at(x, y).expect("a pixel");
            worst = worst.max(
                got.iter()
                    .zip(want)
                    .map(|(got, want)| got.abs_diff(*want))
                    .max()
                    .unwrap_or(0),
            );
        }
        println!("{}: worst channel difference {worst} of {}", case.name, case.tolerance);
        assert!(worst <= case.tolerance);
    }
}

fn draw_stretched(frame: &gnoblin_render_frame::frame::OutputFrame) -> gnoblin_render_frame::image::Image {
    let mut renderer = Software::new(golden::STRETCH_SIZE).expect("a software renderer");
    renderer.draw(frame, Scale::IDENTITY).expect("drawn");
    renderer.screenshot().expect("a readback")
}

/// A `buffer` node's picture smaller than its node covers it to sharp edges at full strength: the visual bell's
/// one-pixel flash over the whole output, a one-pixel-wide bar, and a picture whose transparent edge stays transparent.
/// Before the picture was imported with a repeated border, Pixman faded the flash to half strength at the output's edges
/// and a quarter at its corners.
#[test]
fn a_buffer_picture_stretched_over_its_node_is_full_strength_to_its_edges() {
    golden::check_stretched_pictures("software", |frame| Some(draw_stretched(frame)));
}

/// A client's buffer and a snapshot keep Pixman's sampling, which reads transparent beyond the buffer's edge: a
/// one-pixel buffer stretched over the output is its colour in the middle, about half of it over the background at an
/// edge and a quarter at a corner, and a snapshot of the same pixel draws the same pixels.
#[test]
fn a_client_buffer_and_a_snapshot_stretched_over_the_output_keep_their_sampling() {
    use gnoblin_render_frame::frame::SurfaceSource;
    let (_client, frame) = golden::one_pixel_client_frame();
    let client = draw_stretched(&frame);
    let snapshot = draw_stretched(&golden::one_pixel_frame(SurfaceSource::Snapshot));
    for (x, y) in golden::stretch_edge_probes() {
        assert_eq!(
            client.colour_at(x, y),
            snapshot.colour_at(x, y),
            "a client buffer and a snapshot draw alike at ({x}, {y})"
        );
    }
    let green = |x: i32, y: i32| client.colour_at(x, y).expect("a pixel")[1];
    let (right, bottom) = (
        golden::STRETCH_SIZE.width as i32 - 1,
        golden::STRETCH_SIZE.height as i32 - 1,
    );
    // Green is 160 in the buffer and 60 in the background. Pixman's bilinear weights are fixed point, so even the middle
    // pixel takes a little of the transparent beyond the edge.
    assert!(
        green(right / 2, bottom / 2).abs_diff(160) <= 4,
        "the middle is the buffer's colour"
    );
    for (x, y) in [
        (0, bottom / 2),
        (right, bottom / 2),
        (right / 2, 0),
        (right / 2, bottom),
    ] {
        assert!(
            (105..=115).contains(&green(x, y)),
            "an edge is half faded at ({x}, {y}): {}",
            green(x, y)
        );
    }
    for (x, y) in [(0, 0), (right, 0), (0, bottom), (right, bottom)] {
        assert!(
            (80..=90).contains(&green(x, y)),
            "a corner is three quarters faded at ({x}, {y}): {}",
            green(x, y)
        );
    }
}
