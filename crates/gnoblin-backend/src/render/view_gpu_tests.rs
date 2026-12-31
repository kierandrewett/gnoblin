//! A View on the GPU path: what the composer describes, and that the GPU renderers (GLES, and Vulkan where it is built in) draw it as the CPU rig does.
//!
//! The composer has two ways to draw a View. On the CPU path ([`Composer::set_gpu_views`] off) it rasterises the source
//! subtree itself and hands the renderer a picture. On the GPU path it hands the renderer the subtree as a
//! [`ViewScene`] and a layer that samples the texture the renderer draws from it. The CPU path is the reference: the
//! cases below build one world twice, draw the View both ways and compare the pictures pixel for pixel, within
//! [`TOLERANCE`] on every channel as the effect goldens do.
//!
//! A case with no perspective compares every pixel. A rotated or projected node has edges where the two rasterisers
//! may disagree by one pixel (the CPU tests a pixel centre against the node's bounds and samples the nearest texel; a
//! GPU interpolates and filters), so those cases allow a small share of the picture to differ and state the share.
//!
//! The GLES half of each case needs a surfaceless EGL context, which llvmpipe provides in CI: a machine without one
//! prints the reason and skips, as the renderer's own tests do. The absolute draw times are not what these tests are
//! about, so none is measured here: see `crates/gnoblin-render-software/tests/view_cost.rs`.

use gnoblin_render::{NodeSpec, Scene};
use gnoblin_render_frame::error::RenderError;
use gnoblin_render_gles::Gles;
use gnoblin_types::Vec3;

use super::*;

/// The most a channel of a pixel may differ between the two renderers.
const TOLERANCE: u8 = 3;

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const GREY: [u8; 4] = [128, 128, 128, 255];

/// The View of every case.
const VIEW: NodeId = NodeId::new(100);
/// The root of its source subtree.
const SOURCE: NodeId = NodeId::new(101);

/// A composer with an 800 by 600 output, drawn once so the output's first frame is not a case's subject.
fn composer() -> (Composer, OutputId) {
    let mut composer = Composer::new();
    let output = OutputId::new(0);
    composer.set_output(output, Rect::new(0, 0, 800, 600));
    composer.set_reduced_motion(true);
    composer.begin_frame();
    composer.end_frame();
    (composer, output)
}

/// A `buffer` picture of `size` pixels of `base` with an `accent` rectangle in its top left quarter, so a picture that is
/// flipped, mirrored or shifted differs from the original. The colours are straight alpha; the picture is premultiplied.
fn picture(size: (f32, f32), base: [u8; 4], accent: [u8; 4]) -> Vec<u8> {
    let (width, height) = (size.0 as u32, size.1 as u32);
    let premultiplied = |[r, g, b, a]: [u8; 4]| {
        let scale = |c: u8| (u16::from(c) * u16::from(a) / 255) as u8;
        [scale(r), scale(g), scale(b), a]
    };
    let mut bytes: Vec<u8> = [u32::from_le_bytes(*b"GBUF"), width, height, 0]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    for y in 0..height {
        for x in 0..width {
            let colour = if x < width / 2 && y < height / 2 { accent } else { base };
            bytes.extend_from_slice(&premultiplied(colour));
        }
    }
    bytes
}

/// Adds a `buffer` node `id` at `at` under `parent`, holding a picture of `base` and `accent`.
fn canvas(composer: &mut Composer, id: u64, parent: u64, at: Rect, base: [u8; 4], accent: [u8; 4]) {
    composer.with_scene(|scene| {
        let mut spec = NodeSpec::new(at);
        spec.parent = Some(NodeId::new(parent));
        scene.insert(NodeId::new(id), spec).expect("a buffer node");
        scene
            .set_class(NodeId::new(id), Some(member::class::BUFFER.to_owned()))
            .expect("the buffer's class");
        let pixels = picture((at.width as f32, at.height as f32), base, accent);
        scene.set_pixels(NodeId::new(id), pixels).expect("the buffer's picture");
    });
}

/// Adds a plain node `id` at `at` under `parent`.
fn plain(composer: &mut Composer, id: u64, parent: u64, at: Rect) {
    composer.with_scene(|scene| {
        let mut spec = NodeSpec::new(at);
        spec.parent = Some(NodeId::new(parent));
        scene.insert(NodeId::new(id), spec).expect("a plain node");
    });
}

/// Edits the visual transform of node `id`.
fn transform(composer: &mut Composer, id: u64, edit: impl FnOnce(&mut VisualTransform)) {
    composer.with_scene(|scene| {
        let mut transform = *scene.transform(NodeId::new(id)).expect("the node's transform");
        edit(&mut transform);
        scene
            .set_transform(NodeId::new(id), transform)
            .expect("the transform is set");
    });
}

/// Adds the source root (a plain node of `size`) and the View of it, `size` big at (10, 20) on the output.
fn view_of_source(composer: &mut Composer, size: Size) {
    composer.with_scene(|scene: &mut Scene| {
        scene
            .insert(SOURCE, NodeSpec::new(Rect::new(0, 0, size.width, size.height)))
            .expect("the source root");
    });
    view_of(composer, SOURCE, size);
}

/// Gives the View a camera node `projection` at `position`, with `numbers` on top of the defaults.
fn camera(composer: &mut Composer, projection: &str, position: Vec3, numbers: &[(&str, f64)]) {
    let camera = NodeId::new(102);
    composer.with_scene(|scene| {
        scene
            .insert(camera, NodeSpec::new(Rect::new(0, 0, 0, 0)))
            .expect("a camera node");
        scene
            .set_class(camera, Some("camera".to_owned()))
            .expect("the camera's class");
        scene
            .set_text(camera, "projection", projection.to_owned())
            .expect("the camera's projection");
        for (key, value) in numbers {
            scene.set_number(camera, key, *value).expect("a camera number");
        }
        let mut pose = *scene.transform(camera).expect("the camera's transform");
        pose.base.offset = position;
        scene.set_transform(camera, pose).expect("the camera's pose");
        scene.set_camera(VIEW, Some(camera)).expect("the view's camera");
    });
}

/// Draws a frame for `output`, which is when the composer draws its Views.
fn draw(composer: &mut Composer, output: OutputId) -> OutputFrame {
    composer.damage_output(output);
    composer.begin_frame();
    let mut frame = OutputFrame::new();
    composer.compose(output, &mut frame);
    composer.end_frame();
    frame
}

/// The same world on the CPU path and on the GPU path, each drawn once.
fn both(build: impl Fn(&mut Composer)) -> ((Composer, OutputId), (Composer, OutputId)) {
    let [cpu, gpu] = [false, true].map(|gpu| {
        let (mut composer, output) = composer();
        composer.set_gpu_views(gpu);
        build(&mut composer);
        draw(&mut composer, output);
        (composer, output)
    });
    (cpu, gpu)
}

/// The picture the CPU path drew for the View, the one a capture reads.
fn cpu_picture(composer: &Composer) -> Arc<Image> {
    composer
        .view_pictures()
        .into_iter()
        .find(|(view, _)| *view == VIEW)
        .expect("the CPU path drew the View")
        .1
}

/// The scene the GPU path made for the View.
fn scene_of(composer: &Composer) -> Arc<ViewScene> {
    composer
        .view_scenes()
        .into_iter()
        .find(|(view, _)| *view == VIEW)
        .expect("the GPU path made a scene for the View")
        .1
}

/// The GPU renderers a View is read back from: GLES where the machine has a surfaceless EGL context, and Vulkan where it is
/// built in and the machine has a device. A case runs on every renderer it has, so the two are held to the same pictures.
struct Readers {
    gles: Option<Gles>,
    #[cfg(feature = "vulkan")]
    vulkan: Option<gnoblin_render_vulkan::Vulkan>,
}

impl Readers {
    /// Every renderer's picture of `scene`, each with the name of the driver that drew it.
    fn pictures(&mut self, scene: &ViewScene, capture: bool) -> Result<Vec<(String, Image)>, RenderError> {
        let mut pictures = Vec::new();
        if let Some(gles) = self.gles.as_mut() {
            let driver = format!("GLES on {}", gles.driver());
            pictures.push((driver, gles.view_pixels(scene, capture)?));
        }
        #[cfg(feature = "vulkan")]
        if let Some(vulkan) = self.vulkan.as_mut() {
            let driver = format!("Vulkan on {}", vulkan.device().name);
            pictures.push((driver, vulkan.view_pixels(scene, capture)?));
        }
        Ok(pictures)
    }

    /// The picture the cases compare with the CPU's. When both renderers drew it, they must agree with each other: a case
    /// that is exact on the CPU path is then exact on both.
    fn view_pixels(&mut self, scene: &ViewScene, capture: bool) -> Result<Image, RenderError> {
        let mut pictures = self.pictures(scene, capture)?.into_iter();
        let Some((first_driver, first)) = pictures.next() else {
            return Err(RenderError::Unsupported);
        };
        for (driver, other) in pictures {
            assert_eq!(
                differing(&first, &other),
                0,
                "{driver} draws a different picture from {first_driver} (more than {TOLERANCE} on some channel)"
            );
        }
        Ok(first)
    }
}

/// The renderers this machine has, or a printed reason for each it lacks. `None` when it has none.
fn readers() -> Option<Readers> {
    let gles = match Gles::new(Size::new(8, 8)) {
        Ok(renderer) => Some(renderer),
        Err(error) => {
            println!("skipping the GLES half of the case: {error} (no surfaceless EGL context on this machine)");
            None
        }
    };
    #[cfg(feature = "vulkan")]
    let vulkan = match gnoblin_render_vulkan::Vulkan::new(Size::new(8, 8)) {
        Ok(renderer) => Some(renderer),
        Err(error) => {
            println!("skipping the Vulkan half of the case: {error} (no Vulkan device on this machine)");
            None
        }
    };
    #[cfg(feature = "vulkan")]
    let any = gles.is_some() || vulkan.is_some();
    #[cfg(not(feature = "vulkan"))]
    let any = gles.is_some();
    any.then_some(Readers {
        gles,
        #[cfg(feature = "vulkan")]
        vulkan,
    })
}

