//! A window's picture: the window node's subtree drawn over its extent, which is what a capture of the window reads.
//!
//! The world is a red window at (100, 100), 100 by 100, with a green titlebar above it (a plugin's buffer node under the
//! window's node) and a blue popup that hangs past its right edge. A second, yellow window lies over the first window's
//! lower right part, and a plugin's magenta node lies over both: none of them is part of the first window, so none of them
//! is in its picture. Every assertion reads the picture the CPU path draws, which is the one a capture copies; the GPU
//! renderers are held to it by `view_gpu_tests.rs`.

use super::*;

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const YELLOW: [u8; 4] = [255, 255, 0, 255];
const MAGENTA: [u8; 4] = [255, 0, 255, 255];
const GREY: [u8; 4] = [128, 128, 128, 255];
const CLEAR: [u8; 4] = [0, 0, 0, 0];

const WINDOW: Rect = Rect::new(100, 100, 100, 100);
/// The titlebar's height; it lies above the window, in the window node's plane at y from -28 to 0.
const BAR: u32 = 28;
/// The popup: in the window's plane it is at (90, 80), 40 by 30, so it hangs 30 pixels past the right edge.
const POPUP_AT: (i32, i32) = (90, 80);
const POPUP_SIZE: (u32, u32) = (40, 30);
/// What the first window's subtree draws into, in its node's own plane.
const EXTENT: Rect = Rect::new(0, -28, 130, 138);

fn flat(colour: [u8; 4], size: Size) -> SurfaceSource {
    let pixels = colour.repeat(size.width as usize * size.height as usize);
    let image = Image::new(size, size.width as usize * 4, pixels).expect("an image of that size");
    SurfaceSource::Snapshot(Arc::new(image))
}

fn content_of(size: Size) -> Content {
    Content {
        src: RectF::new(0.0, 0.0, f64::from(size.width), f64::from(size.height)),
        size,
        transform: Transform::Normal,
    }
}

/// A `buffer` picture of `width` by `height` opaque pixels of `colour`.
fn paint_list(width: u32, height: u32, colour: [u8; 4]) -> Vec<u8> {
    let mut bytes: Vec<u8> = [u32::from_le_bytes(*b"GBUF"), width, height, 0]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    for _ in 0..width * height {
        bytes.extend_from_slice(&colour);
    }
    bytes
}

/// A `buffer` node `id` of `at`, with `parent` or at the top of the tree, painted `colour`.
fn canvas(composer: &mut Composer, id: u64, parent: Option<NodeId>, at: Rect, colour: [u8; 4]) {
    composer.with_scene(|scene| {
        let mut spec = NodeSpec::new(at);
        spec.parent = parent;
        scene.insert(NodeId::new(id), spec).expect("a buffer node");
        scene
            .set_class(NodeId::new(id), Some(member::class::BUFFER.to_owned()))
            .expect("the buffer's class");
        scene
            .set_pixels(NodeId::new(id), paint_list(at.width, at.height, colour))
            .expect("the buffer's picture");
    });
}

fn map(composer: &mut Composer, window: WindowId, rect: Rect, colour: [u8; 4]) {
    let size = Size::new(rect.width, rect.height);
    composer.insert_window(window, rect);
    composer.set_window_content(window, Some(content_of(size)));
    composer.set_window_source(window, Some(flat(colour, size)));
}

fn popup(size: (u32, u32), at: (i32, i32)) -> TreeSurface {
    let size = Size::new(size.0, size.1);
    TreeSurface {
        key: 10,
        parent: None,
        role: TreeSurfaceRole::Popup,
        behind: false,
        offset: Point::new(at.0, at.1),
        alpha: 1.0,
        content: content_of(size),
        source: flat(BLUE, size),
        damaged: false,
        buffer_damage: None,
    }
}

/// The world of the module: the output and the first window.
fn world() -> (Composer, OutputId, WindowId) {
    let mut composer = Composer::new();
    let output = OutputId::new(0);
    composer.set_output(output, Rect::new(0, 0, 800, 600));
    composer.set_reduced_motion(true);
    composer.begin_frame();
    composer.end_frame();
    let window = WindowId::new(1);
    map(&mut composer, window, WINDOW, RED);
    map(&mut composer, WindowId::new(2), Rect::new(120, 120, 100, 100), YELLOW);
    let node = composer.window_node(window).expect("the window has a node");
    canvas(
        &mut composer,
        900,
        Some(node),
        Rect::new(0, -(BAR as i32), WINDOW.width, BAR),
        GREEN,
    );
    canvas(&mut composer, 901, None, Rect::new(130, 130, 30, 30), MAGENTA);
    composer.set_window_surfaces(window, vec![popup(POPUP_SIZE, POPUP_AT)]);
    (composer, output, window)
}

