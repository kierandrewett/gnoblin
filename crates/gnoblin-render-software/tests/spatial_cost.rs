//! What a frame of layers placed in depth costs on the CPU path: the workspace cube mid-turn.
//!
//! The software renderer draws a layer a matrix places pixel by pixel (`src/spatial.rs`): it maps each pixel of the
//! layer's projected box back onto the layer's plane, tests its depth and samples the layer's pixels there. This file
//! measures one 1280 by 800 frame of a cube of three workspaces turned part of the way, each face with its windows
//! standing a pixel in front of it, and the same windows drawn flat for comparison. It is a measurement, not a check,
//! so it is ignored by default:
//!
//! ```text
//! cargo test --release -p gnoblin-render-software --test spatial_cost -- --ignored --nocapture
//! ```
//!
//! Run it in release: a debug build is more than ten times slower and says nothing about the compositor. Each row is the
//! median and the 95th percentile of [`RUNS`] frames after [`WARM_UP`] that are not counted, in milliseconds of CPU
//! time (so a busy machine does not inflate it).

use std::sync::Arc;
use std::time::Duration;

use gnoblin_render::{NodeSpec, Scene};
use gnoblin_render_frame::frame::{Layer, Model, OutputFrame, Solid, Surface, SurfaceSource};
use gnoblin_render_frame::image::Image;
use gnoblin_render_software::Software;
use gnoblin_types::{Color, NodeId, Rect, RectF, Scale, Size, Vec3};

const WARM_UP: usize = 3;
const RUNS: usize = 30;
const OUTPUT: Size = Size::new(1280, 800);
/// The space the faces turn in.
const SPACE: NodeId = NodeId::new(1);
/// How far a window stands in front of its face.
const LIFT: f64 = 1.0;
/// Each face's windows, by their rectangle on the face: a browser, three terminals and an editor.
const WINDOWS: [&[Rect]; 3] = [
    &[Rect::new(0, 0, 1280, 800)],
    &[
        Rect::new(8, 36, 626, 756),
        Rect::new(646, 36, 626, 358),
        Rect::new(646, 434, 626, 358),
    ],
    &[Rect::new(290, 140, 700, 520)],
];

/// A window's picture: a gradient, so a sample is not of one colour.
fn picture(size: Size) -> Arc<Image> {
    let mut data = Vec::with_capacity((size.width * size.height * 4) as usize);
    for y in 0..size.height {
        for x in 0..size.width {
            data.extend_from_slice(&[(x % 251) as u8, (y % 241) as u8, ((x + y) % 239) as u8, 255]);
        }
    }
    Arc::new(Image::new(size, (size.width * 4) as usize, data).expect("a packed image"))
}

/// A layer of `picture` over a rectangle of `size` at `at`, placed by `model` when it has one.
fn layer(picture: Arc<Image>, at: Rect, model: Option<Model>) -> Layer {
    let size = picture.size();
    Layer::Surface(Surface {
        source: SurfaceSource::Picture(picture),
        src: RectF::new(0.0, 0.0, f64::from(size.width), f64::from(size.height)),
        dst: at,
        transform: smithay::utils::Transform::Normal,
        opacity: 1.0,
        tint: Color::WHITE,
        corner_radius: 0.0,
        silhouette: None,
        effects: Default::default(),
        model,
        secure: false,
        content: None,
    })
}

fn frame() -> OutputFrame {
    let mut frame = OutputFrame::new();
    frame.set_background(Color::BLACK);
    frame.push_damage(Rect::new(0, 0, OUTPUT.width, OUTPUT.height));
    frame.push_layer(Layer::Solid(Solid::new(
        Rect::new(0, 0, OUTPUT.width, OUTPUT.height),
        Color::from_rgba8(16, 16, 20, 255),
    )));
    frame
}

/// The desktop of the first face drawn flat: what a frame without the cube draws.
fn flat() -> OutputFrame {
    let mut frame = frame();
    for window in WINDOWS[0] {
        frame.push_layer(layer(picture(window.size()), *window, None));
    }
    frame
}