/// How many pixels of two pictures differ by more than [`TOLERANCE`] on some channel.
fn differing(cpu: &Image, gpu: &Image) -> usize {
    assert_eq!(cpu.size(), gpu.size(), "the two pictures are the same size");
    let size = cpu.size();
    (0..size.height as i32)
        .flat_map(|y| (0..size.width as i32).map(move |x| (x, y)))
        .filter(|(x, y)| {
            let (a, b) = (
                cpu.colour_at(*x, *y).expect("a CPU pixel"),
                gpu.colour_at(*x, *y).expect("a GPU pixel"),
            );
            a.iter().zip(b).any(|(a, b)| a.abs_diff(b) > TOLERANCE)
        })
        .count()
}

/// Builds the world, draws the View both ways and asserts that at most `share` of the picture's pixels differ, on every GPU
/// renderer this machine has.
fn assert_parity(name: &str, share: f64, build: impl Fn(&mut Composer)) {
    let (cpu, gpu) = both(build);
    let Some(mut reader) = readers() else {
        return;
    };
    let expected = cpu_picture(&cpu.0);
    let drawn = reader
        .pictures(&scene_of(&gpu.0), false)
        .expect("the GPU renderers draw the scene");
    let total = expected.size().width as usize * expected.size().height as usize;
    for (driver, picture) in drawn {
        let wrong = differing(&expected, &picture);
        assert!(
            wrong as f64 <= share * total as f64,
            "{name}: {wrong} of {total} pixels differ by more than {TOLERANCE} (allowed {share}) on {driver}"
        );
    }
}

const FLAT: Size = Size::new(80, 60);

#[test]
fn canvases_stacked_in_a_flat_view_match_the_cpu_rig_exactly() {
    assert_parity("two canvases", 0.0, |composer| {
        view_of_source(composer, FLAT);
        canvas(composer, 1, 101, Rect::new(2, 2, 40, 30), RED, BLUE);
        canvas(composer, 2, 101, Rect::new(30, 20, 40, 30), GREEN, BLUE);
    });
}

#[test]
fn a_nodes_opacity_blends_the_same_way() {
    assert_parity("opacity", 0.0, |composer| {
        view_of_source(composer, FLAT);
        canvas(composer, 1, 101, Rect::new(2, 2, 40, 30), RED, BLUE);
        canvas(composer, 2, 101, Rect::new(30, 20, 40, 30), GREEN, BLUE);
        transform(composer, 2, |transform| transform.opacity = 0.5);
        // The opacity of a parent multiplies into its children.
        plain(composer, 3, 101, Rect::new(0, 0, 80, 60));
        canvas(composer, 4, 3, Rect::new(50, 0, 30, 20), BLUE, RED);
        transform(composer, 3, |transform| transform.opacity = 0.25);
    });
}

/// A `filter` blur on a node of the source is drawn by the GPU renderers' View path as the CPU rig draws it: the
/// blur must not be dropped there. The radius is wide enough for the program to reduce the picture, so the reduce and
/// the spline are compared too.
#[test]
fn a_filter_blur_in_a_view_blurs_the_same_way() {
    assert_parity("filter blur", 0.02, |composer| {
        view_of_source(composer, FLAT);
        canvas(composer, 1, 101, Rect::new(10, 10, 40, 30), RED, BLUE);
        composer.with_scene(|scene| {
            let mut effects = gnoblin_render::Effects::new();
            effects
                .push(gnoblin_render::Pass::Filter(gnoblin_render::FilterParams {
                    blur: 12.0,
                    ..gnoblin_render::FilterParams::IDENTITY
                }))
                .expect("a filter pass");
            scene.set_effects(NodeId::new(1), effects).expect("the filter blur");
        });
    });
}

#[test]
fn a_clipping_ancestor_keeps_its_children_to_its_rectangle() {
    assert_parity("clip", 0.0, |composer| {
        view_of_source(composer, FLAT);
        plain(composer, 1, 101, Rect::new(15, 10, 40, 30));
        composer.with_scene(|scene| scene.set_clip(NodeId::new(1), true).expect("the clip"));
        // The child is bigger than its clipping parent on every side.
        canvas(composer, 2, 1, Rect::new(-10, -10, 80, 60), RED, BLUE);
        // And a nested clip cuts the first further.
        plain(composer, 3, 1, Rect::new(20, 0, 30, 20));
        composer.with_scene(|scene| scene.set_clip(NodeId::new(3), true).expect("the nested clip"));
        canvas(composer, 4, 3, Rect::new(-5, -5, 60, 40), GREEN, BLUE);
    });
}

#[test]
fn a_child_that_paints_behind_its_parent_is_drawn_first() {
    assert_parity("behind", 0.0, |composer| {
        view_of_source(composer, FLAT);
        canvas(composer, 1, 101, Rect::new(10, 10, 40, 30), RED, BLUE);
        canvas(composer, 2, 1, Rect::new(-5, -5, 30, 20), GREEN, BLUE);
        composer.with_scene(|scene| scene.set_behind(NodeId::new(2), true).expect("behind"));
        // A sibling after it is above both.
        canvas(composer, 3, 101, Rect::new(35, 25, 30, 20), BLUE, GREEN);
    });
}

#[test]
fn an_invisible_node_and_a_node_of_no_opacity_take_their_subtrees_with_them() {
    assert_parity("hidden", 0.0, |composer| {
        view_of_source(composer, FLAT);
        plain(composer, 1, 101, Rect::new(0, 0, 80, 60));
        canvas(composer, 2, 1, Rect::new(0, 0, 40, 30), RED, BLUE);
        composer.with_scene(|scene| scene.set_visible(NodeId::new(1), false).expect("hidden"));
        plain(composer, 3, 101, Rect::new(0, 0, 80, 60));
        canvas(composer, 4, 3, Rect::new(40, 30, 40, 30), GREEN, BLUE);
        transform(composer, 3, |transform| transform.opacity = 0.0);
        canvas(composer, 5, 101, Rect::new(40, 0, 20, 20), BLUE, GREEN);
    });
}

/// Adds window 1 at `at`, its picture a repeating run of four colours, and returns its node (which a frame makes).
fn window(composer: &mut Composer, at: Rect) -> NodeId {
    let window = WindowId::new(1);
    composer.insert_window(window, at);
    let size = at.size();
    composer.set_window_content(
        window,
        Some(Content {
            src: RectF::new(0.0, 0.0, f64::from(size.width), f64::from(size.height)),
            size,
            transform: Transform::Normal,
        }),
    );
    let pixels = [RED, GREEN, BLUE, GREY]
        .iter()
        .cycle()
        .take(size.width as usize * size.height as usize)
        .flatten()
        .copied()
        .collect();
    composer.set_window_source(
        window,
        Some(SurfaceSource::Snapshot(Arc::new(
            Image::new(size, size.width as usize * 4, pixels).expect("an image of the window's size"),
        ))),
    );
    // The window's node exists from the next frame.
    composer.begin_frame();
    composer.end_frame();
    composer.window_node(window).expect("the window's node")
}

/// Gives window 1 a buffer of `size` pixels over its whole geometry, its picture the run of four colours [`window`]
/// gives it: a client's buffer for an output of another scale.
fn set_window_buffer(composer: &mut Composer, size: Size) {
    let window = WindowId::new(1);
    let geometry = composer
        .window_node(window)
        .and_then(|node| composer.with_scene(|scene| scene.bounds(node)));
    let geometry = geometry.expect("the window's node");
    composer.set_window_content(
        window,
        Some(Content {
            src: RectF::new(0.0, 0.0, f64::from(size.width), f64::from(size.height)),
            size: geometry.size(),
            transform: Transform::Normal,
        }),
    );
    let pixels = [RED, GREEN, BLUE, GREY]
        .iter()
        .cycle()
        .take(size.width as usize * size.height as usize)
        .flatten()
        .copied()
        .collect();
    composer.set_window_source(
        window,
        Some(SurfaceSource::Snapshot(Arc::new(
            Image::new(size, size.width as usize * 4, pixels).expect("an image of the buffer's size"),
        ))),
    );
}

/// Adds the View, `size` big at (10, 20), of `source`.
fn view_of(composer: &mut Composer, source: NodeId, size: Size) {
    composer.with_scene(|scene| {
        scene
            .insert(VIEW, NodeSpec::new(Rect::new(10, 20, size.width, size.height)))
            .expect("the view");
        scene
            .set_class(VIEW, Some("view".to_owned()))
            .expect("the view's class");
        scene.set_source(VIEW, Some(source)).expect("the view's source");
    });
}

/// Adds a 40 by 30 window whose buffer cycles red, green, blue and grey pixel by pixel, and the View of it at (10, 20),
/// with the window's node hidden first when `hidden` is set, as the std library hides a window on a workspace no output
/// shows.
fn window_in_a_view(composer: &mut Composer, hidden: bool) {
    let node = window(composer, Rect::new(0, 0, 40, 30));
    if hidden {
        composer.with_scene(|scene| scene.set_visible(node, false).expect("the window is hidden"));
    }
    view_of(composer, node, Size::new(40, 30));
}

#[test]
fn a_window_in_the_source_is_drawn_from_its_buffer() {
    assert_parity("window", 0.0, |composer| window_in_a_view(composer, false));
}

/// A window on a workspace no output shows is hidden; an overview or a window switcher that shows it in a View still
/// draws its last buffer, on the CPU path and on every GPU renderer alike.
#[test]
fn a_hidden_window_in_a_view_is_drawn_from_its_last_buffer() {
    let (mut cpu, _) = both(|composer| window_in_a_view(composer, true));
    let node = cpu.0.window_node(WindowId::new(1)).expect("the window's node");
    let hidden = cpu.0.with_scene(|scene| scene.visible(node));
    assert_eq!(hidden, Some(false), "the window is still hidden in its own place");
    let picture = cpu_picture(&cpu.0);
    let shown = picture.colour_at(0, 0).expect("the picture's first pixel");
    assert_eq!(shown, RED, "the View draws the hidden window's first pixel");
    let visible = both(|composer| window_in_a_view(composer, false));
    assert_eq!(
        differing(&picture, &cpu_picture(&visible.0.0)),
        0,
        "the hidden window is drawn exactly as a shown one"
    );
    assert_parity("hidden window", 0.0, |composer| window_in_a_view(composer, true));
}

#[test]
fn a_rotated_node_matches_the_cpu_rig_but_for_its_edges() {
    assert_parity("rotated about z", 0.03, |composer| {
        view_of_source(composer, FLAT);
        canvas(composer, 1, 101, Rect::new(20, 15, 40, 30), RED, BLUE);
        transform(composer, 1, |transform| {
            transform.base.rotation.z = 20.0_f64.to_radians()
        });
    });
}

