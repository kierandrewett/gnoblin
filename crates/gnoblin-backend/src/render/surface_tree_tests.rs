//! The composer's surface tree: the subsurfaces and popups of a window, drawn through the scene.
//!
//! Every pixel assertion here reads the software renderer's output for the frame the composer describes, so it is
//! the pixels an output shows and not a proxy for them. A surface's pixels are a [`SurfaceSource::Snapshot`] of a
//! flat colour, which the composer draws as it draws a client's buffer and which a test can make without a
//! Wayland client; `tests/surface_tree.rs` in `gnoblin-wayland` runs the same cases against a real client.

use gnoblin_render::{Actor, Band, Border, Pass, Shadow};
use gnoblin_render_software::Software;
use gnoblin_types::Scale;
use gnoblin_wayland_types::layer::{LayerBand, LayerNodeInfo, LayerOverride};

use super::*;

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const BACKGROUND: [u8; 4] = [0, 0, 0, 255];

/// The window of every test: red, 100 by 100, with its top left corner at (100, 100).
const WINDOW: Rect = Rect::new(100, 100, 100, 100);

/// A flat colour of `size`, as a surface's pixels.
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

/// A surface of a window's tree, drawn flat `colour`, `size` big, at `at` in its parent.
fn tree_surface(
    key: u64,
    parent: Option<u64>,
    role: TreeSurfaceRole,
    at: (i32, i32),
    size: (u32, u32),
    colour: [u8; 4],
) -> TreeSurface {
    let size = Size::new(size.0, size.1);
    TreeSurface {
        key,
        parent,
        role,
        behind: false,
        offset: Point::new(at.0, at.1),
        alpha: 1.0,
        content: content_of(size),
        source: flat(colour, size),
        damaged: false,
        buffer_damage: None,
    }
}

/// A popup of the window itself.
fn popup(key: u64, at: (i32, i32), size: (u32, u32), colour: [u8; 4]) -> TreeSurface {
    tree_surface(key, None, TreeSurfaceRole::Popup, at, size, colour)
}

/// A subsurface of the window's own surface.
fn subsurface(key: u64, at: (i32, i32), size: (u32, u32), colour: [u8; 4]) -> TreeSurface {
    tree_surface(key, None, TreeSurfaceRole::Subsurface, at, size, colour)
}

/// A composer with an 800 by 600 output and the red window, drawn at once rather than faded in.
fn drawing() -> (Composer, OutputId, WindowId) {
    let mut composer = Composer::new();
    let output = OutputId::new(0);
    composer.set_output(output, Rect::new(0, 0, 800, 600));
    composer.set_reduced_motion(true);
    composer.begin_frame();
    composer.end_frame();
    let window = WindowId::new(1);
    map_window(&mut composer, window, WINDOW);
    (composer, output, window)
}

fn map_window(composer: &mut Composer, window: WindowId, rect: Rect) {
    let size = Size::new(rect.width, rect.height);
    composer.insert_window(window, rect);
    composer.set_window_content(window, Some(content_of(size)));
    composer.set_window_source(window, Some(flat(RED, size)));
}

/// The frame the composer describes for `output` now, with the whole output damaged so every layer is in it.
fn frame_of(composer: &mut Composer, output: OutputId) -> OutputFrame {
    composer.damage_output(output);
    composer.begin_frame();
    let mut frame = OutputFrame::new();
    composer.compose(output, &mut frame);
    composer.end_frame();
    frame
}

/// The pixels `frame` draws on an output of `size`.
fn pixels_of(frame: &OutputFrame, size: Size) -> Image {
    let mut software = Software::new(size).expect("a software renderer");
    software.draw(frame, Scale::IDENTITY).expect("the frame draws");
    software.screenshot().expect("a readback")
}

/// The pixels the first output shows now.
fn shown(composer: &mut Composer, output: OutputId) -> Image {
    let frame = frame_of(composer, output);
    pixels_of(&frame, Size::new(800, 600))
}

fn probe(image: &Image, x: i32, y: i32) -> [u8; 4] {
    image
        .colour_at(x, y)
        .unwrap_or_else(|| panic!("({x}, {y}) is on the output"))
}

/// The damage of the next frame for `output`, or `None` when nothing changed.
fn damage(composer: &mut Composer, output: OutputId) -> Option<Vec<Rect>> {
    composer.begin_frame();
    let mut frame = OutputFrame::new();
    let changed = composer.compose(output, &mut frame);
    composer.end_frame();
    changed.then(|| frame.damage().to_vec())
}

fn surface_layers(frame: &OutputFrame) -> Vec<&Surface> {
    frame
        .layers()
        .iter()
        .filter_map(|layer| match layer {
            Layer::Surface(surface) => Some(surface),
            _ => None,
        })
        .collect()
}

fn node_of(composer: &Composer, window: WindowId) -> NodeId {
    composer.window_node(window).expect("the window has a node")
}

/// The node of the surface `key` of `window`.
fn tree_node(composer: &Composer, window: WindowId, key: u64) -> NodeId {
    composer.windows[&window].tree.nodes[&key].node
}

#[test]
fn a_popup_past_the_window_edge_is_drawn_at_its_offset_above_the_window() {
    let (mut composer, output, window) = drawing();
    // The popup's corner is 10 pixels inside the window's bottom right corner, so it overlaps the window and hangs
    // past its edge: it spans (190, 190) to (230, 230).
    composer.set_window_surfaces(window, vec![popup(10, (90, 90), (40, 40), BLUE)]);
    let image = shown(&mut composer, output);

    assert_eq!(probe(&image, 150, 150), RED, "the window is drawn where it is");
    assert_eq!(
        probe(&image, 185, 185),
        RED,
        "the window shows up to the popup's corner"
    );
    assert_eq!(
        probe(&image, 195, 195),
        BLUE,
        "the popup is above the window where they overlap"
    );
    assert_eq!(
        probe(&image, 215, 215),
        BLUE,
        "the popup is drawn past the window's edge"
    );
    assert_eq!(probe(&image, 229, 229), BLUE, "the popup is drawn to its last pixel");
    assert_eq!(probe(&image, 231, 231), BACKGROUND, "nothing is drawn past the popup");

    // A window with a border ring: the ring is drawn over the window's frame and under the window's own popup, so the
    // popup shows on the window's edge lines where it crosses them.
    let node = node_of(&composer, window);
    let mut ring = Effects::new();
    ring.push(Pass::Border(Border {
        width: 2.0,
        offset: 0.0,
        inset: true,
        color: Color::WHITE,
    }))
    .expect("a pass in range");
    composer.with_scene(|scene| scene.set_effects(node, ring).expect("the effects"));
    let frame = frame_of(&mut composer, output);
    let kinds: Vec<&str> = frame
        .layers()
        .iter()
        .map(|layer| match layer {
            Layer::Surface(_) => "surface",
            Layer::Solid(_) => "solid",
            Layer::Overlay(_) => "overlay",
        })
        .collect();
    assert_eq!(
        kinds,
        ["surface", "solid", "surface"],
        "the window's content, its ring, then its popup"
    );
    let image = pixels_of(&frame, Size::new(800, 600));
    assert_eq!(
        probe(&image, 150, 199),
        WHITE,
        "the ring runs along the window's bottom edge"
    );
    assert_eq!(probe(&image, 199, 150), WHITE, "and its right edge");
    assert_eq!(
        probe(&image, 195, 199),
        BLUE,
        "the popup covers the bottom edge line where it crosses it"
    );
    assert_eq!(probe(&image, 195, 198), BLUE);
    assert_eq!(probe(&image, 199, 195), BLUE, "and the right edge line");
    assert_eq!(probe(&image, 198, 198), BLUE, "and the corner the two lines meet in");
}

#[test]
fn a_popup_follows_its_window_when_the_window_moves() {
    let (mut composer, output, window) = drawing();
    composer.set_window_surfaces(window, vec![popup(10, (90, 90), (40, 40), BLUE)]);
    shown(&mut composer, output);
    composer.place_window(window, Rect::new(300, 200, 100, 100));
    let image = shown(&mut composer, output);

    assert_eq!(
        probe(&image, 400, 300),
        BLUE,
        "the popup moved with the window's corner"
    );
    assert_eq!(probe(&image, 215, 215), BACKGROUND, "nothing is left where it was");
}

#[test]
fn a_subsurface_below_the_parent_is_drawn_behind_it() {
    let (mut composer, output, window) = drawing();
    let mut below = subsurface(10, (80, 80), (40, 40), BLUE);
    below.behind = true;
    composer.set_window_surfaces(window, vec![below]);
    let image = shown(&mut composer, output);

    assert_eq!(
        probe(&image, 190, 190),
        RED,
        "the parent covers a subsurface placed below it"
    );
    assert_eq!(
        probe(&image, 210, 210),
        BLUE,
        "the subsurface shows where the parent does not reach"
    );
    assert_eq!(probe(&image, 150, 150), RED);
}

#[test]
fn a_subsurface_above_the_parent_is_drawn_over_it() {
    let (mut composer, output, window) = drawing();
    composer.set_window_surfaces(window, vec![subsurface(10, (80, 80), (40, 40), BLUE)]);
    let image = shown(&mut composer, output);

    assert_eq!(
        probe(&image, 190, 190),
        BLUE,
        "a subsurface placed above its parent covers it"
    );
    assert_eq!(probe(&image, 210, 210), BLUE);
}

#[test]
fn place_above_and_place_below_reorder_the_subsurfaces_and_damage_them() {
    let (mut composer, output, window) = drawing();
    // Two subsurfaces beside the window that overlap each other on (240..260, 120..140).
    let blue = subsurface(10, (120, 0), (40, 40), BLUE);
    let green = subsurface(11, (140, 20), (40, 40), GREEN);
    composer.set_window_surfaces(window, vec![blue.clone(), green.clone()]);
    let image = shown(&mut composer, output);
    assert_eq!(
        probe(&image, 250, 130),
        GREEN,
        "the later sibling is above the earlier one"
    );

    composer.set_window_surfaces(window, vec![green.clone(), blue.clone()]);
    let rects = damage(&mut composer, output).expect("a reorder that changes what shows damages the surfaces");
    assert!(
        rects.iter().any(|rect| rect.contains(Point::new(250, 130))),
        "the overlap is damaged: {rects:?}"
    );
    let image = shown(&mut composer, output);
    assert_eq!(probe(&image, 250, 130), BLUE, "place_above puts the first one on top");

    // A subsurface placed below its parent leaves the siblings in front, and the scene's order follows.
    let mut below = blue;
    below.behind = true;
    composer.set_window_surfaces(window, vec![below, green]);
    let node = node_of(&composer, window);
    let blue_node = tree_node(&composer, window, 10);
    let green_node = tree_node(&composer, window, 11);
    let toplevel = composer
        .window_toplevel_node(window)
        .expect("the window's toplevel surface node");
    assert_eq!(
        composer.scene.children(node),
        Some(&[blue_node, toplevel, green_node][..]),
        "a surface behind its parent is the first child, before the node of the parent's own surface"
    );
    assert_eq!(composer.scene.behind(blue_node), Some(true));
    assert_eq!(composer.scene.behind(green_node), Some(false));
}