fn frame(composer: &mut Composer) {
    composer.begin_frame();
    composer.end_frame();
}

/// The picture a capture of `window` reads after one frame with the window read.
fn picture(composer: &mut Composer, window: WindowId) -> Arc<Image> {
    composer.set_captured_windows(&BTreeSet::from([window]));
    frame(composer);
    let node = composer.window_node(window).expect("the window has a node");
    composer
        .view_pictures()
        .into_iter()
        .find_map(|(drawn, picture)| (drawn == node).then_some(picture))
        .expect("the window read by a capture has a picture")
}

/// The pixel of the picture where the window's plane has `(x, y)`.
fn at(picture: &Image, x: i32, y: i32) -> [u8; 4] {
    picture
        .colour_at(x - EXTENT.x, y - EXTENT.y)
        .unwrap_or_else(|| panic!("({x}, {y}) of the window's plane is in the picture"))
}

#[test]
fn a_window_picture_is_the_extent_with_the_frame_and_the_popup_and_nothing_outside_it() {
    let (mut composer, _, window) = world();
    let picture = picture(&mut composer, window);
    assert_eq!(
        picture.size(),
        Size::new(EXTENT.width, EXTENT.height),
        "the picture is the window's extent: the window, the bar above it and the popup past its edge"
    );
    assert_eq!(at(&picture, 20, 20), RED, "the client's surface");
    assert_eq!(
        at(&picture, 20, -14),
        GREEN,
        "the frame the plugin put under the window"
    );
    assert_eq!(at(&picture, 110, 95), BLUE, "the popup, past the window's edge");
    assert_eq!(at(&picture, 95, 95), BLUE, "and over the window");
    assert_eq!(
        at(&picture, 120, 20),
        CLEAR,
        "what no node of the window covers is clear, not the desktop behind it"
    );
    assert_eq!(
        at(&picture, 50, 50),
        RED,
        "a window over this one on the output is not in its picture"
    );
    assert_eq!(
        at(&picture, 40, 40),
        RED,
        "and neither is a node of the plugin that lies over it"
    );
}

#[test]
fn a_window_picture_is_the_extent_the_tree_publishes() {
    let (mut composer, _, window) = world();
    let picture = picture(&mut composer, window);
    let node = composer.window_node(window).expect("the window has a node");
    let published = composer.with_scene(|scene| scene.value(node, "extent").cloned());
    assert_eq!(
        published,
        Some(TreeValue::ListDouble(vec![
            f64::from(EXTENT.x),
            f64::from(EXTENT.y),
            f64::from(EXTENT.width),
            f64::from(EXTENT.height)
        ])),
        "the extent the plugin reads"
    );
    let drawn = composer.window_picture(window).expect("the window has a picture");
    assert_eq!(drawn.extent, EXTENT);
    assert_eq!(drawn.pixels(), picture.size());
}

#[test]
fn a_window_nobody_reads_has_no_picture() {
    let (mut composer, _, window) = world();
    frame(&mut composer);
    let node = composer.window_node(window).expect("the window has a node");
    assert!(
        composer.view_pictures().iter().all(|(drawn, _)| *drawn != node),
        "a window's picture is drawn while a capture reads it"
    );
    picture(&mut composer, window);
    composer.set_captured_windows(&BTreeSet::new());
    frame(&mut composer);
    assert!(
        composer.view_pictures().iter().all(|(drawn, _)| *drawn != node),
        "and given up when none does"
    );
}

#[test]
fn a_popup_that_closes_takes_its_room_out_of_the_picture() {
    let (mut composer, _, window) = world();
    assert_eq!(picture(&mut composer, window).size(), Size::new(130, 138));
    composer.set_window_surfaces(window, Vec::new());
    frame(&mut composer);
    let after = picture(&mut composer, window);
    assert_eq!(after.size(), Size::new(100, 128), "the window and its bar");
    assert_eq!(at(&after, 20, 20), RED);
    assert_eq!(at(&after, 20, -14), GREEN);
}