#[test]
fn a_perspective_camera_matches_the_cpu_rig_but_for_edges() {
    assert_parity("perspective", 0.03, |composer| {
        view_of_source(composer, FLAT);
        canvas(composer, 1, 101, Rect::new(10, 10, 60, 40), RED, BLUE);
        transform(composer, 1, |transform| {
            transform.base.rotation.y = 30.0_f64.to_radians()
        });
        camera(
            composer,
            "perspective",
            Vec3 {
                x: 40.0,
                y: 30.0,
                z: 120.0,
            },
            &[],
        );
    });
}

#[test]
fn a_stereo_camera_matches_the_cpu_rig_but_for_edges() {
    assert_parity("stereo", 0.03, |composer| {
        view_of_source(composer, Size::new(80, 40));
        canvas(composer, 1, 101, Rect::new(10, 5, 60, 30), RED, BLUE);
        camera(
            composer,
            "stereo",
            Vec3 {
                x: 40.0,
                y: 20.0,
                z: 100.0,
            },
            &[],
        );
    });
}

#[test]
fn a_blank_rig_is_blank_on_both_paths() {
    assert_parity("blank", 0.0, |composer| {
        view_of_source(composer, FLAT);
        canvas(composer, 1, 101, Rect::new(2, 2, 40, 30), RED, BLUE);
        // A frustum that is not one.
        camera(
            composer,
            "perspective",
            Vec3 {
                x: 40.0,
                y: 30.0,
                z: 100.0,
            },
            &[
                ("fov_left", 10.0),
                ("fov_right", -10.0),
                ("fov_up", 10.0),
                ("fov_down", -10.0),
            ],
        );
    });
}

/// The world of the secure cases: the red canvas (node 1) is secure, the green one (node 2) is not.
fn secure_world(composer: &mut Composer) {
    view_of_source(composer, FLAT);
    canvas(composer, 1, 101, Rect::new(2, 2, 40, 30), RED, BLUE);
    canvas(composer, 2, 101, Rect::new(30, 20, 40, 30), GREEN, BLUE);
    composer.with_scene(|scene| {
        scene
            .set_value(NodeId::new(1), "secure", TreeValue::Bool(true))
            .expect("the secure value")
    });
}

#[test]
fn a_secure_node_is_masked_in_the_capture_variant_exactly_as_on_the_cpu() {
    let (cpu, gpu) = both(secure_world);
    let scene = scene_of(&gpu.0);
    assert!(
        scene.has_capture_variant(),
        "a secure node gives the scene a capture variant"
    );
    let Some(mut reader) = readers() else {
        return;
    };
    let expected = cpu_picture(&cpu.0);
    let capture = reader.view_pixels(&scene, true).expect("the capture variant is drawn");
    assert_eq!(
        differing(&expected, &capture),
        0,
        "the capture variant is the CPU's redacted picture"
    );
    assert_eq!(capture.colour_at(10, 10), Some(GREY), "the secure node is the mask");
    assert_eq!(capture.colour_at(60, 45), Some(GREEN), "the node beside it is drawn");
    let display = reader.view_pixels(&scene, false).expect("the display variant is drawn");
    assert_eq!(
        display.colour_at(10, 10),
        Some(RED_ACCENTED),
        "the display shows the node"
    );
}

/// The pixel of the red canvas (node 1) at (10, 10) of the picture: inside its blue accent, which covers the top left
/// quarter of the canvas.
const RED_ACCENTED: [u8; 4] = BLUE;

#[test]
fn omitting_a_secure_node_leaves_what_lies_beneath_it_in_both_variants_alike() {
    let build = |composer: &mut Composer| {
        composer.set_secure_treatment(SecureTreatment::Omit);
        secure_world(composer);
    };
    let (cpu, gpu) = both(build);
    let Some(mut reader) = readers() else {
        return;
    };
    let capture = reader.view_pixels(&scene_of(&gpu.0), true).expect("drawn");
    assert_eq!(differing(&cpu_picture(&cpu.0), &capture), 0);
    assert_eq!(
        capture.colour_at(10, 10),
        Some([0, 0, 0, 255]),
        "an omitted node shows the View's black"
    );
}

#[test]
fn a_gpu_view_is_a_scene_and_a_texture_layer_not_a_picture() {
    let (mut composer, output) = composer();
    composer.set_gpu_views(true);
    view_of_source(&mut composer, FLAT);
    canvas(&mut composer, 1, 101, Rect::new(2, 2, 40, 30), RED, BLUE);
    let frame = draw(&mut composer, output);

    assert!(
        composer.view_pictures().is_empty(),
        "the composer drew no picture on the CPU"
    );
    assert!(composer.has_view_scene(VIEW));
    let layers: Vec<&Surface> = frame
        .layers()
        .iter()
        .filter_map(|layer| match layer {
            Layer::Surface(surface) => Some(surface),
            _ => None,
        })
        .filter(|surface| matches!(surface.source, SurfaceSource::View(_)))
        .collect();
    assert_eq!(layers.len(), 1, "one layer samples the View's texture");
    assert_eq!(layers[0].dst, Rect::new(10, 20, 80, 60), "where the View sits");
    assert!(
        matches!(&layers[0].source, SurfaceSource::View(texture) if texture.id == VIEW.get()),
        "and names the View"
    );
    assert_eq!(
        frame.view_scenes().len(),
        1,
        "the frame carries the scene the texture is drawn from"
    );
    assert_eq!(frame.live_views(), &[VIEW.get()]);
}

#[test]
fn a_gpu_view_off_the_output_is_alive_but_not_in_the_frame() {
    let (mut composer, output) = composer();
    composer.set_gpu_views(true);
    view_of_source(&mut composer, FLAT);
    canvas(&mut composer, 1, 101, Rect::new(2, 2, 40, 30), RED, BLUE);
    composer.with_scene(|scene| {
        let mut transform = *scene.transform(VIEW).expect("the view's transform");
        transform.base.offset = Vec3 {
            x: 5000.0,
            y: 5000.0,
            z: 0.0,
        };
        scene.set_transform(VIEW, transform).expect("moved away");
    });
    let frame = draw(&mut composer, output);
    assert!(
        frame.view_scenes().is_empty(),
        "a View on no part of the output is not drawn for it"
    );
    assert_eq!(frame.live_views(), &[VIEW.get()], "but the renderer keeps its texture");
    assert_eq!(
        composer.view_scenes().len(),
        1,
        "and a consumer that reads it finds the scene"
    );
}

#[test]
fn a_scene_keeps_its_revision_until_the_view_is_drawn_again() {
    let (mut composer, output) = composer();
    composer.set_gpu_views(true);
    view_of_source(&mut composer, FLAT);
    canvas(&mut composer, 1, 101, Rect::new(2, 2, 40, 30), RED, BLUE);
    draw(&mut composer, output);
    let first = scene_of(&composer);
    draw(&mut composer, output);
    assert!(
        Arc::ptr_eq(&first, &scene_of(&composer)),
        "a frame that changes nothing in the View keeps the scene, so the renderer draws nothing"
    );
    composer.with_scene(|scene| {
        scene
            .set_pixels(NodeId::new(1), picture((40.0, 30.0), GREEN, BLUE))
            .expect("the buffer's picture")
    });
    draw(&mut composer, output);
    let second = scene_of(&composer);
    assert!(
        second.revision() > first.revision(),
        "a change in the source is a new revision"
    );
}

#[test]
fn a_gpu_view_obeys_its_fps_like_a_cpu_one() {
    let (mut composer, output) = composer();
    composer.set_gpu_views(true);
    view_of_source(&mut composer, FLAT);
    canvas(&mut composer, 1, 101, Rect::new(2, 2, 40, 30), RED, BLUE);
    composer.with_scene(|scene| {
        scene
            .set_value(VIEW, "fps", TreeValue::Uint(10))
            .expect("the view's fps")
    });
    draw(&mut composer, output);
    let first = scene_of(&composer).revision();
    let repaint = |composer: &mut Composer, colour: [u8; 4]| {
        composer.with_scene(|scene| {
            scene
                .set_pixels(NodeId::new(1), picture((40.0, 30.0), colour, BLUE))
                .expect("the buffer's picture")
        });
    };
    repaint(&mut composer, GREEN);
    composer.advance_motion(20);
    draw(&mut composer, output);
    assert_eq!(
        scene_of(&composer).revision(),
        first,
        "a change inside the 100 ms slot waits"
    );
    composer.advance_motion(100);
    draw(&mut composer, output);
    assert!(
        scene_of(&composer).revision() > first,
        "and is drawn when the slot ends"
    );
}

#[test]
fn a_view_with_no_source_or_a_destroyed_one_has_no_scene() {
    let (mut composer, output) = composer();
    composer.set_gpu_views(true);
    composer.with_scene(|scene| {
        scene
            .insert(VIEW, NodeSpec::new(Rect::new(10, 20, 80, 60)))
            .expect("a view");
        scene.set_class(VIEW, Some("view".to_owned())).expect("the class");
    });
    let frame = draw(&mut composer, output);
    assert!(!composer.has_view_scene(VIEW), "a View without a source draws nothing");
    assert!(frame.view_scenes().is_empty());
    assert!(frame.live_views().is_empty(), "and holds no texture");

    composer.with_scene(|scene| {
        scene
            .insert(NodeId::new(1), NodeSpec::new(Rect::new(0, 0, 80, 60)))
            .expect("a source node")
    });
    composer.with_scene(|scene| scene.set_source(VIEW, Some(NodeId::new(1))).expect("a source"));
    draw(&mut composer, output);
    assert!(composer.has_view_scene(VIEW));
    composer.with_scene(|scene| {
        scene.remove(NodeId::new(1)).expect("the source is destroyed");
    });
    let frame = draw(&mut composer, output);
    assert!(
        !composer.has_view_scene(VIEW),
        "a destroyed source leaves the View with no picture"
    );
    assert!(frame.live_views().is_empty(), "so the renderer gives its texture back");
}

#[test]
fn a_destroyed_view_leaves_the_live_list() {
    let (mut composer, output) = composer();
    composer.set_gpu_views(true);
    view_of_source(&mut composer, FLAT);
    draw(&mut composer, output);
    assert_eq!(draw(&mut composer, output).live_views(), &[VIEW.get()]);
    composer.with_scene(|scene| {
        scene.remove(VIEW).expect("the View is destroyed");
    });
    assert!(draw(&mut composer, output).live_views().is_empty());
    assert!(composer.view_scenes().is_empty());
}