#[test]
fn a_submenu_is_drawn_beside_its_menu() {
    let (mut composer, output, window) = drawing();
    let menu = popup(10, (90, 0), (60, 60), GREEN);
    // The submenu hangs from the menu, so its offset is the menu's, not the window's.
    let submenu = tree_surface(11, Some(10), TreeSurfaceRole::Popup, (50, 10), (40, 40), BLUE);
    composer.set_window_surfaces(window, vec![menu, submenu]);
    let image = shown(&mut composer, output);

    assert_eq!(probe(&image, 200, 105), GREEN, "the menu is drawn at its own offset");
    assert_eq!(
        probe(&image, 245, 115),
        BLUE,
        "the submenu is above the menu it hangs from"
    );
    assert_eq!(probe(&image, 275, 125), BLUE);
    assert_eq!(
        composer.scene.parent(tree_node(&composer, window, 11)),
        Some(tree_node(&composer, window, 10)),
        "the submenu's node is under its menu's"
    );
}

#[test]
fn a_surface_whose_parent_is_not_in_the_list_is_not_drawn() {
    let (mut composer, output, window) = drawing();
    let orphan = tree_surface(11, Some(10), TreeSurfaceRole::Popup, (0, 0), (40, 40), BLUE);
    composer.set_window_surfaces(window, vec![orphan]);
    let image = shown(&mut composer, output);

    assert_eq!(
        probe(&image, 105, 105),
        RED,
        "a surface with no parent is not drawn over the window"
    );
    assert!(composer.windows[&window].tree.nodes.is_empty());
}

#[test]
fn a_surface_that_changes_parent_is_made_again_under_the_new_one() {
    let (mut composer, _output, window) = drawing();
    let menu = popup(10, (90, 0), (60, 60), GREEN);
    let under_menu = tree_surface(11, Some(10), TreeSurfaceRole::Popup, (50, 10), (40, 40), BLUE);
    composer.set_window_surfaces(window, vec![menu.clone(), under_menu]);
    let first = tree_node(&composer, window, 11);

    composer.set_window_surfaces(window, vec![menu, popup(11, (150, 10), (40, 40), BLUE)]);
    let second = tree_node(&composer, window, 11);
    assert_ne!(first, second, "a surface moved to another parent is a new node");
    assert_eq!(composer.scene.parent(second), Some(node_of(&composer, window)));
    assert!(!composer.scene.contains(first), "the old node is gone");
}

#[test]
fn a_destroyed_popup_disappears_and_the_pixels_it_held_are_damaged() {
    let (mut composer, output, window) = drawing();
    composer.set_window_surfaces(window, vec![popup(10, (90, 90), (40, 40), BLUE)]);
    shown(&mut composer, output);
    let node = tree_node(&composer, window, 10);
    composer.take_tree_changes();

    composer.set_window_surfaces(window, Vec::new());
    let rects = damage(&mut composer, output).expect("removing a popup damages what it held");
    assert!(
        rects.iter().any(|rect| rect.contains(Point::new(215, 215))),
        "the popup's rectangle is damaged: {rects:?}"
    );
    let image = shown(&mut composer, output);
    assert_eq!(probe(&image, 215, 215), BACKGROUND, "the popup is gone from the output");
    assert_eq!(probe(&image, 150, 150), RED, "the window stays");
    assert!(!composer.scene.contains(node));
    assert!(
        composer.take_tree_changes().iter().any(|change| matches!(
            change,
            TreeChange::Destroyed { node: destroyed, .. } if *destroyed == node
        )),
        "the tree is told the popup's node is gone"
    );
}

#[test]
fn only_a_surface_that_committed_is_damaged() {
    let (mut composer, output, window) = drawing();
    // Beside the window, so the window's own rectangle is not part of it.
    let mut beside = subsurface(10, (120, 0), (40, 40), BLUE);
    composer.set_window_surfaces(window, vec![beside.clone()]);
    damage(&mut composer, output);

    composer.set_window_surfaces(window, vec![beside.clone()]);
    assert_eq!(
        damage(&mut composer, output),
        None,
        "a tree that did not change and did not commit damages nothing"
    );

    beside.damaged = true;
    composer.set_window_surfaces(window, vec![beside.clone()]);
    assert_eq!(
        damage(&mut composer, output),
        Some(vec![Rect::new(220, 100, 40, 40)]),
        "a commit damages the surface's rectangle and no more"
    );

    beside.damaged = false;
    composer.set_window_surfaces(window, vec![beside]);
    assert_eq!(damage(&mut composer, output), None, "the commit is damaged once");
}

#[test]
fn a_moved_or_resized_surface_damages_where_it_was_and_where_it_is() {
    let (mut composer, output, window) = drawing();
    composer.set_window_surfaces(window, vec![popup(10, (120, 0), (40, 40), BLUE)]);
    damage(&mut composer, output);

    composer.set_window_surfaces(window, vec![popup(10, (120, 60), (50, 50), BLUE)]);
    let rects = damage(&mut composer, output).expect("a moved popup damages the output");
    for corner in [Point::new(221, 101), Point::new(221, 161), Point::new(269, 209)] {
        assert!(
            rects.iter().any(|rect| rect.contains(corner)),
            "{corner:?} is not damaged: {rects:?}"
        );
    }
}

#[test]
fn a_popup_of_a_secure_window_is_secure() {
    let (mut composer, output, window) = drawing();
    composer.set_window_surfaces(window, vec![popup(10, (90, 90), (40, 40), BLUE)]);
    composer.set_window_secure(window, true);
    let frame = frame_of(&mut composer, output);

    let layers = surface_layers(&frame);
    assert_eq!(layers.len(), 2, "the window and its popup");
    assert!(
        layers.iter().all(|layer| layer.secure),
        "the window's mark is on its popup too"
    );

    // What a capture draws in place of the frame hides both.
    let masked = frame.redacted(SecureTreatment::Mask, Rect::new(0, 0, 800, 600));
    let image = pixels_of(&masked, Size::new(800, 600));
    let in_window = probe(&image, 150, 150);
    let in_popup = probe(&image, 215, 215);
    assert_ne!(in_window, RED);
    assert_ne!(in_popup, BLUE, "the popup's pixels do not reach a capture");
    assert_eq!(in_window, in_popup, "both are replaced by the same mask");

    // A View's capture treats the whole tree as secure too.
    let node = node_of(&composer, window);
    let popup_node = tree_node(&composer, window, 10);
    let secure = composer.secure_nodes(composer.subtree(node));
    assert!(secure.contains(&node) && secure.contains(&popup_node));
}

#[test]
fn a_popup_of_a_window_that_is_not_secure_is_not() {
    let (mut composer, output, window) = drawing();
    composer.set_window_surfaces(window, vec![popup(10, (90, 90), (40, 40), BLUE)]);
    let frame = frame_of(&mut composer, output);
    assert!(!frame.has_secure());
}

#[test]
fn a_view_of_a_window_draws_its_popups() {
    let (mut composer, output, window) = drawing();
    composer.set_window_surfaces(window, vec![popup(10, (90, 90), (40, 40), BLUE)]);
    let node = node_of(&composer, window);
    let view = NodeId::new(1);
    composer.with_scene(|scene| {
        scene
            .insert(view, NodeSpec::new(Rect::new(0, 0, 300, 300)))
            .expect("a view node");
        scene
            .set_class(view, Some("view".to_owned()))
            .expect("the view's class");
        scene.set_source(view, Some(node)).expect("the view's source");
    });
    frame_of(&mut composer, output);

    let (_, picture) = composer
        .view_pictures()
        .into_iter()
        .find(|(candidate, _)| *candidate == view)
        .expect("the view was drawn");
    assert_eq!(probe(&picture, 50, 50), RED, "the window is in the view");
    assert_eq!(probe(&picture, 100, 100), BLUE, "the popup is over it");
    assert_eq!(
        probe(&picture, 125, 125),
        BLUE,
        "the popup is drawn past the window's edge"
    );
    assert_eq!(probe(&picture, 150, 150), BACKGROUND, "nothing else is");
}

/// A View whose source is a popup of a secure window is of secure content: the window's mark is on every surface of its
/// tree, whichever node the View is of. The window is not in the View's source, so only the shared rule reaches it.
#[test]
fn a_view_of_a_popup_of_a_secure_window_is_masked_in_its_capture() {
    let (mut composer, output, window) = drawing();
    composer.set_window_surfaces(window, vec![popup(10, (90, 90), (40, 40), BLUE)]);
    frame_of(&mut composer, output);
    let popup_node = tree_node(&composer, window, 10);
    let view = NodeId::new(1);
    composer.with_scene(|scene| {
        scene
            .insert(view, NodeSpec::new(Rect::new(0, 0, 300, 300)))
            .expect("a view node");
        scene
            .set_class(view, Some("view".to_owned()))
            .expect("the view's class");
        scene.set_source(view, Some(popup_node)).expect("the view's source");
    });
    frame_of(&mut composer, output);
    assert_eq!(
        probe(&captured(&composer, view), 5, 5),
        BLUE,
        "the control: the popup is in the picture"
    );

    composer.set_window_secure(window, true);
    frame_of(&mut composer, output);
    let masked = captured(&composer, view);
    assert_eq!(
        probe(&masked, 5, 5),
        [128, 128, 128, 255],
        "the secure window's popup is the mask"
    );
    assert_eq!(probe(&masked, 35, 35), [128, 128, 128, 255]);
}

#[test]
fn a_view_draws_a_subsurface_below_its_parent_behind_it() {
    let (mut composer, output, window) = drawing();
    let mut below = subsurface(10, (80, 80), (40, 40), BLUE);
    below.behind = true;
    composer.set_window_surfaces(window, vec![below]);
    let node = node_of(&composer, window);
    let view = NodeId::new(1);
    composer.with_scene(|scene| {
        scene
            .insert(view, NodeSpec::new(Rect::new(0, 0, 300, 300)))
            .expect("a view node");
        scene
            .set_class(view, Some("view".to_owned()))
            .expect("the view's class");
        scene.set_source(view, Some(node)).expect("the view's source");
    });
    frame_of(&mut composer, output);

    let (_, picture) = composer
        .view_pictures()
        .into_iter()
        .find(|(candidate, _)| *candidate == view)
        .expect("the view was drawn");
    assert_eq!(probe(&picture, 90, 90), RED, "the parent covers it in a view too");
    assert_eq!(probe(&picture, 110, 110), BLUE);
}