/// The cube of three faces turned `turn` degrees, as the cube plugin builds it: a perspective space over the output,
/// one opaque face the output's size per workspace round a vertical axis behind it, pushed back by 0.4 of the output's
/// width, and each face's windows `LIFT` in front of it. With `windows` false the faces are drawn bare.
fn cube(turn: f64, windows: bool) -> OutputFrame {
    let (width, height) = (f64::from(OUTPUT.width), f64::from(OUTPUT.height));
    let fov = 50.0_f64;
    let apothem = (width / 2.0) / (std::f64::consts::PI / 3.0).tan();
    let back = 0.4 * width;
    let eye = (height / 2.0) / (fov.to_radians() / 2.0).tan();
    let mut scene = Scene::new();
    scene
        .insert(SPACE, NodeSpec::new(Rect::new(0, 0, OUTPUT.width, OUTPUT.height)))
        .expect("the space");
    scene.set_class(SPACE, Some("camera".to_owned())).expect("its class");
    scene
        .set_text(SPACE, "projection", "perspective".to_owned())
        .expect("its projection");
    for (key, value) in [
        ("fov", fov),
        ("near", 10.0),
        ("far", eye + 2.0 * apothem + back + width),
    ] {
        scene.set_number(SPACE, key, value).expect("a camera number");
    }
    let mut placed = Vec::new();
    for (rank, face_windows) in WINDOWS.iter().enumerate() {
        let face = NodeId::new(10 + rank as u64);
        let mut spec = NodeSpec::new(Rect::new(0, 0, OUTPUT.width, OUTPUT.height));
        spec.parent = Some(SPACE);
        let rotation = (rank as f64 * 120.0 + turn).to_radians();
        spec.transform.base.offset =
            Vec3::new(apothem * rotation.sin(), 0.0, apothem * rotation.cos() - apothem - back);
        spec.transform.base.rotation = Vec3::new(0.0, rotation, 0.0);
        scene.insert(face, spec).expect("a face");
        placed.push((face, Rect::new(0, 0, OUTPUT.width, OUTPUT.height), true));
        if windows {
            for (index, window) in face_windows.iter().enumerate() {
                let id = NodeId::new(100 + 10 * rank as u64 + index as u64);
                let mut spec = NodeSpec::new(Rect::new(0, 0, window.width, window.height));
                spec.parent = Some(face);
                spec.transform.base.offset = Vec3::new(f64::from(window.x), f64::from(window.y), LIFT);
                scene.insert(id, spec).expect("a window's view");
                placed.push((id, Rect::new(0, 0, window.width, window.height), false));
            }
        }
    }
    let mut frame = frame();
    let face_colour = Arc::new(Image::new(Size::new(1, 1), 4, vec![38, 38, 44, 255]).expect("one pixel"));
    for (node, at, face) in placed {
        let matrix = scene.world_matrix(node).expect("a world matrix");
        // A face is opaque; a window's View is transparent, as the plugin makes it.
        let model = Some(Model { matrix, opaque: face });
        let source = if face {
            Arc::clone(&face_colour)
        } else {
            picture(at.size())
        };
        frame.push_layer(layer(source, at, model));
    }
    frame
}

/// The time this thread has spent running on a CPU.
fn cpu_time() -> Duration {
    let schedstat = std::fs::read_to_string("/proc/thread-self/schedstat").expect("Linux's scheduler statistics");
    let nanoseconds: u64 = schedstat
        .split_whitespace()
        .next()
        .and_then(|first| first.parse().ok())
        .expect("a run time in nanoseconds");
    Duration::from_nanos(nanoseconds)
}

fn measure(label: &str, frame: &OutputFrame) {
    let mut software = Software::new(OUTPUT).expect("a software renderer");
    let mut times = Vec::new();
    for run in 0..WARM_UP + RUNS {
        let started = cpu_time();
        software.draw(frame, Scale::IDENTITY).expect("drawn");
        if run >= WARM_UP {
            times.push(cpu_time() - started);
        }
    }
    times.sort();
    let at = |share: f64| times[((times.len() - 1) as f64 * share).round() as usize].as_secs_f64() * 1000.0;
    println!("{label:<52} median {:>7.2} ms   p95 {:>7.2} ms", at(0.5), at(0.95));
}

#[test]
#[ignore = "a measurement: run with --ignored in release"]
fn the_cost_of_one_frame_of_the_cube() {
    println!("1280x800, the whole output damaged");
    measure("flat desktop: one 1280x800 window", &flat());
    measure("cube turned 40 degrees, faces only", &cube(40.0, false));
    measure("cube turned 40 degrees, faces and five windows", &cube(40.0, true));
    measure("cube not turned, faces and five windows", &cube(0.0, true));
}