#[test]
fn a_view_of_no_size_or_too_big_a_size_draws_nothing_on_either_path() {
    for gpu in [false, true] {
        for size in [
            Size::new(0, 30),
            Size::new(30, 0),
            Size::new(gnoblin_render_frame::view_scene::MAX_SIDE + 1, 4),
            Size::new(
                gnoblin_render_frame::view_scene::MAX_SIDE,
                gnoblin_render_frame::view_scene::MAX_SIDE,
            ),
        ] {
            let (mut composer, output) = composer();
            composer.set_gpu_views(gpu);
            view_of_source(&mut composer, size);
            let frame = draw(&mut composer, output);
            assert!(
                composer.view_pictures().is_empty() && composer.view_scenes().is_empty(),
                "a View of {size:?} has no picture (gpu: {gpu})"
            );
            assert!(
                !frame
                    .layers()
                    .iter()
                    .any(|layer| matches!(layer, Layer::Surface(surface) if !matches!(surface.source, SurfaceSource::Buffer(_)))),
                "and no layer"
            );
            assert!(frame.view_scenes().is_empty(), "and no scene (gpu: {gpu})");
        }
    }
}

#[test]
fn a_view_at_the_largest_size_is_still_drawn() {
    let (mut composer, output) = composer();
    composer.set_gpu_views(true);
    let size = Size::new(gnoblin_render_frame::view_scene::MAX_SIDE, 4096);
    view_of_source(&mut composer, size);
    draw(&mut composer, output);
    assert!(composer.has_view_scene(VIEW), "a picture the cap allows is described");
}

#[test]
fn turning_the_gpu_path_on_or_off_draws_the_views_again_in_the_other_form() {
    let (mut composer, output) = composer();
    view_of_source(&mut composer, FLAT);
    canvas(&mut composer, 1, 101, Rect::new(2, 2, 40, 30), RED, BLUE);
    draw(&mut composer, output);
    assert_eq!(composer.view_pictures().len(), 1);
    composer.set_gpu_views(true);
    draw(&mut composer, output);
    assert!(composer.view_pictures().is_empty());
    assert!(composer.has_view_scene(VIEW));
    composer.set_gpu_views(false);
    draw(&mut composer, output);
    assert_eq!(composer.view_pictures().len(), 1);
    assert!(!composer.has_view_scene(VIEW));
}