#[test]
fn a_tree_surface_takes_the_windows_opacity_and_tint_but_not_its_look() {
    let (mut composer, output, window) = drawing();
    let mut faded = popup(10, (90, 90), (40, 40), BLUE);
    faded.alpha = 0.5;
    composer.set_window_surfaces(window, vec![faded]);
    composer.set_window_opacity(window, 0.5);
    composer.set_window_corner_radius(window, 8.0);
    composer.set_window_tint(window, Color::new(1.0, 0.5, 0.25, 1.0));
    let node = node_of(&composer, window);
    let mut shadow = Effects::new();
    shadow
        .push(Pass::Shadow(Shadow {
            offset: Vec3::new(0.0, 4.0, 0.0),
            blur: 12.0,
            spread: 0.0,
            opacity: 1.0,
            color: Color::BLACK,
            frame: false,
            inset: false,
        }))
        .expect("a shadow");
    composer.with_scene(|scene| scene.set_effects(node, shadow).expect("the effects"));
    let frame = frame_of(&mut composer, output);

    let layers = surface_layers(&frame);
    assert_eq!(layers.len(), 2);
    let (window_layer, popup_layer) = (layers[0], layers[1]);
    assert_eq!(window_layer.opacity, 0.5);
    assert_eq!(
        popup_layer.opacity, 0.25,
        "the popup's factor times the window's opacity"
    );
    assert_eq!(
        popup_layer.tint, window_layer.tint,
        "the window's tint reaches its popup"
    );
    assert_eq!(window_layer.corner_radius, 8.0);
    assert_eq!(
        popup_layer.corner_radius, 0.0,
        "a menu is not rounded by its window's corners"
    );
    assert!(!window_layer.effects.is_empty());
    assert!(popup_layer.effects.is_empty(), "a shadow belongs to the toplevel alone");
}

#[test]
fn a_hidden_window_draws_no_popup_and_draws_it_again_when_shown() {
    let (mut composer, output, window) = drawing();
    composer.set_window_surfaces(window, vec![popup(10, (90, 90), (40, 40), BLUE)]);
    composer.set_window_visible(window, false);
    let image = shown(&mut composer, output);
    assert_eq!(
        probe(&image, 215, 215),
        BACKGROUND,
        "a hidden window's popup is hidden with it"
    );
    assert!(composer.windows[&window].tree.nodes.is_empty());

    composer.set_window_visible(window, true);
    let image = shown(&mut composer, output);
    assert_eq!(probe(&image, 215, 215), BLUE, "the tree is kept and drawn again");
}

#[test]
fn a_tree_given_before_the_window_has_a_node_is_built_with_it() {
    let mut composer = Composer::new();
    let output = OutputId::new(0);
    composer.set_output(output, Rect::new(0, 0, 800, 600));
    composer.set_reduced_motion(true);
    composer.begin_frame();
    composer.end_frame();
    let window = WindowId::new(1);
    composer.insert_window(window, WINDOW);
    composer.set_window_surfaces(window, vec![popup(10, (90, 90), (40, 40), BLUE)]);
    assert!(
        composer.windows[&window].tree.nodes.is_empty(),
        "no node yet, so no surface nodes"
    );

    composer.set_window_content(window, Some(content_of(Size::new(100, 100))));
    composer.set_window_source(window, Some(flat(RED, Size::new(100, 100))));
    let image = shown(&mut composer, output);
    assert_eq!(probe(&image, 215, 215), BLUE);
}

#[test]
fn a_closing_window_takes_its_popups_with_it() {
    let (mut composer, output, window) = drawing();
    composer.set_reduced_motion(false);
    composer.set_stock_motion();
    composer.advance_motion(MOTION_MS);
    composer.set_window_surfaces(window, vec![popup(10, (90, 90), (40, 40), BLUE)]);
    let node = node_of(&composer, window);
    let popup_node = tree_node(&composer, window, 10);

    composer.close_window(window);
    assert!(composer.windows[&window].closing.is_some(), "the window fades out");
    assert!(
        !composer.scene.contains(popup_node),
        "its popup does not fade from a buffer that may be gone"
    );
    assert!(composer.scene.contains(node));
    let frame = frame_of(&mut composer, output);
    assert_eq!(
        surface_layers(&frame).len(),
        1,
        "only the window's own picture is drawn"
    );
}

#[test]
fn a_popup_hanging_onto_the_next_output_is_drawn_there() {
    let (mut composer, first, window) = drawing();
    let second = OutputId::new(1);
    composer.set_output(second, Rect::new(800, 0, 800, 600));
    composer.damage_output(second);
    // The window sits at the right edge of the first output; its popup hangs over onto the second.
    composer.place_window(window, Rect::new(700, 100, 100, 100));
    composer.set_window_surfaces(window, vec![popup(10, (90, 0), (40, 40), BLUE)]);

    let frame = frame_of(&mut composer, second);
    let layers = surface_layers(&frame);
    assert_eq!(layers.len(), 1, "the window is not on the second output, its popup is");
    assert_eq!(
        layers[0].dst,
        Rect::new(-10, 100, 40, 40),
        "placed in the second output's own coordinates"
    );
    let image = pixels_of(&frame, Size::new(800, 600));
    assert_eq!(probe(&image, 5, 110), BLUE);
    assert_eq!(probe(&image, 35, 110), BACKGROUND);

    let image = shown(&mut composer, first);
    assert_eq!(probe(&image, 795, 110), BLUE, "and over the edge of the first");
    assert_eq!(probe(&image, 750, 150), RED);
}

#[test]
fn a_window_on_a_second_output_is_drawn_in_its_own_coordinates() {
    let (mut composer, _first, window) = drawing();
    let second = OutputId::new(1);
    composer.set_output(second, Rect::new(800, 0, 800, 600));
    composer.place_window(window, Rect::new(900, 100, 100, 100));
    composer.set_window_surfaces(window, vec![popup(10, (90, 90), (40, 40), BLUE)]);

    let frame = frame_of(&mut composer, second);
    let image = pixels_of(&frame, Size::new(800, 600));
    assert_eq!(
        probe(&image, 150, 150),
        RED,
        "the window is at (100, 100) of the second output"
    );
    assert_eq!(probe(&image, 215, 215), BLUE);
}

#[test]
fn a_popup_is_published_to_the_tree_as_a_surface_under_its_window() {
    let (mut composer, _output, window) = drawing();
    composer.take_tree_changes();
    composer.set_window_surfaces(window, vec![popup(10, (90, 80), (40, 30), BLUE)]);
    let node = node_of(&composer, window);
    let popup_node = tree_node(&composer, window, 10);
    let changes = composer.take_tree_changes();

    assert!(
        changes.iter().any(|change| matches!(
            change,
            TreeChange::Created { node: created, class, .. } if *created == popup_node && class == "surface"
        )),
        "a popup is a `surface` node: {changes:?}"
    );
    assert!(
        changes.iter().any(|change| matches!(
            change,
            TreeChange::Parented { node: moved, parent, .. } if *moved == popup_node && *parent == node
        )),
        "under its window's node: {changes:?}"
    );
    for (key, value) in [
        ("role", TreeValue::Text("popup".to_owned())),
        ("mapped", TreeValue::Bool(true)),
        ("x", TreeValue::Double(90.0)),
        ("y", TreeValue::Double(80.0)),
        ("width", TreeValue::Double(40.0)),
        ("height", TreeValue::Double(30.0)),
    ] {
        assert!(
            changes.iter().any(|change| matches!(
                change,
                TreeChange::Set { node: set, key: name, value: written }
                    if *set == popup_node && name == key && *written == value
            )),
            "{key} is published as {value:?}: {changes:?}"
        );
    }
    assert_eq!(composer.scene.class(popup_node), Some("surface"));
    assert_eq!(composer.scene.text(popup_node, "role"), Some("popup"));
    assert_eq!(
        composer.scene.input(popup_node),
        Some(false),
        "the scene's pick passes through a popup"
    );

    composer.set_window_surfaces(window, vec![popup(10, (90, 80), (40, 30), BLUE)]);
    assert!(
        composer.take_tree_changes().is_empty(),
        "an unchanged popup publishes nothing"
    );
}

#[test]
fn a_subsurface_is_published_with_its_own_role() {
    let (mut composer, _output, window) = drawing();
    composer.set_window_surfaces(window, vec![subsurface(10, (0, 0), (20, 20), BLUE)]);
    let node = tree_node(&composer, window, 10);
    assert_eq!(composer.scene.text(node, "role"), Some("subsurface"));
}

#[test]
fn only_windows_are_windows() {
    let (mut composer, output, window) = drawing();
    composer.set_window_surfaces(window, vec![popup(10, (90, 90), (40, 40), BLUE)]);
    assert_eq!(
        composer.window_stack(),
        vec![window],
        "a popup does not join the stacking order"
    );
    let popup_node = tree_node(&composer, window, 10);
    assert_eq!(composer.window_of_node(popup_node), None);
    assert_eq!(
        composer.window_at(PointF::new(215.0, 215.0), &|_, _| true),
        None,
        "the pick passes through a popup: the protocol engine finds it from its own lookup"
    );
    assert_eq!(
        composer
            .window_at(PointF::new(150.0, 150.0), &|_, _| true)
            .map(|(found, _)| found),
        Some(window)
    );
    shown(&mut composer, output);
}

#[test]
fn the_plugins_own_children_of_a_window_keep_their_place_between_the_surfaces() {
    let (mut composer, _output, window) = drawing();
    let node = node_of(&composer, window);
    let titlebar = NodeId::new(5);
    composer.with_scene(|scene| {
        let mut spec = NodeSpec::new(Rect::new(0, 0, 100, 10));
        spec.parent = Some(node);
        scene
            .insert_as(Actor::Plugin, titlebar, spec)
            .expect("a plugin node under the window");
    });
    let mut below = subsurface(10, (0, 0), (20, 20), BLUE);
    below.behind = true;
    composer.set_window_surfaces(window, vec![below, popup(11, (90, 90), (40, 40), GREEN)]);

    let behind = tree_node(&composer, window, 10);
    let above = tree_node(&composer, window, 11);
    let toplevel = composer
        .window_toplevel_node(window)
        .expect("the window's toplevel surface node");
    assert_eq!(
        composer.scene.children(node),
        Some(&[behind, toplevel, titlebar, above][..]),
        "a surface behind the window, then the window's own surface, then the plugin's node, then the surfaces above"
    );
}

/// A `Dmabuf` of `size` with one plane of `/dev/null`: the shape of a GPU buffer, which is all the composer reads.
pub(super) fn dmabuf_source(size: Size) -> SurfaceSource {
    use smithay::backend::allocator::dmabuf::{Dmabuf, DmabufFlags};
    use smithay::backend::allocator::{Fourcc, Modifier};
    let fd = std::os::fd::OwnedFd::from(std::fs::File::open("/dev/null").expect("/dev/null opens"));
    let mut builder = Dmabuf::builder(
        (size.width as i32, size.height as i32),
        Fourcc::Argb8888,
        Modifier::Linear,
        DmabufFlags::empty(),
    );
    assert!(builder.add_plane(fd, 0, size.width * 4));
    SurfaceSource::Dmabuf(gnoblin_render_frame::frame::ClientDmabuf::new(
        builder.build().expect("a one-plane dmabuf"),
        Default::default(),
    ))
}