#[test]
fn a_window_picture_does_not_follow_where_the_window_is_shown() {
    let (mut composer, _, window) = world();
    let before = picture(&mut composer, window);
    composer.place_window(window, Rect::new(300, 200, 100, 100));
    frame(&mut composer);
    let moved = picture(&mut composer, window);
    assert_eq!(moved.size(), before.size());
    assert_eq!(moved.data(), before.data(), "a window moved shows the same picture");
}

#[test]
fn a_window_picture_is_the_window_as_it_is_not_as_the_plugin_shows_it_now() {
    let (mut composer, _, window) = world();
    let shown = picture(&mut composer, window);
    let node = composer.window_node(window).expect("the window has a node");
    composer.with_scene(|scene| {
        let mut transform = *scene.transform(node).expect("the window's transform");
        transform.opacity = 0.25;
        scene.set_transform(node, transform).expect("the window fades");
        scene.set_visible(node, false).expect("the window is hidden");
    });
    // Given up and read again, so the picture is drawn from the faded, hidden window and not kept from before.
    composer.set_captured_windows(&BTreeSet::new());
    frame(&mut composer);
    let hidden = picture(&mut composer, window);
    assert_eq!(hidden.size(), shown.size());
    assert_eq!(
        at(&hidden, 20, 20),
        RED,
        "a window that is hidden and fading is drawn at full strength"
    );
    assert_eq!(at(&hidden, 20, -14), GREEN);
    assert_eq!(at(&hidden, 110, 95), BLUE);
}

#[test]
fn a_secure_window_is_masked_in_its_picture_whole() {
    let (mut composer, _, window) = world();
    composer.set_window_secure(window, true);
    let masked = picture(&mut composer, window);
    assert_eq!(masked.size(), Size::new(EXTENT.width, EXTENT.height));
    for (what, x, y) in [
        ("the client's surface", 20, 20),
        ("the frame", 20, -14),
        ("the popup", 110, 95),
    ] {
        assert_eq!(at(&masked, x, y), GREY, "{what} is masked, never drawn");
    }
    assert_eq!(at(&masked, 120, 20), CLEAR, "and what no node covers stays clear");
}

#[test]
fn a_window_on_an_output_of_scale_two_has_the_pixels_it_has_there() {
    let (mut composer, output, window) = world();
    composer.set_output_scale(output, Scale::integral(2));
    let picture = picture(&mut composer, window);
    assert_eq!(
        picture.size(),
        Size::new(EXTENT.width * 2, EXTENT.height * 2),
        "the picture is the extent in the output's pixels"
    );
    let at2 = |x: i32, y: i32| {
        picture
            .colour_at((x - EXTENT.x) * 2 + 1, (y - EXTENT.y) * 2 + 1)
            .expect("a pixel of the picture")
    };
    assert_eq!(at2(20, 20), RED);
    assert_eq!(at2(20, -14), GREEN);
    assert_eq!(at2(110, 95), BLUE);
    assert_eq!(at2(120, 20), CLEAR);
}

#[test]
fn a_window_picture_holds_what_the_client_drew_outside_its_window_geometry() {
    // A client that drew a 12 pixel shadow around its window geometry: its surface is 124 square and starts 12 pixels
    // before the window's node, so the extent holds the shadow, the bar above the window and nothing else.
    let (mut composer, _, window) = world();
    let size = Size::new(124, 124);
    composer.set_window_content(window, Some(content_of(size)));
    composer.set_window_source(window, Some(flat(BLUE, size)));
    composer.set_window_client_geometry(window, Some(Rect::new(12, 12, 100, 100)));
    composer.set_window_surfaces(window, Vec::new());
    let picture = picture(&mut composer, window);
    assert_eq!(
        picture.size(),
        Size::new(124, 140),
        "the whole surface, shadow included, and the bar above the window geometry"
    );
    // The picture starts at (-12, -28) of the window's plane.
    assert_eq!(
        picture.colour_at(2, 33),
        Some(BLUE),
        "the shadow, outside the geometry, is the window's"
    );
    assert_eq!(
        picture.colour_at(12 + 20, 28 + 20),
        Some(BLUE),
        "the surface inside the geometry"
    );
    assert_eq!(picture.colour_at(12 + 20, 28 - 14), Some(GREEN), "the bar");
}