/// A View under a perspective `camera` node is drawn through its matrix on either path, as a canvas there is; under an
/// orthographic camera it is a flat rectangle again. The View's picture was once always drawn flat, so a View on a cube
/// face lay flat on the screen.
#[test]
fn a_view_in_a_perspective_space_is_placed_by_its_matrix_on_either_path() {
    const SPACE: NodeId = NodeId::new(103);
    for gpu in [false, true] {
        let (mut composer, output) = composer();
        composer.set_gpu_views(gpu);
        composer.with_scene(|scene| {
            scene
                .insert(SPACE, NodeSpec::new(Rect::new(0, 0, 800, 600)))
                .expect("a camera node");
            scene.set_class(SPACE, Some("camera".to_owned())).expect("its class");
            scene
                .insert(SOURCE, NodeSpec::new(Rect::new(0, 0, FLAT.width, FLAT.height)))
                .expect("the source root");
            let mut spec = NodeSpec::new(Rect::new(10, 20, FLAT.width, FLAT.height));
            spec.parent = Some(SPACE);
            scene.insert(VIEW, spec).expect("the view, in the camera's space");
            scene
                .set_class(VIEW, Some("view".to_owned()))
                .expect("the view's class");
            scene.set_source(VIEW, Some(SOURCE)).expect("the view's source");
        });
        canvas(&mut composer, 1, 101, Rect::new(2, 2, 40, 30), RED, BLUE);
        let placed = |frame: &OutputFrame| {
            frame
                .layers()
                .iter()
                .filter_map(|layer| match layer {
                    Layer::Surface(surface) if surface.model.is_some() => Some(surface.dst.size()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let flat = draw(&mut composer, output);
        assert!(
            placed(&flat).is_empty(),
            "gpu {gpu}: an orthographic camera draws the View flat"
        );

        composer.with_scene(|scene| {
            scene
                .set_value(SPACE, "projection", TreeValue::Text("perspective".to_owned()))
                .expect("the projection")
        });
        let frame = draw(&mut composer, output);
        assert_eq!(
            placed(&frame),
            vec![FLAT],
            "gpu {gpu}: the View's picture is the one layer a matrix places"
        );
    }
}

/// A View on a turned face of a perspective space (the cube plugin's shape) lands where a buffer of its size in its place
/// does: both are quads of the face's plane, placed by the same matrices.
#[test]
fn a_view_on_a_turned_parent_lands_where_a_buffer_in_its_place_does() {
    const SPACE: NodeId = NodeId::new(103);
    let (face, twin) = (110, 111);
    let (mut composer, output) = composer();
    composer.set_gpu_views(true);
    composer.with_scene(|scene| {
        scene
            .insert(SPACE, NodeSpec::new(Rect::new(0, 0, 800, 600)))
            .expect("a camera node");
        scene.set_class(SPACE, Some("camera".to_owned())).expect("its class");
        scene
            .set_text(SPACE, "projection", "perspective".to_owned())
            .expect("the projection");
        scene
            .insert(SOURCE, NodeSpec::new(Rect::new(0, 0, FLAT.width, FLAT.height)))
            .expect("the source root");
    });
    canvas(&mut composer, 1, SOURCE.get(), Rect::new(2, 2, 40, 30), RED, BLUE);
    canvas(&mut composer, face, SPACE.get(), Rect::new(0, 0, 800, 600), GREY, GREY);
    canvas(
        &mut composer,
        twin,
        face,
        Rect::new(0, 0, FLAT.width, FLAT.height),
        GREEN,
        GREEN,
    );
    composer.with_scene(|scene| {
        let mut spec = NodeSpec::new(Rect::new(0, 0, FLAT.width, FLAT.height));
        spec.parent = Some(NodeId::new(face));
        scene.insert(VIEW, spec).expect("the view, on the face");
        scene
            .set_class(VIEW, Some("view".to_owned()))
            .expect("the view's class");
        scene.set_source(VIEW, Some(SOURCE)).expect("the view's source");
    });
    transform(&mut composer, face, |pose| {
        pose.base.offset = Vec3::new(240.0, 0.0, -150.0);
        pose.base.rotation = Vec3::new(0.0, 0.7, 0.0);
    });
    for node in [VIEW.get(), twin] {
        transform(&mut composer, node, |pose| {
            pose.base.offset = Vec3::new(300.0, 120.0, 1.0)
        });
    }
    let frame = draw(&mut composer, output);
    // Where the layer's quad lands on the output: its four corners after the perspective divide.
    let corners = |pick: &dyn Fn(&Surface) -> bool| -> Vec<(i64, i64)> {
        let surface = frame
            .layers()
            .iter()
            .find_map(|layer| match layer {
                Layer::Surface(surface) if pick(surface) => Some(surface),
                _ => None,
            })
            .expect("the layer");
        let model = surface.model.as_ref().expect("a matrix places the layer");
        let (width, height) = (f64::from(surface.dst.width), f64::from(surface.dst.height));
        [(0.0, 0.0), (width, 0.0), (0.0, height), (width, height)]
            .iter()
            .map(|(x, y)| {
                let [px, py, _, w] = model.matrix.apply([*x, *y, 0.0, 1.0]);
                ((px / w).round() as i64, (py / w).round() as i64)
            })
            .collect()
    };
    let view = corners(&|surface| matches!(surface.source, SurfaceSource::View(_)));
    let buffer = corners(&|surface| {
        !matches!(surface.source, SurfaceSource::View(_)) && surface.dst.size() == FLAT && surface.model.is_some()
    });
    assert_eq!(view, buffer, "the View's picture lies where the buffer does");
}

/// On GLES pixels: a View and a buffer on the far half of a turned opaque face, one pixel in front of it, are drawn in
/// front of it and over the same columns. Before the face wrote depth, the layers were drawn from the back by their
/// middles, and a face whose middle is nearer than theirs was drawn over them: a cube's face hid its far windows.
#[test]
fn a_view_on_the_far_half_of_a_turned_opaque_face_is_drawn_in_front_of_it() {
    const SPACE: NodeId = NodeId::new(103);
    let (face, twin) = (110, 111);
    let size = Size::new(800, 600);
    let Ok(mut gles) = Gles::new(size) else {
        eprintln!("no GLES context: skipped");
        return;
    };
    let (mut composer, output) = composer();
    composer.set_gpu_views(true);
    composer.with_scene(|scene| {
        scene
            .insert(SPACE, NodeSpec::new(Rect::new(0, 0, 800, 600)))
            .expect("a camera node");
        scene.set_class(SPACE, Some("camera".to_owned())).expect("its class");
        scene
            .set_text(SPACE, "projection", "perspective".to_owned())
            .expect("the projection");
        scene
            .insert(SOURCE, NodeSpec::new(Rect::new(0, 0, FLAT.width, FLAT.height)))
            .expect("the source root");
    });
    canvas(&mut composer, face, SPACE.get(), Rect::new(0, 0, 800, 600), GREY, GREY);
    canvas(
        &mut composer,
        1,
        SOURCE.get(),
        Rect::new(0, 0, FLAT.width, FLAT.height),
        RED,
        RED,
    );
    canvas(
        &mut composer,
        twin,
        face,
        Rect::new(0, 0, FLAT.width, FLAT.height),
        GREEN,
        GREEN,
    );
    composer.with_scene(|scene| {
        let mut spec = NodeSpec::new(Rect::new(0, 0, FLAT.width, FLAT.height));
        spec.parent = Some(NodeId::new(face));
        scene.insert(VIEW, spec).expect("the view, on the face");
        scene
            .set_class(VIEW, Some("view".to_owned()))
            .expect("the view's class");
        scene.set_source(VIEW, Some(SOURCE)).expect("the view's source");
    });
    transform(&mut composer, face, |pose| {
        pose.base.offset = Vec3::new(240.0, 0.0, -150.0);
        pose.base.rotation = Vec3::new(0.0, 0.7, 0.0);
    });
    // On the face's far half, one above the other: a turn about the vertical axis moves both alike across the output.
    transform(&mut composer, VIEW.get(), |pose| {
        pose.base.offset = Vec3::new(600.0, 100.0, 1.0)
    });
    transform(&mut composer, twin, |pose| {
        pose.base.offset = Vec3::new(600.0, 300.0, 1.0)
    });
    // The source itself is off the output, so only the View shows its colour (a View draws its source from the source's
    // own plane, whatever the source's offset).
    transform(&mut composer, SOURCE.get(), |pose| {
        pose.base.offset = Vec3::new(5000.0, 5000.0, 0.0)
    });
    let frame = draw(&mut composer, output);
    gles.draw(&frame, Scale::IDENTITY).expect("the frame is drawn");
    let image = gles.capture(false).expect("the output is read");
    // The columns where `colour` is drawn, from the first to the last.
    let columns = |colour: [u8; 4]| {
        let hits: Vec<i32> = (0..size.width as i32)
            .filter(|x| (0..size.height as i32).any(|y| image.colour_at(*x, y) == Some(colour)))
            .collect();
        Some((*hits.first()?, *hits.last()?))
    };
    let face_columns = columns(GREY).expect("the face is drawn");
    let view = columns(RED).expect("the View's picture is drawn in front of the face");
    let buffer = columns(GREEN).expect("the buffer is drawn in front of the face");
    assert!(
        view.0.abs_diff(buffer.0) <= 1 && view.1.abs_diff(buffer.1) <= 1,
        "the View's picture spans columns {view:?}, the buffer in its place {buffer:?}"
    );
    assert!(
        face_columns.0 < view.0 && view.1 < face_columns.1,
        "both lie on the face, {face_columns:?}"
    );
}

/// The cube plugin's scene, turned part of the way between two faces: a perspective `camera` node over the output, four
/// opaque faces the output's size standing round a vertical axis behind it, each with a window-sized buffer a pixel in
/// front of it, and a View on the face coming into sight. `turn` is the cube's turn in degrees.
fn turned_cube(composer: &mut Composer, turn: f64) {
    const SPACE: NodeId = NodeId::new(103);
    const COLOURS: [([u8; 4], [u8; 4]); 4] = [
        ([200, 60, 60, 255], [240, 200, 200, 255]),
        ([60, 160, 60, 255], [200, 240, 200, 255]),
        ([60, 60, 200, 255], [200, 200, 240, 255]),
        ([200, 160, 40, 255], [250, 230, 180, 255]),
    ];
    let (width, height) = (800.0_f64, 600.0_f64);
    let fov = 50.0_f64;
    // As the plugin places them (`plugins/cube/src/geometry.rs`): four faces round an axis half a face behind the output,
    // the whole cube pushed back by 0.4 of the output's width.
    let apothem = width / 2.0;
    let back = 0.4 * width;
    let eye = (height / 2.0) / (fov.to_radians() / 2.0).tan();
    composer.with_scene(|scene| {
        scene
            .insert(SPACE, NodeSpec::new(Rect::new(0, 0, 800, 600)))
            .expect("a camera node");
        scene.set_class(SPACE, Some("camera".to_owned())).expect("its class");
        scene
            .set_text(SPACE, "projection", "perspective".to_owned())
            .expect("the projection");
        for (key, value) in [
            ("fov", fov),
            ("near", 10.0),
            ("far", eye + 2.0 * apothem + back + width),
        ] {
            scene.set_number(SPACE, key, value).expect("a camera number");
        }
        scene
            .insert(SOURCE, NodeSpec::new(Rect::new(0, 0, FLAT.width, FLAT.height)))
            .expect("the source root");
    });
    canvas(
        composer,
        1,
        SOURCE.get(),
        Rect::new(0, 0, FLAT.width, FLAT.height),
        GREEN,
        BLUE,
    );
    for (rank, (face, window)) in COLOURS.iter().enumerate() {
        let id = 110 + rank as u64;
        canvas(composer, id, SPACE.get(), Rect::new(0, 0, 800, 600), *face, *face);
        canvas(
            composer,
            120 + rank as u64,
            id,
            Rect::new(0, 0, 300, 200),
            *window,
            GREY,
        );
        transform(composer, 120 + rank as u64, |pose| {
            pose.base.offset = Vec3::new(100.0, 80.0, 1.0)
        });
        let rotation = (rank as f64 * 90.0 + turn).to_radians();
        transform(composer, id, |pose| {
            pose.base.offset = Vec3::new(apothem * rotation.sin(), 0.0, apothem * rotation.cos() - apothem - back);
            pose.base.rotation = Vec3::new(0.0, rotation, 0.0);
        });
    }
    // The View stands on the face before the front one, the face a turn to the right brings into sight.
    composer.with_scene(|scene| {
        let mut spec = NodeSpec::new(Rect::new(0, 0, FLAT.width * 3, FLAT.height * 3));
        spec.parent = Some(NodeId::new(113));
        scene.insert(VIEW, spec).expect("the view, on a face");
        scene
            .set_class(VIEW, Some("view".to_owned()))
            .expect("the view's class");
        scene.set_source(VIEW, Some(SOURCE)).expect("the view's source");
    });
    transform(composer, VIEW.get(), |pose| {
        pose.base.offset = Vec3::new(450.0, 320.0, 1.0)
    });
    let centre = Vec3::new(f64::from(FLAT.width) / 2.0, f64::from(FLAT.height) / 2.0, 100.0);
    camera(composer, "orthographic", centre, &[]);
}

/// The cube turned part of the way, drawn by every renderer this machine has: the software renderer draws the layers a
/// perspective camera places through their matrices with a depth test, as GLES and Vulkan do, so its picture is theirs
/// but for the faces' edges.
///
/// The software renderer once drew every such layer flat at its rectangle, in the order of the list: the faces lay flat
/// on the screen with no perspective, the face behind the cube was drawn over the faces in front, and each face covered
/// the windows of the faces before it but for a strip along its top edge.
#[test]
fn a_turned_cube_draws_alike_on_the_software_renderer_and_the_gpu_renderers() {
    let size = Size::new(800, 600);
    let mut pictures = Vec::new();
    for (name, mut renderer) in OutputRenderer::all(size) {
        let (mut composer, output) = composer();
        composer.set_gpu_views(renderer.gpu_views());
        if !renderer.gpu_views() {
            // The session tells the composer what the software renderer draws in 3D.
            composer.set_spatial_effects(gnoblin_render_software::Software::DRAWS.spatial_effects);
        }
        turned_cube(&mut composer, 30.0);
        draw(&mut composer, output);
        pictures.push((name, renderer.picture(&draw(&mut composer, output), Scale::IDENTITY)));
    }
    let (software, rest) = pictures.split_first().expect("the software renderer draws the cube");
    assert_eq!(software.0, "software");
    let whole = Rect::new(0, 0, size.width, size.height);
    let total = size.width as usize * size.height as usize;
    let mut failures = Vec::new();
    for (name, picture) in rest {
        let (wrong, largest) = differences(&software.1, picture, whole);
        println!(
            "software against {name}: {} of {total} pixels differ by more than {TOLERANCE}, the largest by {largest}",
            wrong.len()
        );
        // The faces' and windows' edges: a pixel the two rasterisers put on either side of an edge.
        if wrong.len() as f64 > 0.0025 * total as f64 {
            failures.push(format!(
                "{name}: {} of {total} pixels differ from the software renderer's, the first at {:?}",
                wrong.len(),
                &wrong[..wrong.len().min(8)]
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A window turned about the depth axis and a View of it turned the other way, drawn by every renderer this machine has:
/// the software renderer draws both through their matrices, as GLES and Vulkan do, so its picture is theirs but for the
/// edges.
///
/// The software renderer once left both out: a node turned about the depth axis was refused rather than drawn as its
/// bounding box, from before it could draw a layer through its matrix.
#[test]
fn a_window_and_a_view_turned_about_the_depth_axis_draw_alike_on_every_renderer() {
    let size = Size::new(800, 600);
    let window_size = Size::new(160, 120);
    // Grey with a red top left quarter, so a picture drawn unturned, mirrored or not at all differs.
    let pixels = (0..window_size.height)
        .flat_map(|y| {
            (0..window_size.width).flat_map(move |x| {
                if x < window_size.width / 2 && y < window_size.height / 2 {
                    RED
                } else {
                    GREY
                }
            })
        })
        .collect();
    let source = SurfaceSource::Snapshot(Arc::new(
        Image::new(window_size, window_size.width as usize * 4, pixels).expect("an image of the window's size"),
    ));
    let mut pictures = Vec::new();
    for (name, mut renderer) in OutputRenderer::all(size) {
        let (mut composer, output) = composer();
        composer.set_gpu_views(renderer.gpu_views());
        if !renderer.gpu_views() {
            // The session tells the composer what the software renderer draws in 3D.
            composer.set_spatial_effects(gnoblin_render_software::Software::DRAWS.spatial_effects);
        }
        let node = window(
            &mut composer,
            Rect::new(400, 300, window_size.width, window_size.height),
        );
        composer.set_window_source(WindowId::new(1), Some(source.clone()));
        composer.set_window_rotation(WindowId::new(1), 0.5);
        view_of(&mut composer, node, window_size);
        transform(&mut composer, VIEW.get(), |pose| pose.base.rotation.z = -0.4);
        draw(&mut composer, output);
        pictures.push((name, renderer.picture(&draw(&mut composer, output), Scale::IDENTITY)));
    }
    let (software, rest) = pictures
        .split_first()
        .expect("the software renderer draws the turned nodes");
    assert_eq!(software.0, "software");
    let whole = Rect::new(0, 0, size.width, size.height);
    let red = |area: Rect| {
        (area.y..area.y + area.height as i32)
            .flat_map(|y| (area.x..area.x + area.width as i32).map(move |x| (x, y)))
            .filter(|&(x, y)| software.1.colour_at(x, y) == Some(RED))
            .count()
    };
    // A quarter of each picture is red, 4800 pixels, wherever the turn puts it: the window's right of x 300, the View's
    // left of it, where the turn takes a corner of the View past the output's top edge.
    let (view, window) = (red(Rect::new(0, 0, 300, 600)), red(Rect::new(300, 0, 500, 600)));
    assert!(
        view > 3500 && window > 3500,
        "the software renderer draws the turned View ({view} red pixels) and window ({window})"
    );
    let total = size.width as usize * size.height as usize;
    let mut failures = Vec::new();
    for (name, picture) in rest {
        let (wrong, largest) = differences(&software.1, picture, whole);
        println!(
            "software against {name}: {} of {total} pixels differ by more than {TOLERANCE}, the largest by {largest}",
            wrong.len()
        );
        // The windows' and Views' edges: a pixel the two rasterisers put on either side of an edge.
        if wrong.len() as f64 > 0.0025 * total as f64 {
            failures.push(format!(
                "{name}: {} of {total} pixels differ from the software renderer's, the first at {:?}",
                wrong.len(),
                &wrong[..wrong.len().min(8)]
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A window's corner radius and effects (here a drop shadow and a border).
fn look(composer: &mut Composer, node: NodeId, radius: f32) {
    let mut effects = Effects::new();
    effects
        .push(Pass::Shadow(gnoblin_render::Shadow {
            offset: Vec3::ZERO,
            blur: 4.0,
            spread: 0.0,
            opacity: 0.5,
            color: Color::BLACK,
            frame: false,
            inset: false,
        }))
        .expect("a pass in range");
    effects
        .push(Pass::Border(gnoblin_render::Border {
            width: 2.0,
            offset: 0.0,
            inset: true,
            color: Color::new(1.0, 0.0, 0.0, 1.0),
        }))
        .expect("a pass in range");
    composer.with_scene(|scene| {
        scene.set_effects(node, effects).expect("the window's effects");
        let mut transform = *scene.transform(node).expect("the window's transform");
        transform.corner_radius = radius;
        scene.set_transform(node, transform).expect("the window's corners");
    });
}

/// A View draws a window as the output does: the window's layer carries its corner radius, its effects but its borders
/// and the silhouette of its frame, and a ring after it carries the borders round the whole frame. A View once drew the
/// window's pixels alone, square and without a shadow or a border.
#[test]
fn a_view_of_a_window_carries_its_look_and_its_border_ring() {
    let (mut composer, output) = composer();
    composer.set_gpu_views(true);
    let node = window(&mut composer, Rect::new(0, 0, 40, 30));
    look(&mut composer, node, 8.0);
    view_of(&mut composer, node, Size::new(40, 30));
    draw(&mut composer, output);

    let scene = scene_of(&composer);
    let layers: Vec<&Layer> = scene.eyes(false)[0]
        .ops
        .iter()
        .filter_map(|op| match op {
            ViewOp::Draw(layer) => Some(layer),
            _ => None,
        })
        .collect();
    let at = layers
        .iter()
        .position(|layer| matches!(layer, Layer::Surface(_)))
        .expect("the window's layer");
    let Layer::Surface(window) = layers[at] else {
        unreachable!("the position of a surface")
    };
    assert_eq!(window.corner_radius, 8.0, "the window's corners are rounded");
    assert_eq!(
        window.silhouette,
        Some(Rect::new(0, 0, 40, 30)),
        "the frame the corners round"
    );
    let passes = window.effects.passes();
    assert!(
        passes.iter().any(|pass| matches!(pass, Pass::Shadow(_))),
        "the shadow: {passes:?}"
    );
    assert!(
        !passes.iter().any(|pass| matches!(pass, Pass::Border(_))),
        "the borders are the ring's, not the window's: {passes:?}"
    );
    let Some(Layer::Solid(ring)) = layers.get(at + 1) else {
        panic!("a ring follows the window: {layers:?}")
    };
    assert_eq!(ring.dst, Rect::new(0, 0, 40, 30), "round the whole frame");
    assert_eq!(ring.corner_radius, 8.0);
    assert_eq!(ring.colour, Color::TRANSPARENT, "the ring has no fill of its own");
    assert!(
        ring.effects.passes().iter().all(|pass| matches!(pass, Pass::Border(_))) && !ring.effects.passes().is_empty(),
        "the ring is the borders"
    );
    assert!(ring.model.is_some(), "on the window's plane");
}

/// A `transparent` View's scene starts clear, and its CPU picture is clear where the source draws nothing; the GPU
/// renderers draw the same picture. A View that does not say so stays opaque black there.
#[test]
fn a_transparent_view_is_clear_where_its_source_draws_nothing() {
    let build = |transparent: bool| {
        move |composer: &mut Composer| {
            view_of_source(composer, FLAT);
            canvas(composer, 1, 101, Rect::new(2, 2, 40, 30), RED, BLUE);
            if transparent {
                composer.with_scene(|scene| {
                    scene
                        .set_value(VIEW, "transparent", TreeValue::Bool(true))
                        .expect("the view's transparent")
                });
            }
        }
    };
    let (cpu, gpu) = both(build(true));
    assert!(scene_of(&gpu.0).is_transparent(), "the scene starts clear");
    let picture = cpu_picture(&cpu.0);
    assert_eq!(
        picture.colour_at(60, 50),
        Some([0, 0, 0, 0]),
        "nothing covers it: clear"
    );
    assert_eq!(
        picture.colour_at(30, 20),
        Some(RED),
        "the canvas is drawn as on an opaque View"
    );
    assert_parity("transparent", 0.0, build(true));

    let (cpu, gpu) = both(build(false));
    assert!(!scene_of(&gpu.0).is_transparent());
    assert_eq!(
        cpu_picture(&cpu.0).colour_at(60, 50),
        Some([0, 0, 0, 255]),
        "opaque black"
    );
}

/// The look the window rules give every window of a desktop: rounded corners, a soft shadow that follows the whole frame
/// and a hairline border round it, as the style library writes them on the window's node.
fn framed_look(composer: &mut Composer, node: NodeId) {
    let mut effects = Effects::new();
    effects
        .push(Pass::Shadow(gnoblin_render::Shadow {
            offset: Vec3::new(0.0, 8.0, 0.0),
            blur: 28.0,
            spread: 0.0,
            opacity: 1.0,
            color: Color::new(0.0, 0.0, 0.0, 0.4),
            frame: true,
            inset: false,
        }))
        .expect("a pass in range");
    effects
        .push(Pass::Border(gnoblin_render::Border {
            width: 1.0,
            offset: 0.0,
            inset: false,
            color: Color::new(1.0, 1.0, 1.0, 0.1),
        }))
        .expect("a pass in range");
    composer.with_scene(|scene| {
        scene.set_effects(node, effects).expect("the window's effects");
        let mut transform = *scene.transform(node).expect("the window's transform");
        transform.corner_radius = 12.0;
        scene.set_transform(node, transform).expect("the window's corners");
    });
}

/// A renderer of whole output frames, to compare a View's picture on the output with the window it shows.
pub(super) enum OutputRenderer {
    Software(Box<gnoblin_render_software::Software>),
    Gles(Box<Gles>),
    #[cfg(feature = "vulkan")]
    Vulkan(Box<gnoblin_render_vulkan::Vulkan>),
}

impl OutputRenderer {
    /// Every renderer this machine has for an output of `size`, each with its name: the software one always, the GPU ones
    /// where there is a device (a printed reason for each that is missing).
    pub(super) fn all(size: Size) -> Vec<(&'static str, Self)> {
        let mut renderers = vec![(
            "software",
            Self::Software(Box::new(
                gnoblin_render_software::Software::new(size).expect("the software renderer"),
            )),
        )];
        match Gles::new(size) {
            Ok(gles) => renderers.push(("GLES", Self::Gles(Box::new(gles)))),
            Err(error) => println!("skipping GLES: {error} (no surfaceless EGL context on this machine)"),
        }
        #[cfg(feature = "vulkan")]
        match gnoblin_render_vulkan::Vulkan::new(size) {
            Ok(vulkan) => renderers.push(("Vulkan", Self::Vulkan(Box::new(vulkan)))),
            Err(error) => println!("skipping Vulkan: {error} (no Vulkan device on this machine)"),
        }
        renderers
    }

    /// Whether the renderer draws a View's subtree itself, as the session tells the composer.
    pub(super) fn gpu_views(&self) -> bool {
        !matches!(self, Self::Software(_))
    }

    /// Draws `frame` at `scale` and reads the output back.
    pub(super) fn picture(&mut self, frame: &OutputFrame, scale: Scale) -> Image {
        match self {
            Self::Software(renderer) => {
                renderer.draw(frame, scale).expect("the frame is drawn");
                renderer.capture(false).expect("the output is read")
            }
            Self::Gles(renderer) => {
                renderer.draw(frame, scale).expect("the frame is drawn");
                renderer.capture(false).expect("the output is read")
            }
            #[cfg(feature = "vulkan")]
            Self::Vulkan(renderer) => {
                renderer.draw(frame, scale).expect("the frame is drawn");
                renderer.capture(false).expect("the output is read")
            }
        }
    }
}

/// The pixels of `area` that differ by more than [`TOLERANCE`] on some channel between two pictures of the output, with
/// the largest difference seen.
fn differences(a: &Image, b: &Image, area: Rect) -> (Vec<(i32, i32)>, u8) {
    let mut wrong = Vec::new();
    let mut largest = 0;
    for y in area.y..area.y + area.height as i32 {
        for x in area.x..area.x + area.width as i32 {
            let (Some(one), Some(other)) = (a.colour_at(x, y), b.colour_at(x, y)) else {
                continue;
            };
            let most = one.iter().zip(other).map(|(a, b)| a.abs_diff(b)).max().unwrap_or(0);
            largest = largest.max(most);
            if most > TOLERANCE {
                wrong.push((x, y));
            }
        }
    }
    (wrong, largest)
}

/// The overview's picture of a window, at the window's own size and in its place, is the window as the output draws it,
/// pixel for pixel on every renderer and at every output scale: its titlebar, its corners rounded round the whole frame,
/// the shadow cast by the whole frame and the border round it. The window is hidden in its place while the picture shows
/// it, as the overview hides it, and the picture is a transparent View of the window's extent through an orthographic
/// camera centred on it.
///
/// A View of a hidden window once lost the titlebar from the window's frame, so its shadow and border ran round the
/// content alone and the bar had square corners; and a View drawn on the CPU (the software renderer) drew no shadow, no
/// border and no rounded corner at all.
#[test]
fn the_picture_of_a_hidden_framed_window_at_its_own_size_is_the_window_as_the_output_draws_it() {
    let mut failures = Vec::new();
    for scale in [Scale::IDENTITY, Scale::new(5, 4), Scale::new(3, 2), Scale::integral(2)] {
        for (name, wrong, largest) in view_against_window(scale) {
            println!(
                "scale {}: {name}: {} pixels differ by more than {TOLERANCE}, the largest by {largest}",
                scale.as_f64(),
                wrong.len()
            );
            if !wrong.is_empty() {
                failures.push(format!(
                    "scale {}: {name}: {} pixels of the window's place differ by more than {TOLERANCE} (the largest by \
                     {largest}) between the window and its picture, the first at {:?}",
                    scale.as_f64(),
                    wrong.len(),
                    &wrong[..wrong.len().min(8)]
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A renderer's name, the pixels that differ by more than [`TOLERANCE`] and the largest difference of a channel.
type Comparison = (&'static str, Vec<(i32, i32)>, u8);

/// For each renderer this machine has, the physical pixels round a window's place that differ by more than [`TOLERANCE`]
/// between the window with its look drawn on an output of `scale` and a hidden window's picture in its place, and the
/// largest difference of a channel.
fn view_against_window(scale: Scale) -> Vec<Comparison> {
    const WALL: u64 = 120;
    const BAR: u64 = 121;
    let physical = |logical: u32| (f64::from(logical) * scale.as_f64()).round() as u32;
    let mut results = Vec::new();
    for (name, mut renderer) in OutputRenderer::all(Size::new(physical(800), physical(600))) {
        let (mut composer, output) = composer();
        composer.set_output_scale(output, scale);
        composer.set_gpu_views(renderer.gpu_views());
        composer.with_scene(|scene| {
            scene
                .insert(NodeId::new(WALL), NodeSpec::new(Rect::new(0, 0, 800, 600)))
                .expect("the wallpaper");
            scene
                .set_class(NodeId::new(WALL), Some(member::class::BUFFER.to_owned()))
                .expect("its class");
            let wall = [200, 200, 200, 255];
            scene
                .set_pixels(NodeId::new(WALL), picture((800.0, 600.0), wall, wall))
                .expect("its picture");
        });
        // The window's buffer and its titlebar's picture are in the output's pixels, as a client and a plugin draw them
        // for an output of this scale.
        let node = window(&mut composer, Rect::new(250, 200, 300, 200));
        let buffer = Size::new(physical(300), physical(200));
        set_window_buffer(&mut composer, buffer);
        composer.with_scene(|scene| {
            let mut spec = NodeSpec::new(Rect::new(0, 0, 300, 28));
            spec.parent = Some(node);
            scene.insert(NodeId::new(BAR), spec).expect("the titlebar");
            scene
                .set_class(NodeId::new(BAR), Some(member::class::BUFFER.to_owned()))
                .expect("its class");
            let size = (physical(300) as f32, physical(28) as f32);
            scene
                .set_pixels(NodeId::new(BAR), picture(size, GREY, BLUE))
                .expect("its picture");
        });
        transform(&mut composer, BAR, |bar| bar.base.offset = Vec3::new(0.0, -28.0, 0.0));
        framed_look(&mut composer, node);
        draw(&mut composer, output);
        let shown = renderer.picture(&draw(&mut composer, output), scale);

        let extent = composer
            .with_scene(|scene| scene.subtree_extent(node))
            .expect("the window's extent");
        assert_eq!(
            extent,
            Rect::new(-28, -28 - 20, 300 + 2 * 28, 20 + 28 + 200 + 8 + 28),
            "{name}: the extent holds the titlebar and the shadow round the frame (28 of blur, 8 down)"
        );
        let place = Rect::new(250 + extent.x, 200 + extent.y, extent.width, extent.height);
        composer.with_scene(|scene| {
            scene
                .set_visible(node, false)
                .expect("the window is hidden in its place");
            scene
                .insert(VIEW, NodeSpec::new(Rect::new(0, 0, extent.width, extent.height)))
                .expect("the view");
            scene
                .set_class(VIEW, Some("view".to_owned()))
                .expect("the view's class");
            scene.set_source(VIEW, Some(node)).expect("the view's source");
            scene
                .set_value(VIEW, "transparent", TreeValue::Bool(true))
                .expect("the view is transparent");
            let mut at = *scene.transform(VIEW).expect("the view's transform");
            at.base.offset = Vec3::new(f64::from(place.x), f64::from(place.y), 0.0);
            scene.set_transform(VIEW, at).expect("the view in the window's place");
        });
        let centre = Vec3::new(
            f64::from(extent.x) + f64::from(extent.width) / 2.0,
            f64::from(extent.y) + f64::from(extent.height) / 2.0,
            100.0,
        );
        camera(&mut composer, "orthographic", centre, &[]);
        draw(&mut composer, output);
        let pictured = renderer.picture(&draw(&mut composer, output), scale);

        let around = gnoblin_render_frame::geometry::physical_rect(
            Rect::new(place.x - 4, place.y - 4, place.width + 8, place.height + 8),
            scale,
        );
        let around = Rect::new(around.loc.x, around.loc.y, around.size.w as u32, around.size.h as u32);
        let (wrong, largest) = differences(&shown, &pictured, around);
        // What the comparison covers: the shadow above the titlebar and below the window, and the border.
        let at = |x: i32, y: i32| {
            let ratio = scale.as_f64();
            let pixel = |axis: i32| (f64::from(axis) * ratio).round() as i32;
            shown.colour_at(pixel(x), pixel(y)).expect("a pixel")
        };
        let (wall, above, below) = (at(400, place.y + 2), at(400, 200 - 28 - 4), at(400, 200 + 200 + 12));
        assert!(
            above[0] < wall[0] && below[0] < above[0],
            "{name}: a shadow above the titlebar ({above:?}) and a deeper one below ({below:?}), on {wall:?}"
        );
        results.push((name, wrong, largest));
    }
    results
}

/// A View on an output of scale 2 is drawn at that scale for the display, so it is as sharp as the window it shows, and
/// a capture of it is still the View's own size, as plugins and headsets size their buffers from it. A View on no output
/// is drawn at scale 1.
#[test]
fn a_view_on_a_scaled_output_is_drawn_at_its_scale_and_captured_at_its_own_size() {
    let doubled = Size::new(FLAT.width * 2, FLAT.height * 2);
    let build = |composer: &mut Composer| {
        view_of_source(composer, FLAT);
        canvas(composer, 1, 101, Rect::new(2, 2, 40, 30), RED, BLUE);
    };
    let at_scale = |gpu: bool, scale: Scale, away: bool| {
        let (mut composer, output) = composer();
        composer.set_output_scale(output, scale);
        composer.set_gpu_views(gpu);
        build(&mut composer);
        if away {
            transform(&mut composer, VIEW.get(), |pose| {
                pose.base.offset = Vec3::new(5000.0, 5000.0, 0.0)
            });
        }
        let frame = draw(&mut composer, output);
        (composer, frame)
    };

    // The CPU path: the layer samples a picture of twice the View's size. With no consumer reading the View, that is the
    // one picture a redraw draws, and a capture has none yet; once one reads it, the next frame draws the View at scale 1
    // for it, though nothing in the View changed.
    let (mut cpu, frame) = at_scale(false, Scale::integral(2), false);
    let sampled = frame
        .layers()
        .iter()
        .find_map(|layer| match layer {
            Layer::Surface(surface) if surface.dst.size() == FLAT => Some(surface.src),
            _ => None,
        })
        .expect("the View's layer");
    assert_eq!(
        (sampled.width, sampled.height),
        (f64::from(doubled.width), f64::from(doubled.height)),
        "the display picture is drawn at the output's scale"
    );
    assert!(
        cpu.views.get(&VIEW).is_some_and(|picture| picture.capture.is_none()),
        "no capture is pending: one picture is drawn"
    );
    assert!(
        cpu.view_capture_pending(VIEW),
        "a consumer that asks now waits for the next frame"
    );
    assert!(
        cpu.view_pictures().iter().all(|(view, _)| *view != VIEW),
        "no picture of the wrong size is handed to a capture"
    );
    cpu.set_captured_views(BTreeSet::from([VIEW]));
    cpu.begin_frame();
    cpu.end_frame();
    assert!(!cpu.view_capture_pending(VIEW), "the frame drew the capture's picture");
    let captured = cpu_picture(&cpu);
    let (plain, _) = at_scale(false, Scale::IDENTITY, false);
    assert_eq!(captured.size(), FLAT, "a capture is the View's own size");
    assert_eq!(
        captured.data(),
        cpu_picture(&plain).data(),
        "and the picture a View at scale 1 draws"
    );
    assert_eq!(cpu.view_size(VIEW), Some(FLAT), "the size a capture source is told");
    cpu.set_captured_views(BTreeSet::new());
    transform(&mut cpu, 1, |canvas| canvas.opacity = 0.5);
    cpu.begin_frame();
    cpu.end_frame();
    assert!(
        cpu.views.get(&VIEW).is_some_and(|picture| picture.capture.is_none()),
        "once nobody reads the View, a redraw draws one picture again"
    );

    // The GPU path: the scene's display picture is twice the size, its capture the View's own.
    let (gpu, _) = at_scale(true, Scale::integral(2), false);
    let scene = scene_of(&gpu);
    assert_eq!(scene.pixels(false), doubled);
    assert_eq!(scene.pixels(true), FLAT);
    assert!(scene.captured_apart(), "a capture draws a picture of its own");
    let (away, _) = at_scale(true, Scale::integral(2), true);
    assert_eq!(
        scene_of(&away).pixels(false),
        FLAT,
        "a View on no output is drawn at scale 1"
    );
    let Some(mut readers) = readers() else {
        return;
    };
    for (driver, picture) in readers.pictures(&scene, false).expect("the display pictures") {
        assert_eq!(picture.size(), doubled, "{driver}: the display picture");
    }
    let expected = cpu_picture(&plain);
    for (driver, picture) in readers.pictures(&scene, true).expect("the capture pictures") {
        assert_eq!(picture.size(), FLAT, "{driver}: a capture is the View's own size");
        assert_eq!(
            differing(&expected, &picture),
            0,
            "{driver}: and the picture a View at scale 1 draws"
        );
    }
}

/// What one redraw of a View costs on each path.
///
/// It is a measurement, not a check, so it is ignored by default:
///
/// ```text
/// cargo test --release -p gnoblin-backend --lib the_cost_of_one_view_redraw -- --ignored --nocapture
/// ```
///
/// Run it in release. The columns, for one View redraw:
///
/// - **CPU path, compositor thread**: the composer rasterises the source and builds the picture
///   (`Composer::begin_frame`, which is where a View is drawn). This is the cost the GPU path removes.
/// - **GPU path, compositor thread**: the composer builds the scene (`Composer::begin_frame` with the GPU path on):
///   the layers and the camera matrices, no pixel.
/// - **GPU path, GL draw**: `Gles::draw` of the frame that carries the scene, which draws the scene into the View's
///   texture and the frame that samples it. On llvmpipe this is a software GL driver, so the number is the time CPU
///   threads spend emulating a GPU: it is **not** a GPU number, and the absolute value should not be read as one.
///   What it shows is the work that moved off the compositor's own rasteriser loop and into the driver.
/// - **Readback**: `Gles::view_pixels` of a texture already drawn, which is the only CPU copy a View has, and is made
///   only for a View a consumer reads (a capture, a stream, the XR extension, a still).
///
/// The world is the one `crates/gnoblin-render-software/tests/view_cost.rs` measures: one canvas covering the View,
/// seen flat and through a stereo camera. A source canvas is painted once and kept; a redraw is forced by toggling the
/// source's opacity, which does not repaint the canvas.
#[test]
#[ignore = "a measurement, not a check: run it in release with --ignored --nocapture"]
fn the_cost_of_one_view_redraw_on_each_path() {
    use std::time::{Duration, Instant};

    const WARM_UP: usize = 3;
    const RUNS: usize = 15;
    const SIZES: [(u32, u32); 5] = [(320, 200), (640, 360), (1280, 720), (1920, 1080), (3840, 2160)];

    let median = |mut times: Vec<Duration>| {
        times.sort_unstable();
        times[times.len() / 2].as_secs_f64() * 1000.0
    };
    let world = |composer: &mut Composer, size: Size, stereo: bool| {
        view_of_source(composer, size);
        canvas(composer, 1, 101, Rect::new(0, 0, size.width, size.height), RED, BLUE);
        if stereo {
            camera(
                composer,
                "stereo",
                Vec3 {
                    x: f64::from(size.width) / 2.0,
                    y: f64::from(size.height) / 2.0,
                    z: f64::from(size.height),
                },
                &[
                    ("fov_left", -52.0),
                    ("fov_right", 42.0),
                    ("fov_up", 43.0),
                    ("fov_down", -47.0),
                    ("near", 1.0),
                    ("far", 100_000.0),
                ],
            );
        }
    };
    // Toggling the source's opacity marks the View stale without repainting the canvas.
    let dirty = |composer: &mut Composer, step: usize| {
        transform(composer, 101, |transform| {
            transform.opacity = if step.is_multiple_of(2) { 1.0 } else { 0.99 }
        });
    };
    let Some(mut reader) = Gles::new(Size::new(800, 600)).ok() else {
        println!("no GLES context on this machine: the GPU columns cannot be measured");
        return;
    };
    println!("GLES driver: {} (software: {})", reader.driver(), reader.is_software());
    println!(
        "| View size | camera | CPU path, compositor thread | GPU path, compositor thread | GPU path, GL draw | readback |"
    );
    println!(
        "| --------- | ------ | --------------------------- | --------------------------- | ----------------- | -------- |"
    );
    for (width, height) in SIZES {
        let size = Size::new(width, height);
        for stereo in [false, true] {
            let mut cpu = Vec::new();
            let (mut composer, output) = composer();
            composer.set_gpu_views(false);
            world(&mut composer, size, stereo);
            draw(&mut composer, output);
            for step in 0..WARM_UP + RUNS {
                dirty(&mut composer, step);
                let started = Instant::now();
                composer.begin_frame();
                let elapsed = started.elapsed();
                composer.end_frame();
                if step >= WARM_UP {
                    cpu.push(elapsed);
                }
            }

            let (mut composer, output) = self::composer();
            composer.set_gpu_views(true);
            world(&mut composer, size, stereo);
            draw(&mut composer, output);
            let (mut build, mut gl, mut read) = (Vec::new(), Vec::new(), Vec::new());
            for step in 0..WARM_UP + RUNS {
                dirty(&mut composer, step);
                composer.damage_output(output);
                let started = Instant::now();
                composer.begin_frame();
                let built = started.elapsed();
                let mut frame = OutputFrame::new();
                composer.compose(output, &mut frame);
                composer.end_frame();
                let started = Instant::now();
                reader.draw(&frame, Scale::IDENTITY).expect("the frame is drawn");
                let drawn = started.elapsed();
                let scene = scene_of(&composer);
                let started = Instant::now();
                let image = reader.view_pixels(&scene, true).expect("the picture is read back");
                let read_back = started.elapsed();
                assert_eq!(image.size(), size);
                if step >= WARM_UP {
                    build.push(built);
                    gl.push(drawn);
                    read.push(read_back);
                }
            }
            println!(
                "| {width}x{height} | {} | {:.2} ms | {:.2} ms | {:.2} ms | {:.2} ms |",
                if stereo { "stereo" } else { "flat" },
                median(cpu),
                median(build),
                median(gl),
                median(read)
            );
        }
    }
}

#[path = "view_secure_tests.rs"]
mod secure;

/// Window 1 (40 by 30, four colours) with a titlebar of its own above it (a plugin's buffer node), a popup that hangs past
/// its right edge, and its picture read by a capture. Its extent is (0, -10) to (50, 35).
fn window_with_a_frame_and_a_popup(composer: &mut Composer) {
    let node = window(composer, Rect::new(0, 0, 40, 30));
    canvas(composer, 1, node.get(), Rect::new(0, -10, 40, 10), GREEN, BLUE);
    let size = Size::new(20, 15);
    let pixels = BLUE.repeat(size.width as usize * size.height as usize);
    composer.set_window_surfaces(
        WindowId::new(1),
        vec![TreeSurface {
            key: 10,
            parent: None,
            role: TreeSurfaceRole::Popup,
            behind: false,
            offset: Point::new(30, 20),
            alpha: 1.0,
            content: Content {
                src: RectF::new(0.0, 0.0, f64::from(size.width), f64::from(size.height)),
                size,
                transform: Transform::Normal,
            },
            source: SurfaceSource::Snapshot(Arc::new(
                Image::new(size, size.width as usize * 4, pixels).expect("an image of the popup's size"),
            )),
            damaged: false,
            buffer_damage: None,
        }],
    );
    composer.set_captured_windows(&BTreeSet::from([WindowId::new(1)]));
}

/// The picture the CPU path drew for window 1, the one a capture reads.
fn window_cpu_picture(composer: &Composer) -> Arc<Image> {
    let node = composer.window_node(WindowId::new(1)).expect("the window's node");
    composer
        .view_pictures()
        .into_iter()
        .find_map(|(drawn, picture)| (drawn == node).then_some(picture))
        .expect("the CPU path drew the window's picture")
}

/// The scene the GPU path made for window 1's picture.
fn window_scene(composer: &Composer) -> Arc<ViewScene> {
    let node = composer.window_node(WindowId::new(1)).expect("the window's node");
    composer
        .view_scenes()
        .into_iter()
        .find_map(|(drawn, scene)| (drawn == node).then_some(scene))
        .expect("the GPU path made a scene for the window's picture")
}

/// A window's picture, which a capture reads, is the window's subtree with its frame and its popup over its extent, and
/// every GPU renderer draws the same picture as the CPU rig. The picture starts at (0, -10) of the window's plane.
#[test]
fn a_window_picture_is_drawn_alike_on_the_cpu_and_on_every_gpu_renderer() {
    let (cpu, gpu) = both(window_with_a_frame_and_a_popup);
    let expected = window_cpu_picture(&cpu.0);
    assert_eq!(
        expected.size(),
        Size::new(50, 45),
        "the extent: the window, the bar and the popup"
    );
    assert_eq!(
        expected.colour_at(40, 35),
        Some(BLUE),
        "the popup, past the window's edge"
    );
    assert_eq!(
        expected.colour_at(5, 2),
        Some(BLUE),
        "the bar is the plugin's buffer: its accent first"
    );
    assert_eq!(expected.colour_at(30, 2), Some(GREEN), "and then its base");
    assert_eq!(
        expected.colour_at(45, 15),
        Some([0, 0, 0, 0]),
        "nothing of the window is here"
    );
    let scene = window_scene(&gpu.0);
    assert_eq!(
        scene.pixels(true),
        expected.size(),
        "a capture of the scene is the extent's size"
    );
    let Some(mut reader) = readers() else {
        return;
    };
    for (driver, picture) in reader.pictures(&scene, true).expect("the GPU renderers draw the scene") {
        assert_eq!(
            differing(&expected, &picture),
            0,
            "the window's picture on {driver} differs from the CPU rig's"
        );
    }
}

/// The same with the window secure: every node of it is masked in the capture, on every renderer, and what no node covers
/// stays clear.
#[test]
fn a_secure_windows_picture_is_masked_alike_on_the_cpu_and_on_every_gpu_renderer() {
    let (cpu, gpu) = both(|composer| {
        window_with_a_frame_and_a_popup(composer);
        composer.set_window_secure(WindowId::new(1), true);
    });
    let expected = window_cpu_picture(&cpu.0);
    assert_eq!(expected.colour_at(40, 35), Some(GREY), "the popup is masked");
    assert_eq!(expected.colour_at(5, 2), Some(GREY), "and so is the bar");
    assert_eq!(
        expected.colour_at(45, 15),
        Some([0, 0, 0, 0]),
        "and what no node covers is clear"
    );
    let scene = window_scene(&gpu.0);
    assert!(
        scene.has_capture_variant(),
        "the scene carries a variant for the capture to read"
    );
    let Some(mut reader) = readers() else {
        return;
    };
    for (driver, picture) in reader.pictures(&scene, true).expect("the GPU renderers draw the scene") {
        assert_eq!(
            differing(&expected, &picture),
            0,
            "the secure window's picture on {driver} differs from the CPU rig's"
        );
    }
}

/// A window on an output of scale two is read at the pixels it has there: a capture of its scene is as large as its display
/// picture, where a View's capture is its own size at scale one.
#[test]
fn a_window_scene_is_captured_at_the_scale_of_its_output() {
    let (_, gpu) = both(|composer| {
        composer.set_output_scale(OutputId::new(0), Scale::integral(2));
        window_with_a_frame_and_a_popup(composer);
    });
    let scene = window_scene(&gpu.0);
    assert_eq!(scene.pixels(false), Size::new(100, 90));
    assert_eq!(
        scene.pixels(true),
        Size::new(100, 90),
        "the capture has the pixels the window has"
    );
    assert!(!scene.captured_apart(), "and it is the display's picture");
}