#[test]
fn a_dmabuf_window_is_composed_as_a_dmabuf_layer() {
    let (mut composer, output, window) = drawing();
    composer.set_window_source(window, Some(dmabuf_source(Size::new(100, 100))));
    let frame = frame_of(&mut composer, output);
    let layers = surface_layers(&frame);
    assert_eq!(layers.len(), 1, "one surface layer for the one window");
    assert!(
        matches!(layers[0].source, SurfaceSource::Dmabuf(_)),
        "the layer's pixels are the dmabuf itself, which only a GPU renderer can import"
    );
    assert_eq!(layers[0].dst, WINDOW, "placed and cropped as any other buffer");
}

#[test]
fn a_window_that_shows_a_dmabuf_fades_out_drawing_the_dmabuf_itself() {
    let (mut composer, output, window) = drawing();
    composer.set_reduced_motion(false);
    composer.set_stock_motion();
    composer.set_window_source(window, Some(dmabuf_source(Size::new(100, 100))));
    composer.advance_motion(MOTION_MS);
    composer.close_window(window);
    assert!(
        composer.windows.contains_key(&window),
        "a GPU buffer is kept for the fade, so the window outlives its close"
    );

    composer.advance_motion(MOTION_MS / 2);
    let frame = frame_of(&mut composer, output);
    let layers = surface_layers(&frame);
    assert_eq!(layers.len(), 1, "the closing window draws one layer");
    assert!(
        matches!(layers[0].source, SurfaceSource::Dmabuf(_)),
        "the fade draws the GPU buffer the window showed, not a copy"
    );
    assert!(
        layers[0].opacity > 0.0 && layers[0].opacity < 1.0,
        "halfway through the fade the window is part transparent: {}",
        layers[0].opacity
    );

    composer.advance_motion(MOTION_MS);
    assert!(
        !composer.windows.contains_key(&window),
        "the window is forgotten when the fade ends, and the handle is dropped with it"
    );
}

#[test]
fn an_unmapped_window_that_shows_a_dmabuf_fades_and_stays_known() {
    let (mut composer, _output, window) = drawing();
    composer.set_reduced_motion(false);
    composer.set_stock_motion();
    composer.set_window_source(window, Some(dmabuf_source(Size::new(100, 100))));
    composer.advance_motion(MOTION_MS);
    composer.unmap_window(window);
    assert!(composer.is_fading(window));
    composer.advance_motion(MOTION_MS * 2);
    assert!(composer.windows.contains_key(&window), "an unmapped window stays known");
    assert!(!composer.is_fading(window));
}

// A window the plugin keeps after its client closed it draws the GPU buffer itself, not a copy, whether the client
// destroyed it, unmapped it or unmapped it and then destroyed it. The handle owns the plane descriptors, so the picture
// stays when the client and its `wl_buffer` are gone, with nothing read back.
#[test]
fn a_window_that_shows_a_dmabuf_lingers_drawing_the_dmabuf_itself_however_its_client_closes_it() {
    for (unmaps, destroys) in [(false, true), (true, false), (true, true)] {
        let (mut composer, output, window) = drawing();
        composer.set_window_source(window, Some(dmabuf_source(Size::new(100, 100))));
        let node = node_of(&composer, window);
        composer.with_scene(|scene| {
            scene.set_holder_attached(true);
            scene
                .set_value(node, member::window::LINGER_MS, TreeValue::Int(5_000))
                .expect("the node takes linger_ms");
        });
        if unmaps {
            composer.unmap_window(window);
        }
        if destroys {
            composer.close_window(window);
        }
        let what = format!("unmapped {unmaps}, destroyed {destroys}");
        assert!(composer.is_lingering(window), "{what}: the window lingers");
        assert_eq!(
            composer.scene.value(node, member::window::CLOSED),
            Some(&TreeValue::Bool(true)),
            "{what}: the plugin is told"
        );
        composer.advance_motion(MOTION_MS * 5);
        let frame = frame_of(&mut composer, output);
        let layers = surface_layers(&frame);
        assert_eq!(layers.len(), 1, "{what}: one layer for the window");
        assert!(
            matches!(layers[0].source, SurfaceSource::Dmabuf(_)),
            "{what}: the layer is the GPU buffer itself"
        );
        assert_eq!(layers[0].dst, WINDOW, "{what}: where the plugin left the node");

        composer.release_lingering(window);
        assert_eq!(
            composer.windows.contains_key(&window),
            !destroys,
            "{what}: a destroyed window goes with its node, an unmapped one stays known"
        );
        assert!(!composer.scene.contains(node), "{what}: the node goes at the release");
    }
}

#[test]
fn a_window_that_shows_a_dmabuf_leaves_at_once_when_motion_is_reduced() {
    let (mut composer, _output, window) = drawing();
    composer.set_window_source(window, Some(dmabuf_source(Size::new(100, 100))));
    composer.close_window(window);
    assert!(!composer.windows.contains_key(&window));
}

#[test]
fn a_view_masks_a_window_that_shows_a_dmabuf_when_nothing_can_read_it() {
    let (mut composer, _output, window) = drawing();
    composer.set_window_source(window, Some(dmabuf_source(Size::new(100, 100))));
    let node = composer
        .window_toplevel_node(window)
        .expect("a window with a buffer has a toplevel surface node");
    let pictures = composer.window_pictures(&BTreeSet::from([node]), &mut |_| None);
    let picture = pictures.get(&node).expect("a masked window has a picture, not a hole");
    assert_eq!(
        picture.colour_at(0, 0),
        Some([128, 128, 128, 255]),
        "the neutral grey a secure node is masked with"
    );
}

/// A View (node 1) of `window`'s node, drawn `300` by `300` at the origin.
fn view_of(composer: &mut Composer, window: WindowId) -> NodeId {
    let node = node_of(composer, window);
    let view = NodeId::new(1);
    composer.with_scene(|scene| {
        scene
            .insert(view, NodeSpec::new(Rect::new(0, 0, 300, 300)))
            .expect("a view node");
        scene
            .set_class(view, Some("view".to_owned()))
            .expect("the view's class");
        scene.set_source(view, Some(node)).expect("the view's source");
    });
    view
}

/// [`frame_of`], with a reader for the GPU buffers a View shows.
fn frame_reading(composer: &mut Composer, output: OutputId, reader: &mut ReadDmabuf<'_>) -> OutputFrame {
    composer.damage_output(output);
    composer.begin_frame_reading(reader);
    let mut frame = OutputFrame::new();
    composer.compose(output, &mut frame);
    composer.end_frame();
    frame
}

/// The picture a capture of `view` reads.
fn captured(composer: &Composer, view: NodeId) -> Arc<Image> {
    composer
        .view_pictures()
        .into_iter()
        .find(|(candidate, _)| *candidate == view)
        .expect("the view was drawn")
        .1
}

#[test]
fn a_view_of_a_window_that_shows_a_dmabuf_draws_the_pixels_the_reader_returns() {
    let (mut composer, output, window) = drawing();
    composer.set_window_source(window, Some(dmabuf_source(Size::new(100, 100))));
    let view = view_of(&mut composer, window);
    let reads = std::cell::Cell::new(0);
    let mut reader = |_: &smithay::backend::allocator::dmabuf::Dmabuf| {
        reads.set(reads.get() + 1);
        // Green on top, blue below: an upside-down read would swap them.
        let size = Size::new(100, 100);
        let mut pixels = Vec::new();
        for row in 0..100 {
            let colour = if row < 50 { GREEN } else { BLUE };
            pixels.extend(colour.repeat(100));
        }
        Image::new(size, 400, pixels)
    };
    frame_reading(&mut composer, output, &mut reader);
    let picture = captured(&composer, view);
    assert_eq!(probe(&picture, 50, 25), GREEN, "the window's top is the buffer's top");
    assert_eq!(probe(&picture, 50, 75), BLUE, "and its bottom is the buffer's bottom");
    assert_eq!(reads.get(), 1, "the buffer is read once for the picture");

    // Nothing changed, so the View is not redrawn and the buffer is not read again.
    frame_reading(&mut composer, output, &mut reader);
    assert_eq!(reads.get(), 1, "an unchanged View costs no readback");

    // A commit marks the window's node dirty, which redraws the View from the buffer's new pixels.
    composer.set_window_source(window, Some(dmabuf_source(Size::new(100, 100))));
    frame_reading(&mut composer, output, &mut reader);
    assert_eq!(reads.get(), 2, "a new commit is read again");
}

#[test]
fn a_secure_window_that_shows_a_dmabuf_is_masked_in_the_capture_picture_though_it_was_read() {
    let (mut composer, output, window) = drawing();
    composer.set_window_source(window, Some(dmabuf_source(Size::new(100, 100))));
    composer.set_window_secure(window, true);
    let view = view_of(&mut composer, window);
    let mut reader =
        |_: &smithay::backend::allocator::dmabuf::Dmabuf| Image::new(Size::new(100, 100), 400, GREEN.repeat(100 * 100));
    frame_reading(&mut composer, output, &mut reader);
    let picture = captured(&composer, view);
    assert_eq!(
        probe(&picture, 50, 50),
        [128, 128, 128, 255],
        "what a capture reads is the mask, whatever the reader returned"
    );
}

#[test]
fn a_reader_that_cannot_read_leaves_the_view_masked() {
    let (mut composer, output, window) = drawing();
    composer.set_window_source(window, Some(dmabuf_source(Size::new(100, 100))));
    let view = view_of(&mut composer, window);
    frame_reading(&mut composer, output, &mut |_| None);
    let picture = captured(&composer, view);
    assert_eq!(probe(&picture, 50, 50), [128, 128, 128, 255]);
}

// The window node is the window geometry: a client that draws a shadow around its window, or a bar above it, has the
// part it drew outside the geometry drawn, and not counted as the window.

/// A window picture of `size`: blue all over, the client's shadow, and red inside `geometry`, the window geometry in the
/// surface's own coordinates.
fn shadowed(size: Size, geometry: Rect) -> SurfaceSource {
    let mut pixels = Vec::with_capacity(size.width as usize * size.height as usize * 4);
    for y in 0..size.height as i32 {
        for x in 0..size.width as i32 {
            pixels.extend_from_slice(&if geometry.contains(Point::new(x, y)) { RED } else { BLUE });
        }
    }
    let image = Image::new(size, size.width as usize * 4, pixels).expect("an image of that size");
    SurfaceSource::Snapshot(Arc::new(image))
}

/// A composer with the window of a client that committed a buffer of `buffer` and set `geometry` (in the buffer's
/// coordinates, or none), placed so its window geometry is `size` big with its top left corner at `at`.
fn csd_window(
    buffer: Size,
    geometry: Option<Rect>,
    at: (i32, i32),
    size: (u32, u32),
) -> (Composer, OutputId, WindowId) {
    let (mut composer, output, window) = drawing();
    composer.place_window(window, Rect::new(at.0, at.1, size.0, size.1));
    composer.set_window_content(window, Some(content_of(buffer)));
    composer.set_window_source(
        window,
        Some(shadowed(buffer, geometry.unwrap_or(Rect::from_size(buffer)))),
    );
    composer.set_window_client_geometry(window, geometry);
    (composer, output, window)
}

/// The last number a `set` of `key` on `node` wrote in `changes`.
fn published(changes: &[TreeChange], node: NodeId, key: &str) -> Option<f64> {
    changes.iter().rev().find_map(|change| match change {
        TreeChange::Set {
            node: set,
            key: name,
            value: TreeValue::Double(number),
        } if *set == node && name == key => Some(*number),
        _ => None,
    })
}

/// The window's rectangle as the tree publishes it: x, y, width, height.
fn rect_published(composer: &mut Composer, window: WindowId) -> [Option<f64>; 4] {
    let node = node_of(composer, window);
    let changes = composer.take_tree_changes();
    ["x", "y", "width", "height"].map(|key| published(&changes, node, key))
}

#[test]
fn a_window_node_is_its_window_geometry_whatever_the_buffer_around_it() {
    // (the geometry the client set, in its surface; the buffer it committed): a shadow margin on every side, a bar above
    // the surface (a negative origin, as foot sets it), a geometry at the origin, and one of a different size.
    let cases = [
        (Rect::new(12, 12, 100, 100), Size::new(124, 124)),
        (Rect::new(0, -26, 100, 126), Size::new(100, 100)),
        (Rect::new(0, 0, 100, 100), Size::new(100, 100)),
        (Rect::new(0, 0, 80, 60), Size::new(100, 100)),
        (Rect::new(30, 20, 60, 50), Size::new(100, 100)),
    ];
    for (geometry, buffer) in cases {
        let (mut composer, _output, window) =
            csd_window(buffer, Some(geometry), (100, 100), (geometry.width, geometry.height));
        let frame = Rect::new(100, 100, geometry.width, geometry.height);
        let published = rect_published(&mut composer, window);
        assert_eq!(
            published.map(Option::unwrap_or_default),
            [100.0, 100.0, f64::from(geometry.width), f64::from(geometry.height)],
            "the tree publishes the geometry {geometry:?} of a {buffer:?} buffer, not the buffer's rectangle"
        );
        assert_eq!(
            composer.window_frame(window),
            Some(frame),
            "the frame is the geometry for {geometry:?}"
        );
        assert_eq!(
            composer.window_node_size(window),
            Some((geometry.width, geometry.height)),
            "the size a configure asks for is the geometry's for {geometry:?}"
        );
    }
}

#[test]
fn a_window_that_set_no_geometry_is_its_buffer() {
    let buffer = Size::new(124, 90);
    let (mut composer, _output, window) = csd_window(buffer, None, (100, 100), (124, 90));
    assert_eq!(
        rect_published(&mut composer, window).map(Option::unwrap_or_default),
        [100.0, 100.0, 124.0, 90.0]
    );
    // A geometry set and then unset is the buffer again.
    composer.set_window_client_geometry(window, Some(Rect::new(4, 4, 100, 70)));
    assert_eq!(
        composer.window_node_size(window),
        Some((100, 70)),
        "a geometry set after the first commit moves the node's size"
    );
    composer.set_window_client_geometry(window, None);
    assert_eq!(composer.window_node_size(window), Some((124, 90)));
}

#[test]
fn a_geometry_that_changes_is_published_again() {
    let (mut composer, _output, window) = csd_window(
        Size::new(124, 124),
        Some(Rect::new(12, 12, 100, 100)),
        (100, 100),
        (100, 100),
    );
    composer.take_tree_changes();
    composer.set_window_client_geometry(window, Some(Rect::new(8, 8, 108, 108)));
    assert_eq!(
        rect_published(&mut composer, window),
        [None, None, Some(108.0), Some(108.0)],
        "only the size changed, the node stays where the frame is"
    );
    composer.set_window_client_geometry(window, Some(Rect::new(8, 8, 108, 108)));
    assert!(
        composer.take_tree_changes().is_empty(),
        "the same geometry again publishes nothing"
    );
}

#[test]
fn a_surface_is_drawn_at_the_frames_origin_less_the_geometrys_offset() {
    // The shadow margin is 12 pixels on every side: the window is at (100, 100), and the buffer starts at (88, 88).
    let (mut composer, output, window) = csd_window(
        Size::new(124, 124),
        Some(Rect::new(12, 12, 100, 100)),
        (100, 100),
        (100, 100),
    );
    let image = shown(&mut composer, output);
    assert_eq!(probe(&image, 100, 100), RED, "the geometry's corner is the frame's");
    assert_eq!(probe(&image, 199, 199), RED);
    assert_eq!(probe(&image, 94, 94), BLUE, "the shadow is drawn outside the geometry");
    assert_eq!(probe(&image, 205, 205), BLUE);
    assert_eq!(probe(&image, 87, 87), BACKGROUND, "and stops at the buffer");
    assert_eq!(composer.window_frame(window), Some(Rect::new(100, 100, 100, 100)));
}

#[test]
fn a_commit_damages_the_shadow_outside_the_geometry() {
    let (mut composer, output, window) = csd_window(
        Size::new(124, 124),
        Some(Rect::new(12, 12, 100, 100)),
        (100, 100),
        (100, 100),
    );
    shown(&mut composer, output);
    assert_eq!(damage(&mut composer, output), None, "nothing changed");
    composer.set_window_content(window, Some(content_of(Size::new(124, 124))));
    let damaged = damage(&mut composer, output).expect("a commit damages");
    for corner in [(88, 88), (211, 211)] {
        assert!(
            damaged.iter().any(|rect| rect.contains(Point::new(corner.0, corner.1))),
            "the buffer's corner {corner:?} is damaged, not only the geometry: {damaged:?}"
        );
    }
}

#[test]
fn a_bar_above_the_surface_is_inside_the_window() {
    // Foot: the main surface is 100 by 100 and the geometry starts 26 above it, so a 26 pixel subsurface bar at (0, -26)
    // is the top of the window, and the window is 100 by 126 with its corner where the bar's is.
    let geometry = Rect::new(0, -26, 100, 126);
    let (mut composer, output, window) = csd_window(Size::new(100, 100), Some(geometry), (100, 100), (100, 126));
    composer.set_window_surfaces(window, vec![subsurface(10, (0, -26), (100, 26), GREEN)]);
    let bar = tree_node(&composer, window, 10);
    let changes = composer.take_tree_changes();
    assert_eq!(
        (published(&changes, bar, "x"), published(&changes, bar, "y")),
        (Some(0.0), Some(0.0)),
        "the bar is at the window's top left, the node's own origin: {changes:?}"
    );
    let image = shown(&mut composer, output);
    assert_eq!(
        probe(&image, 150, 110),
        GREEN,
        "the bar is on screen at the frame's top"
    );
    assert_eq!(probe(&image, 150, 150), RED, "the main surface is below it");
    assert_eq!(probe(&image, 150, 99), BACKGROUND, "and nothing is above the window");
    assert_eq!(probe(&image, 150, 225), RED);
    assert_eq!(probe(&image, 150, 227), BACKGROUND);
}

#[test]
fn a_popup_is_placed_from_the_surface_origin_and_published_from_the_geometry_origin() {
    let (mut composer, output, window) = csd_window(
        Size::new(124, 124),
        Some(Rect::new(12, 12, 100, 100)),
        (100, 100),
        (100, 100),
    );
    // The surface starts at (88, 88). A popup the compositor placed at (90, 80) in it is at (178, 168).
    composer.set_window_surfaces(window, vec![popup(10, (90, 80), (40, 30), GREEN)]);
    let popup_node = tree_node(&composer, window, 10);
    let changes = composer.take_tree_changes();
    assert_eq!(
        (
            published(&changes, popup_node, "x"),
            published(&changes, popup_node, "y")
        ),
        (Some(78.0), Some(68.0)),
        "the popup's place is relative to the window's node, the geometry: {changes:?}"
    );
    let image = shown(&mut composer, output);
    assert_eq!(probe(&image, 180, 170), GREEN);
    assert_eq!(probe(&image, 176, 170), RED, "the window itself is left of the popup");
}

#[test]
fn the_pick_is_the_geometry_and_the_surface_tree_extent_the_client_asks_to_be_hit_over() {
    let (mut composer, _output, window) = csd_window(
        Size::new(124, 124),
        Some(Rect::new(12, 12, 100, 100)),
        (100, 100),
        (100, 100),
    );
    let near = |found: Option<(WindowId, PointF)>, expected: (f64, f64)| {
        let (found, local) = found.expect("the window is hit");
        assert_eq!(found, window);
        assert!(
            (local.x - expected.0).abs() < 1e-6 && (local.y - expected.1).abs() < 1e-6,
            "the point is {local:?}, expected {expected:?}"
        );
    };
    near(
        composer.window_at(PointF::new(150.0, 160.0), &|_, _| true),
        (50.0, 60.0),
    );
    assert_eq!(
        composer.window_at(PointF::new(94.0, 94.0), &|_, _| true),
        None,
        "the shadow is not the window until the surface says it is hit there"
    );
    composer.set_window_hit_extent(window, Some(Rect::new(0, 0, 124, 124)));
    near(composer.window_at(PointF::new(94.0, 94.0), &|_, _| true), (-6.0, -6.0));
}

#[test]
fn a_maximised_frame_fills_the_output_with_the_geometry_and_the_shadow_is_off_screen() {
    let (mut composer, output, window) = csd_window(
        Size::new(124, 124),
        Some(Rect::new(12, 12, 100, 100)),
        (100, 100),
        (100, 100),
    );
    // The window manager maximises it: the frame is the output, and the client answers with a geometry that size.
    composer.place_window(window, Rect::new(0, 0, 800, 600));
    composer.set_window_content(window, Some(content_of(Size::new(824, 624))));
    composer.set_window_source(window, Some(shadowed(Size::new(824, 624), Rect::new(12, 12, 800, 600))));
    composer.set_window_client_geometry(window, Some(Rect::new(12, 12, 800, 600)));
    assert_eq!(composer.window_frame(window), Some(Rect::new(0, 0, 800, 600)));
    assert_eq!(composer.window_node_size(window), Some((800, 600)));
    let image = shown(&mut composer, output);
    for corner in [(0, 0), (799, 0), (0, 599), (799, 599)] {
        assert_eq!(
            probe(&image, corner.0, corner.1),
            RED,
            "the output's corner {corner:?} is the window, not the shadow around it"
        );
    }
}

#[test]
fn a_view_of_a_window_shows_the_whole_surface_the_client_drew_where_its_camera_frames_it() {
    let (mut composer, output, window) = csd_window(
        Size::new(124, 124),
        Some(Rect::new(12, 12, 100, 100)),
        (100, 100),
        (100, 100),
    );
    let view = view_of(&mut composer, window);
    frame_reading(&mut composer, output, &mut |_| None);
    let picture = captured(&composer, view);
    assert_eq!(probe(&picture, 0, 0), RED, "the window's corner is the picture's");
    assert_eq!(probe(&picture, 99, 99), RED);
    for shadow in [probe(&picture, 100, 100), probe(&picture, 105, 50)] {
        assert_eq!(
            shadow, BLUE,
            "the shadow the client drew past the geometry is part of the window"
        );
    }
    assert_eq!(
        probe(&picture, 115, 50),
        BACKGROUND,
        "and past the surface the View shows nothing of the window"
    );
}

// The plugin host places, restacks and hides the surfaces of a window (`placement_override`, `stack` and
// `visible` on a `surface` node), and the composer draws and reports what it wrote.

/// The plugin writes `values` on `node` as a transaction would: its place as the node's offset and as its `x` and `y`
/// values, the rest as values.
fn plugin_writes(composer: &mut Composer, node: NodeId, at: Option<(f32, f32)>, values: &[(&str, TreeValue)]) {
    composer.with_scene(|scene| {
        if let Some((x, y)) = at {
            scene
                .set_property(node, VisualProperty::OffsetX, PropertyValue::Number(x))
                .expect("x");
            scene
                .set_property(node, VisualProperty::OffsetY, PropertyValue::Number(y))
                .expect("y");
            scene.set_value(node, "x", TreeValue::Double(f64::from(x))).expect("x");
            scene.set_value(node, "y", TreeValue::Double(f64::from(y))).expect("y");
        }
        for (key, value) in values {
            scene.set_value(node, key, value.clone()).expect("a value");
        }
    });
}

fn plugin_holds(composer: &mut Composer, holds: bool) {
    composer.with_scene(|scene| scene.set_holder_attached(holds));
    composer.follow_placement();
}

#[test]
fn a_subsurface_the_plugin_placed_is_drawn_where_it_wrote_and_where_the_client_put_it_again_after_the_detach() {
    let (mut composer, output, window) = drawing();
    composer.set_window_surfaces(window, vec![subsurface(10, (10, 10), (20, 20), BLUE)]);
    let before = shown(&mut composer, output);
    assert_eq!(probe(&before, 115, 115), BLUE, "the control: the client's place");

    plugin_holds(&mut composer, true);
    let node = tree_node(&composer, window, 10);
    plugin_writes(
        &mut composer,
        node,
        Some((60.0, 60.0)),
        &[("placement_override", TreeValue::Bool(true))],
    );
    assert_eq!(
        composer.follow_surface_plugin(),
        vec![TreeOwner::Window(window)],
        "the window is told it changed"
    );
    let image = shown(&mut composer, output);
    assert_eq!(probe(&image, 115, 115), RED, "the subsurface left the client's place");
    assert_eq!(probe(&image, 165, 165), BLUE, "and is where the plugin wrote");
    assert_eq!(
        composer.follow_surface_plugin(),
        Vec::<TreeOwner>::new(),
        "a change is noticed once"
    );

    // The client commits again: its own place is not the one drawn while the plugin places the surface.
    composer.set_window_surfaces(window, vec![subsurface(10, (10, 10), (20, 20), BLUE)]);
    let image = shown(&mut composer, output);
    assert_eq!(
        probe(&image, 165, 165),
        BLUE,
        "the plugin's place survives the client's commit"
    );
    assert_eq!(probe(&image, 115, 115), RED);

    plugin_holds(&mut composer, false);
    let image = shown(&mut composer, output);
    assert_eq!(
        probe(&image, 115, 115),
        BLUE,
        "the client's place is back once the plugin lets go"
    );
    assert_eq!(probe(&image, 165, 165), RED);
    assert_eq!(
        composer.scene.value(node, "placement_override"),
        Some(&TreeValue::Bool(false)),
        "the override is released"
    );
}

#[test]
fn a_surface_the_plugin_did_not_place_keeps_the_place_it_has_whatever_the_plugin_wrote_there() {
    let (mut composer, output, window) = drawing();
    composer.set_window_surfaces(window, vec![subsurface(10, (10, 10), (20, 20), BLUE)]);
    plugin_holds(&mut composer, true);
    let node = tree_node(&composer, window, 10);
    composer.take_tree_changes();
    plugin_writes(&mut composer, node, Some((60.0, 60.0)), &[]);
    composer.set_window_surfaces(window, vec![subsurface(10, (10, 10), (20, 20), BLUE)]);
    let image = shown(&mut composer, output);
    assert_eq!(
        probe(&image, 115, 115),
        BLUE,
        "the write is not honoured without the override"
    );
    assert!(
        composer.take_tree_changes().iter().any(|change| matches!(
            change,
            TreeChange::Set { node: set, key, value: TreeValue::Double(x) } if *set == node && key == "x" && *x == 10.0
        )),
        "the plugin is told where the surface really is"
    );
}

#[test]
fn a_popup_stays_where_the_protocol_configured_it_because_the_protocol_engine_moves_it() {
    let (mut composer, output, window) = drawing();
    composer.set_window_surfaces(window, vec![popup(10, (90, 90), (40, 40), BLUE)]);
    plugin_holds(&mut composer, true);
    let node = tree_node(&composer, window, 10);
    plugin_writes(
        &mut composer,
        node,
        Some((0.0, 0.0)),
        &[("placement_override", TreeValue::Bool(true))],
    );
    composer.follow_surface_plugin();
    let image = shown(&mut composer, output);
    assert_eq!(
        probe(&image, 215, 215),
        BLUE,
        "a popup moves with its configure, not with the node"
    );
    assert_eq!(
        composer.surface_plugin(TreeOwner::Window(window)),
        vec![SurfacePlugin {
            key: 10,
            role: TreeSurfaceRole::Popup,
            placed: Some((90.0, 90.0)),
            hidden: false,
        }],
        "and the node says where it is, not what the plugin asked"
    );
}

#[test]
fn the_plugins_stack_orders_surfaces_that_share_a_parent_and_a_negative_one_goes_behind_the_parent() {
    let (mut composer, output, window) = drawing();
    composer.set_window_surfaces(
        window,
        vec![
            subsurface(10, (10, 10), (20, 20), BLUE),
            subsurface(11, (10, 10), (20, 20), GREEN),
        ],
    );
    let image = shown(&mut composer, output);
    assert_eq!(
        probe(&image, 115, 115),
        GREEN,
        "the control: the later surface is on top"
    );

    plugin_holds(&mut composer, true);
    let blue = tree_node(&composer, window, 10);
    plugin_writes(
        &mut composer,
        blue,
        None,
        &[
            ("placement_override", TreeValue::Bool(true)),
            ("stack", TreeValue::Int(1)),
        ],
    );
    composer.follow_surface_plugin();
    let image = shown(&mut composer, output);
    assert_eq!(probe(&image, 115, 115), BLUE, "stack 1 raises it over the other");
    let order = composer.pick_order(TreeOwner::Window(window));
    assert_eq!(
        order.iter().map(|surface| surface.key).collect::<Vec<_>>(),
        vec![Some(10), Some(11), None],
        "and the pointer finds it first, then the other, then the window"
    );

    plugin_writes(&mut composer, blue, None, &[("stack", TreeValue::Int(-1))]);
    composer.follow_surface_plugin();
    let image = shown(&mut composer, output);
    assert_eq!(
        probe(&image, 115, 115),
        GREEN,
        "a negative stack is behind its parent, and the other is over the window"
    );
    let order = composer.pick_order(TreeOwner::Window(window));
    assert_eq!(
        order.iter().map(|surface| surface.key).collect::<Vec<_>>(),
        vec![Some(11), None, Some(10)],
        "the pointer reaches it last"
    );
}

#[test]
fn a_surface_the_plugin_hid_is_not_drawn_or_picked_and_nor_is_anything_that_hangs_from_it() {
    let (mut composer, output, window) = drawing();
    let child = tree_surface(11, Some(10), TreeSurfaceRole::Subsurface, (5, 5), (10, 10), GREEN);
    composer.set_window_surfaces(window, vec![subsurface(10, (10, 10), (30, 30), BLUE), child]);
    let image = shown(&mut composer, output);
    assert_eq!(probe(&image, 112, 112), BLUE);
    assert_eq!(probe(&image, 118, 118), GREEN, "the control: both are drawn");

    plugin_holds(&mut composer, true);
    let node = tree_node(&composer, window, 10);
    composer.with_scene(|scene| scene.set_visible(node, false).expect("hide"));
    let image = shown(&mut composer, output);
    assert_eq!(probe(&image, 112, 112), RED, "the hidden surface is gone");
    assert_eq!(probe(&image, 118, 118), RED, "and so is the one under it");
    assert_eq!(
        composer
            .pick_order(TreeOwner::Window(window))
            .iter()
            .map(|surface| surface.key)
            .collect::<Vec<_>>(),
        vec![None],
        "the pointer reaches neither"
    );
    assert_eq!(
        composer.surface_plugin(TreeOwner::Window(window)),
        vec![SurfacePlugin {
            key: 10,
            role: TreeSurfaceRole::Subsurface,
            placed: None,
            hidden: true,
        }]
    );

    plugin_holds(&mut composer, false);
    assert_eq!(
        probe(&shown(&mut composer, output), 112, 112),
        BLUE,
        "the detach shows it again"
    );
}

#[test]
fn the_pick_order_is_the_draw_order_with_popups_above_everything() {
    let (mut composer, _output, window) = drawing();
    let mut below = subsurface(10, (80, 80), (10, 10), BLUE);
    below.behind = true;
    let above = subsurface(11, (5, 5), (10, 10), GREEN);
    composer.set_window_surfaces(window, vec![below, above, popup(12, (90, 90), (40, 40), BLUE)]);
    let order = composer.pick_order(TreeOwner::Window(window));
    assert_eq!(
        order,
        vec![
            PickSurface {
                key: Some(12),
                popup: true,
                origin: (90, 90)
            },
            PickSurface {
                key: Some(11),
                popup: false,
                origin: (5, 5)
            },
            PickSurface {
                key: None,
                popup: false,
                origin: (0, 0)
            },
            PickSurface {
                key: Some(10),
                popup: false,
                origin: (80, 80)
            },
        ]
    );
}

/// A window's popups are drawn apart from the window, above every window and the `top` layer, except one the plugin put behind
/// the window, which is drawn with it: the pointer finds that one with the window's surfaces, where it is drawn.
#[test]
fn a_popup_the_plugin_put_behind_its_window_is_picked_with_the_window() {
    let (mut composer, _output, window) = drawing();
    composer.set_window_surfaces(window, vec![popup(12, (90, 90), (40, 40), BLUE)]);
    let picked = |composer: &Composer| composer.pick_order(TreeOwner::Window(window));
    assert_eq!(
        picked(&composer)[0],
        PickSurface {
            key: Some(12),
            popup: true,
            origin: (90, 90)
        },
        "the control: a popup in front of its window is drawn with the popups"
    );

    plugin_holds(&mut composer, true);
    let node = tree_node(&composer, window, 12);
    plugin_writes(
        &mut composer,
        node,
        None,
        &[
            ("placement_override", TreeValue::Bool(true)),
            ("stack", TreeValue::Int(-1)),
        ],
    );
    composer.follow_surface_plugin();
    assert_eq!(
        picked(&composer),
        vec![
            PickSurface {
                key: None,
                popup: false,
                origin: (0, 0)
            },
            PickSurface {
                key: Some(12),
                popup: false,
                origin: (90, 90)
            },
        ],
        "behind its window it is drawn and picked with the window, under it"
    );
}

#[test]
fn a_subsurface_the_plugin_moved_outside_its_window_is_reachable_there() {
    let (mut composer, _output, window) = drawing();
    composer.set_window_surfaces(window, vec![subsurface(10, (10, 10), (20, 20), BLUE)]);
    plugin_holds(&mut composer, true);
    let node = tree_node(&composer, window, 10);
    plugin_writes(
        &mut composer,
        node,
        Some((300.0, 10.0)),
        &[("placement_override", TreeValue::Bool(true))],
    );
    composer.follow_surface_plugin();
    let window_node = node_of(&composer, window);
    let hit = composer.scene.hit_test(PointF::new(410.0, 115.0));
    assert_eq!(
        hit.map(|hit| hit.node),
        Some(window_node),
        "the window takes hits over the moved subsurface"
    );
}

#[test]
fn a_layer_surfaces_node_carries_its_request_and_is_the_plugins_to_place() {
    let (mut composer, _output, _window) = drawing();
    let info = LayerNodeInfo {
        namespace: "bar".to_owned(),
        layer: LayerBand::Top,
        anchor: vec!["top".to_owned(), "left".to_owned(), "right".to_owned()],
        margin: [1.0, 2.0, 3.0, 4.0],
        requested: [0.0, 30.0],
        zone: 30.0,
        mapped: true,
    };
    let node = composer.add_layer_node(&info).expect("a node");
    composer.update_layer_node(node, &info, Rect::new(0, 0, 800, 30), false);
    let changes = composer.take_tree_changes();
    assert!(
        changes.iter().any(|change| matches!(change, TreeChange::Created { node: created, class, .. } if *created == node && class == "surface")),
        "the node is announced as a surface"
    );
    for (key, value) in [
        ("role", TreeValue::Text("layer".to_owned())),
        ("namespace", TreeValue::Text("bar".to_owned())),
        ("layer", TreeValue::Text("top".to_owned())),
        (
            "anchor",
            TreeValue::ListText(vec!["top".to_owned(), "left".to_owned(), "right".to_owned()]),
        ),
        ("requested_size", TreeValue::ListDouble(vec![0.0, 30.0])),
        ("exclusive_zone", TreeValue::Double(30.0)),
        ("width", TreeValue::Double(800.0)),
    ] {
        assert!(
            changes.iter().any(|change| matches!(change, TreeChange::Set { node: set, key: name, value: held } if *set == node && name == key && *held == value)),
            "{key} is published"
        );
    }
    assert_eq!(composer.layer_override(node), None, "no plugin, no override");

    plugin_holds(&mut composer, true);
    assert_eq!(
        composer.layer_override(node),
        None,
        "a plugin that has not asked for the override has none"
    );
    plugin_writes(
        &mut composer,
        node,
        Some((100.0, 20.0)),
        &[
            ("placement_override", TreeValue::Bool(true)),
            ("reserve", TreeValue::ListDouble(vec![0.0, 0.0, 0.0, 12.0])),
        ],
    );
    composer.with_scene(|scene| scene.set_bounds(node, Rect::new(0, 0, 400, 30)).expect("size"));
    assert_eq!(
        composer.layer_override(node),
        Some(LayerOverride {
            rect: Rect::new(100, 20, 400, 30),
            reserve: Some(gnoblin_types::Insets::new(0, 0, 0, 12)),
        })
    );

    // The plugin lets go: the override is released and the node is the protocol's again.
    plugin_holds(&mut composer, false);
    assert_eq!(composer.layer_override(node), None);
    composer.update_layer_node(node, &info, Rect::new(0, 0, 800, 30), false);
    assert_eq!(composer.scene.bounds(node), Some(Rect::new(0, 0, 800, 30)));
    assert_eq!(
        composer.scene.value(node, "reserve"),
        Some(&TreeValue::ListDouble(Vec::new()))
    );
    composer.remove_layer_node(node);
    assert!(composer.scene.bounds(node).is_none(), "the node went with its surface");
}

// -- The bands of the plugin's nodes against the layer surfaces ----------------------------------------------------------

const WHITE: [u8; 4] = [255, 255, 255, 255];
const YELLOW: [u8; 4] = [255, 255, 0, 255];

/// A mapped layer surface on `layer` at `rect` of the output, drawn flat `colour`.
fn layer_surface(composer: &mut Composer, layer: LayerBand, rect: Rect, colour: [u8; 4]) -> NodeId {
    let info = LayerNodeInfo {
        namespace: layer.name().to_owned(),
        layer,
        anchor: Vec::new(),
        margin: [0.0; 4],
        requested: [f64::from(rect.width), f64::from(rect.height)],
        zone: 0.0,
        mapped: true,
    };
    let node = composer.add_layer_node(&info).expect("a node");
    composer.update_layer_node(node, &info, rect, false);
    let size = Size::new(rect.width, rect.height);
    composer.set_layer_content(node, Some((content_of(size), flat(colour, size), None)), false);
    node
}

/// A `buffer` node the plugin made at `rect` under `parent` (a root when `None`), a picture of `colour` the size of the
/// rectangle, in `band`.
fn plugin_buffer(
    composer: &mut Composer,
    raw: u64,
    parent: Option<NodeId>,
    rect: Rect,
    colour: [u8; 4],
    band: Band,
) -> NodeId {
    let id = NodeId::new(raw);
    let mut pixels: Vec<u8> = [u32::from_le_bytes(*b"GBUF"), rect.width, rect.height, 0]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    pixels.extend(colour.repeat(rect.width as usize * rect.height as usize));
    composer.with_scene(|scene| {
        let mut spec = NodeSpec::new(rect);
        spec.parent = parent;
        scene
            .insert_as(Actor::Plugin, id, spec)
            .expect("a node of the plugin's");
        scene
            .set_class(id, Some(member::class::BUFFER.to_owned()))
            .expect("the buffer's class");
        scene.set_pixels(id, pixels).expect("the buffer's picture");
        scene.set_band(id, band).expect("the band");
    });
    id
}

fn set_band(composer: &mut Composer, node: NodeId, band: Band) {
    composer.with_scene(|scene| scene.set_band(node, band).expect("the band"));
}

/// The visual bell's case: a flash over the whole output covers a bar on the `top` layer and a launcher on the `overlay`
/// layer only once the plugin puts it at `overlay`, and the bar's open menu stays over it in every band. At `top` it
/// covers the bar and stays under the launcher.
#[test]
fn a_plugin_node_at_overlay_covers_every_layer_surface_but_the_popup_of_one() {
    let (mut composer, output, _window) = drawing();
    let bar = layer_surface(&mut composer, LayerBand::Top, Rect::new(0, 0, 800, 30), GREEN);
    composer.set_layer_surfaces(bar, vec![popup(10, (20, 20), (40, 40), BLUE)]);
    let _launcher = layer_surface(&mut composer, LayerBand::Overlay, Rect::new(600, 300, 50, 50), YELLOW);
    let flash = plugin_buffer(&mut composer, 1, None, Rect::new(0, 0, 800, 600), WHITE, Band::Normal);

    let image = shown(&mut composer, output);
    assert_eq!(
        probe(&image, 400, 10),
        GREEN,
        "the control: at normal the bar is over the flash"
    );
    assert_eq!(probe(&image, 610, 310), YELLOW, "and so is the launcher");
    assert_eq!(probe(&image, 150, 150), WHITE, "the flash covers the window");
    assert_eq!(probe(&image, 40, 40), BLUE, "the bar's menu is over it");

    set_band(&mut composer, flash, Band::Overlay);
    let damaged = damage(&mut composer, output).expect("a band change makes a frame");
    assert!(
        damaged
            .iter()
            .any(|rect| rect.intersection(Rect::new(0, 0, 800, 30)).is_some()),
        "the bar's strip is damaged: {damaged:?}"
    );
    let image = shown(&mut composer, output);
    assert_eq!(probe(&image, 400, 10), WHITE, "at overlay the flash covers the bar");
    assert_eq!(probe(&image, 610, 310), WHITE, "and the launcher");
    assert_eq!(probe(&image, 150, 150), WHITE, "and the window");
    assert_eq!(probe(&image, 40, 40), BLUE, "and the bar's menu stays over it");

    set_band(&mut composer, flash, Band::Top);
    let image = shown(&mut composer, output);
    assert_eq!(probe(&image, 400, 10), WHITE, "at top the flash covers the bar");
    assert_eq!(probe(&image, 610, 310), YELLOW, "and the launcher covers the flash");
    assert_eq!(probe(&image, 40, 40), BLUE, "the menu is over every band");
}

/// A window of `rect` drawn flat white, as a video that fills the output is.
fn map_covering(composer: &mut Composer, window: WindowId, rect: Rect) {
    let size = Size::new(rect.width, rect.height);
    composer.insert_window(window, rect);
    composer.set_window_content(window, Some(content_of(size)));
    composer.set_window_source(window, Some(flat(WHITE, size)));
}

/// A fullscreen window covers the panel level of its output: a bar of the `top` layer and a node of the plugin's at the `top`
/// band, which are both over the windows, are not drawn over it, and the `overlay` level still is. The panels are back when
/// the window leaves fullscreen, and when another window of the output takes the keyboard.
#[test]
fn a_fullscreen_window_covers_the_panel_level_and_not_the_overlay() {
    let (mut composer, output, window) = drawing();
    let _bar = layer_surface(&mut composer, LayerBand::Top, Rect::new(0, 0, 800, 30), GREEN);
    let _dock = plugin_buffer(&mut composer, 1, None, Rect::new(0, 570, 800, 30), BLUE, Band::Top);
    let _osd = layer_surface(&mut composer, LayerBand::Overlay, Rect::new(360, 280, 80, 40), YELLOW);
    let image = shown(&mut composer, output);
    assert_eq!(
        probe(&image, 400, 10),
        GREEN,
        "the control: the bar is over the windows"
    );
    assert_eq!(probe(&image, 400, 585), BLUE, "and so is the plugin's panel");
    assert_eq!(probe(&image, 400, 300), YELLOW, "and the overlay");
    assert!(!composer.panels_covered(output), "no window is fullscreen");

    let video = WindowId::new(2);
    map_covering(&mut composer, video, Rect::new(0, 0, 800, 600));
    composer.set_window_state(video, [false, true, false, false]);
    let image = shown(&mut composer, output);
    assert_eq!(probe(&image, 400, 10), WHITE, "the fullscreen window covers the bar");
    assert_eq!(probe(&image, 400, 585), WHITE, "and the plugin's panel");
    assert_eq!(probe(&image, 150, 150), WHITE, "and the window under it");
    assert_eq!(probe(&image, 400, 300), YELLOW, "the overlay stays over it");
    assert!(composer.panels_covered(output));
    assert!(
        composer.panels_covered_at(PointF::new(400.0, 10.0)),
        "the pointer does not find the covered bar either"
    );

    composer.set_window_state(video, [false, false, false, false]);
    let image = shown(&mut composer, output);
    assert_eq!(
        probe(&image, 400, 10),
        GREEN,
        "the bar is back once the window leaves fullscreen"
    );
    assert_eq!(probe(&image, 400, 585), BLUE, "and the plugin's panel");
    assert!(!composer.panels_covered_at(PointF::new(400.0, 10.0)));

    composer.set_window_state(video, [false, true, false, false]);
    assert_eq!(probe(&shown(&mut composer, output), 400, 10), WHITE, "covered again");
    // Another window of the output takes the keyboard: a change of focus alone damages no pixel, and the panels come back.
    composer.set_window_state(window, [true, false, false, false]);
    let damaged = damage(&mut composer, output).expect("a change of the covered panels makes a frame");
    assert!(
        damaged
            .iter()
            .any(|rect| rect.intersection(Rect::new(0, 0, 800, 30)).is_some()),
        "the bar's strip is damaged: {damaged:?}"
    );
    let image = shown(&mut composer, output);
    assert_eq!(
        probe(&image, 400, 10),
        GREEN,
        "the bar is back while another window has the keyboard"
    );
    assert_eq!(probe(&image, 400, 585), BLUE, "and the plugin's panel");

    composer.set_window_state(window, [false, false, false, false]);
    assert_eq!(
        probe(&shown(&mut composer, output), 400, 10),
        WHITE,
        "covered again once the fullscreen window is the one that is left"
    );
}

/// A fullscreen window covers the panels of the output it is on and no other.
#[test]
fn a_fullscreen_window_covers_the_panels_of_its_own_output_only() {
    let (mut composer, first, _window) = drawing();
    let second = OutputId::new(1);
    composer.set_output(second, Rect::new(800, 0, 800, 600));
    let _bar = layer_surface(&mut composer, LayerBand::Top, Rect::new(800, 0, 800, 30), GREEN);
    let video = WindowId::new(2);
    map_covering(&mut composer, video, Rect::new(0, 0, 800, 600));
    composer.set_window_state(video, [false, true, false, false]);

    let _ = frame_of(&mut composer, first);
    assert!(composer.panels_covered(first), "the output the window is on");
    assert!(!composer.panels_covered(second), "not the other one");
    let image = pixels_of(&frame_of(&mut composer, second), Size::new(800, 600));
    assert_eq!(probe(&image, 400, 10), GREEN, "the second output keeps its bar");
    assert!(!composer.panels_covered_at(PointF::new(1200.0, 10.0)));
    assert!(composer.panels_covered_at(PointF::new(400.0, 10.0)));
}

/// gnoblin #783: a window's popups are drawn above every window and the `top` layer, so a menu that hangs past its window over a
/// dock is drawn over the dock, and the `overlay` layer is drawn over them.
#[test]
fn a_window_popup_is_drawn_above_the_top_layer_and_under_the_overlay_layer() {
    let (mut composer, output, window) = drawing();
    // The popup spans (190, 190) to (230, 230): over the window's corner, another window and a dock across the output.
    composer.set_window_surfaces(window, vec![popup(10, (90, 90), (40, 40), BLUE)]);
    map_window(&mut composer, WindowId::new(2), Rect::new(185, 185, 10, 10));
    let _dock = layer_surface(&mut composer, LayerBand::Top, Rect::new(0, 205, 800, 60), GREEN);
    let _osd = layer_surface(&mut composer, LayerBand::Overlay, Rect::new(220, 220, 20, 20), YELLOW);
    let image = shown(&mut composer, output);
    assert_eq!(probe(&image, 300, 230), GREEN, "the control: the dock is drawn");
    assert_eq!(probe(&image, 187, 187), RED, "and the other window");
    assert_eq!(probe(&image, 210, 210), BLUE, "the popup is drawn over the dock");
    assert_eq!(probe(&image, 192, 192), BLUE, "and over the other window");
    assert_eq!(
        probe(&image, 225, 225),
        YELLOW,
        "the overlay layer is drawn over the popup"
    );
    assert_eq!(probe(&image, 215, 225), BLUE, "the popup shows beside it");
}

/// The bands under the windows: a node at `background` is over the wallpaper and under a surface of the `bottom` layer,
/// one at `bottom` is over that surface and under the windows, and the nodes of one band are drawn in the tree's order.
#[test]
fn the_bands_under_the_windows_sit_between_the_layers_and_keep_the_trees_order() {
    let (mut composer, output, _window) = drawing();
    let _wallpaper = layer_surface(&mut composer, LayerBand::Background, Rect::new(0, 0, 800, 600), GREEN);
    let _desktop = layer_surface(&mut composer, LayerBand::Bottom, Rect::new(300, 300, 100, 100), YELLOW);
    let low = plugin_buffer(
        &mut composer,
        1,
        None,
        Rect::new(250, 250, 100, 100),
        WHITE,
        Band::Background,
    );
    let _over_low = plugin_buffer(
        &mut composer,
        2,
        None,
        Rect::new(260, 260, 20, 20),
        BLUE,
        Band::Background,
    );
    let _widget = plugin_buffer(&mut composer, 3, None, Rect::new(380, 380, 50, 50), BLUE, Band::Bottom);
    let _under_window = plugin_buffer(
        &mut composer,
        4,
        None,
        Rect::new(150, 150, 100, 100),
        BLUE,
        Band::Bottom,
    );

    let image = shown(&mut composer, output);
    assert_eq!(
        probe(&image, 255, 255),
        WHITE,
        "a node at background is over the wallpaper"
    );
    assert_eq!(
        probe(&image, 265, 265),
        BLUE,
        "the later node of the band is over the earlier one"
    );
    assert_eq!(probe(&image, 310, 310), YELLOW, "and the bottom layer is over the band");
    assert_eq!(
        probe(&image, 390, 390),
        BLUE,
        "a node at bottom is over the bottom layer"
    );
    assert_eq!(probe(&image, 160, 160), RED, "and under the window");
    assert_eq!(probe(&image, 220, 220), BLUE, "and shows past the window's edge");
    assert_eq!(probe(&image, 500, 500), GREEN, "the wallpaper is under everything");

    set_band(&mut composer, low, Band::Normal);
    let image = shown(&mut composer, output);
    assert_eq!(
        probe(&image, 310, 310),
        WHITE,
        "back at normal the node is over the bottom layer"
    );
    assert_eq!(probe(&image, 265, 265), WHITE, "and over the node still at background");
}

/// The node of the plugin's a ray landed on, if it landed on one.
fn landed_node(landing: Option<Landing>) -> Option<NodeId> {
    match landing? {
        Landing::Node(node, _) => Some(node),
        Landing::Window(..) | Landing::Nowhere => None,
    }
}

/// A ray finds the plugin's nodes of one band only in that band: the windows are in `normal`, so a node at `top` under a
/// window in the tree is the ray's in `top`, the window is the ray's in `normal`, and a node at `normal` is found in no
/// other band.
#[test]
fn a_ray_lands_on_a_banded_node_only_in_its_band() {
    let (mut composer, _output, window) = drawing();
    plugin_holds(&mut composer, true);
    let card = plugin_buffer(
        &mut composer,
        1,
        None,
        Rect::new(150, 150, 100, 100),
        WHITE,
        Band::Normal,
    );
    let under = plugin_buffer(&mut composer, 2, None, Rect::new(0, 0, 60, 60), WHITE, Band::Normal);
    let point = PointF::new(160.0, 160.0);
    assert_eq!(
        landed_node(composer.landing_at(point, Band::Normal, &|_, _| true)),
        Some(card),
        "the control: at normal the card inserted after the window is over it"
    );
    assert_eq!(
        composer.landing_at(point, Band::Top, &|_, _| true),
        None,
        "and no band has a node yet"
    );

    // The card goes to `top` and the window is raised over it in the tree: `top` has the card and `normal` the window.
    set_band(&mut composer, card, Band::Top);
    let window_node = node_of(&composer, window);
    composer.with_scene(|scene| scene.raise(window_node).expect("raise the window"));
    assert_eq!(
        landed_node(composer.landing_at(point, Band::Top, &|_, _| true)),
        Some(card),
        "at top the card is over every window"
    );
    assert!(
        matches!(composer.landing_at(point, Band::Normal, &|_, _| true), Some(Landing::Window(found, _)) if found == window),
        "and the window is what normal has there"
    );
    assert_eq!(
        composer.plugin_node_at(point, &|_, _| true),
        None,
        "so the normal pick has no node of the plugin's"
    );
    let corner = PointF::new(10.0, 10.0);
    assert_eq!(
        landed_node(composer.landing_at(corner, Band::Normal, &|_, _| true)),
        Some(under),
        "a node left at normal is found there"
    );
    assert_eq!(
        composer.landing_at(corner, Band::Overlay, &|_, _| true),
        None,
        "and in no other band"
    );
}

/// The lock cover shows the plugin's lock screen and nothing else: a node at `overlay` outside the `lock` node is not
/// drawn over the cover, whatever its band.
#[test]
fn nothing_of_a_node_at_overlay_is_drawn_over_the_lock_cover() {
    let (mut composer, output, _window) = drawing();
    plugin_holds(&mut composer, true);
    let lock = composer.add_lock_node().expect("the lock node");
    composer.with_scene(|scene| {
        scene
            .set_value(lock, member::lock::ENGAGED, TreeValue::Bool(true))
            .expect("engaged");
    });
    let _flash = plugin_buffer(&mut composer, 1, None, Rect::new(0, 0, 800, 600), WHITE, Band::Overlay);
    let _card = plugin_buffer(
        &mut composer,
        2,
        Some(lock),
        Rect::new(300, 200, 200, 100),
        BLUE,
        Band::Normal,
    );
    composer.begin_frame();
    let mut frame = OutputFrame::new();
    // As the session's cover frame is made: the cover's colour, the whole output damaged, then the lock screen.
    frame.set_background(Color::new(0.0, 0.0, 0.0, 1.0));
    frame.push_damage(Rect::new(0, 0, 800, 600));
    assert!(composer.compose_lock_ui(output, &mut frame), "the lock screen is drawn");
    composer.end_frame();
    let image = pixels_of(&frame, Size::new(800, 600));
    assert_eq!(probe(&image, 350, 250), BLUE, "the lock screen is over the cover");
    assert_eq!(probe(&image, 100, 100), BACKGROUND, "and the flash is nowhere");
    assert_eq!(
        surface_layers(&frame).len(),
        1,
        "the lock screen's layer is the only one"
    );
}
