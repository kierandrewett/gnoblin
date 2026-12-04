//! The window node in the composer: one window node and one toplevel surface node per toplevel, both gone with it, the
//! plugin unable to make or move them, and the window's `extent` and `toplevel_id` published.
//!
//! Every assertion reads the scene the composer holds, which is the tree a plugin sees, and the changes the composer queues
//! for the plugin's mirror. Member names are spelled as the schema spells them, so a rename shows here too.

use gnoblin_render::transaction::{ClassInfo, Code, PropertyInfo, TreeOp, TreeTransaction, validate_and_apply};
use gnoblin_render::{Actor, SceneError};

use super::*;

const WINDOW: Rect = Rect::new(100, 100, 100, 100);

fn flat(size: Size) -> SurfaceSource {
    let pixels = [255, 0, 0, 255].repeat(size.width as usize * size.height as usize);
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

/// A composer with an 800 by 600 output, drawing at once rather than fading in, with its first frame spent.
fn composer() -> Composer {
    let mut composer = Composer::new();
    composer.set_output(OutputId::new(0), Rect::new(0, 0, 800, 600));
    composer.set_reduced_motion(true);
    frame(&mut composer);
    composer
}

fn frame(composer: &mut Composer) {
    composer.begin_frame();
    composer.end_frame();
}

/// Maps `window` at `rect` with a buffer of the rectangle's size, and returns its node.
fn map(composer: &mut Composer, window: WindowId, rect: Rect) -> NodeId {
    let size = Size::new(rect.width, rect.height);
    composer.insert_window(window, rect);
    composer.set_window_content(window, Some(content_of(size)));
    composer.set_window_source(window, Some(flat(size)));
    composer.window_node(window).expect("the window has a node")
}

fn children(composer: &mut Composer, node: NodeId) -> Vec<NodeId> {
    composer.with_scene(|scene| scene.children(node).map(<[NodeId]>::to_vec).unwrap_or_default())
}

fn class_of(composer: &mut Composer, node: NodeId) -> Option<String> {
    composer.with_scene(|scene| scene.class(node).map(str::to_owned))
}

fn value_of(composer: &mut Composer, node: NodeId, key: &str) -> Option<TreeValue> {
    composer.with_scene(|scene| scene.value(node, key).cloned())
}

/// The window's one toplevel surface node.
fn toplevel_of(composer: &mut Composer, node: NodeId) -> NodeId {
    let mut surfaces = Vec::new();
    for child in children(composer, node) {
        let is_surface = class_of(composer, child).as_deref() == Some("surface");
        if is_surface && value_of(composer, child, "role") == Some(TreeValue::Text("toplevel".to_owned())) {
            surfaces.push(child);
        }
    }
    assert_eq!(
        surfaces.len(),
        1,
        "a window node has exactly one toplevel surface node, got {surfaces:?}"
    );
    surfaces[0]
}

fn extent_of(composer: &mut Composer, node: NodeId) -> Option<Vec<f64>> {
    match value_of(composer, node, "extent") {
        Some(TreeValue::ListDouble(extent)) => Some(extent),
        other => {
            assert_eq!(other, None, "extent is a list of numbers");
            None
        }
    }
}

// ---------------------------------------------------------------------------
// One window node and one toplevel surface node per toplevel
// ---------------------------------------------------------------------------

#[test]
fn a_window_gets_one_window_node_with_one_toplevel_surface_node_inside_it() {
    let mut composer = composer();
    let node = map(&mut composer, WindowId::new(1), WINDOW);
    assert_eq!(class_of(&mut composer, node).as_deref(), Some("window"));
    let toplevel = toplevel_of(&mut composer, node);
    assert_eq!(
        children(&mut composer, node),
        [toplevel],
        "nothing else is under the window yet"
    );
    assert_eq!(composer.with_scene(|scene| scene.parent(toplevel)), Some(node));
    assert_eq!(value_of(&mut composer, toplevel, "mapped"), Some(TreeValue::Bool(true)));
    let (owner, parented_by) = composer.with_scene(|scene| {
        let held = scene.node(toplevel).expect("the node");
        (held.owner(), held.parented_by())
    });
    assert_eq!((owner, parented_by), (Actor::Compositor, Some(Actor::Compositor)));
}

#[test]
fn a_commit_keeps_the_same_window_node_and_the_same_toplevel_surface_node() {
    let mut composer = composer();
    let window = WindowId::new(1);
    let node = map(&mut composer, window, WINDOW);
    let toplevel = toplevel_of(&mut composer, node);
    assert_eq!(
        composer.window_toplevel_node(window),
        Some(toplevel),
        "the composer names it too"
    );
    composer.set_window_content(window, Some(content_of(Size::new(120, 90))));
    frame(&mut composer);
    assert_eq!(composer.window_node(window), Some(node));
    assert_eq!(
        toplevel_of(&mut composer, node),
        toplevel,
        "the same node, now the size of the new buffer"
    );
    assert_eq!(
        composer.with_scene(|scene| scene.bounds(toplevel)),
        Some(Rect::new(0, 0, 120, 90))
    );
}

#[test]
fn two_windows_have_a_window_node_and_a_toplevel_surface_node_each() {
    let mut composer = composer();
    let first = map(&mut composer, WindowId::new(1), WINDOW);
    let second = map(&mut composer, WindowId::new(2), Rect::new(300, 100, 80, 60));
    assert_ne!(first, second);
    let (one, two) = (toplevel_of(&mut composer, first), toplevel_of(&mut composer, second));
    assert_ne!(one, two);
    assert_eq!(
        composer.with_scene(|scene| scene.bounds(two)),
        Some(Rect::new(0, 0, 80, 60))
    );
}

#[test]
fn the_toplevel_surface_node_is_the_whole_buffer_placed_at_the_negative_of_the_geometry_origin() {
    let mut composer = composer();
    let window = WindowId::new(1);
    let node = map(&mut composer, window, Rect::new(100, 100, 140, 140));
    // The client draws a 20 pixel margin around a 100 by 100 window geometry.
    composer.set_window_client_geometry(window, Some(Rect::new(20, 20, 100, 100)));
    let toplevel = toplevel_of(&mut composer, node);
    assert_eq!(
        composer.with_scene(|scene| scene.bounds(node)),
        Some(Rect::new(0, 0, 100, 100)),
        "the window is the geometry"
    );
    assert_eq!(
        composer.with_scene(|scene| scene.bounds(toplevel)),
        Some(Rect::new(0, 0, 140, 140)),
        "the node is the buffer"
    );
    let offset = composer.with_scene(|scene| scene.transform(toplevel).map(|transform| transform.base.offset));
    assert_eq!(offset.map(|offset| (offset.x, offset.y)), Some((-20.0, -20.0)));
    for (key, expected) in [("x", -20.0), ("y", -20.0), ("width", 140.0), ("height", 140.0)] {
        assert_eq!(
            value_of(&mut composer, toplevel, key),
            Some(TreeValue::Double(expected)),
            "{key}"
        );
    }
}

#[test]
fn the_toplevel_surface_node_goes_with_its_window_node() {
    let mut composer = composer();
    let window = WindowId::new(1);
    let node = map(&mut composer, window, WINDOW);
    let toplevel = toplevel_of(&mut composer, node);

    // The window loses its content: the node goes and the node under it with it. Its next content makes a new pair.
    composer.set_window_content(window, None);
    assert!(
        !composer.with_scene(|scene| scene.contains(node)),
        "the window node is gone"
    );
    assert!(
        !composer.with_scene(|scene| scene.contains(toplevel)),
        "and so is the toplevel surface node"
    );
    composer.set_window_content(window, Some(content_of(Size::new(100, 100))));
    let again = composer.window_node(window).expect("a node again");
    assert_ne!(
        toplevel_of(&mut composer, again),
        toplevel,
        "a toplevel surface node of its own"
    );
    let live = composer.with_scene(|scene| {
        scene
            .node_ids()
            .filter(|id| scene.class(*id) == Some("surface"))
            .count()
    });
    assert_eq!(live, 1, "one surface node for the one window");

    composer.remove_window(window);
    let left = composer.with_scene(|scene| {
        scene
            .node_ids()
            .filter(|id| matches!(scene.class(*id), Some("window" | "surface")))
            .count()
    });
    assert_eq!(
        left, 0,
        "no window node and no toplevel surface node outlive the window"
    );
}

// ---------------------------------------------------------------------------
// The plugin cannot make or move them
// ---------------------------------------------------------------------------

/// The classes a plugin's transaction names in these tests, with no properties.
struct Classes;

impl ClassInfo for Classes {
    fn has_class(&self, class: &str) -> bool {
        matches!(class, "node" | "window" | "surface" | "canvas")
    }

    fn property(&self, _class: &str, _key: &str) -> Option<PropertyInfo> {
        None
    }

    fn has_method(&self, _class: &str, _method: &str) -> bool {
        false
    }
}

fn plugin(composer: &mut Composer, ops: Vec<TreeOp>) -> Result<(), Code> {
    composer.with_scene(|scene| {
        validate_and_apply(scene, &Classes, Actor::Plugin, TreeTransaction::new(ops))
            .map(|_| ())
            .map_err(|refusal| refusal.code)
    })
}

#[test]
fn a_plugin_cannot_move_or_destroy_the_toplevel_surface_node_or_make_a_window_or_surface_node() {
    let mut composer = composer();
    let node = map(&mut composer, WindowId::new(1), WINDOW);
    let toplevel = toplevel_of(&mut composer, node);
    let root = composer.with_scene(|scene| scene.root()).expect("the tree's root");

    let moved = |parent| TreeOp::Insert {
        node: toplevel,
        parent,
        index: None,
    };
    assert_eq!(
        plugin(&mut composer, vec![moved(root)]),
        Err(Code::NotOwner),
        "out of its window"
    );
    assert_eq!(
        plugin(&mut composer, vec![TreeOp::Destroy { node: toplevel }]),
        Err(Code::NotOwner)
    );
    assert_eq!(
        composer.with_scene(|scene| scene.parent(toplevel)),
        Some(node),
        "it stays in its window"
    );
    for class in ["window", "surface"] {
        let made = TreeOp::New {
            class: class.to_owned(),
            id: NodeId::new(7),
        };
        assert_eq!(plugin(&mut composer, vec![made]), Err(Code::NotOwner), "new {class}");
    }
    // What the plugin may do: place the window, with the client's node inside it.
    plugin(
        &mut composer,
        vec![TreeOp::Insert {
            node,
            parent: root,
            index: None,
        }],
    )
    .expect("the plugin places the window node");
    assert_eq!(composer.with_scene(|scene| scene.parent(toplevel)), Some(node));
}

#[test]
fn a_window_node_cannot_be_put_in_another_window_node_by_the_plugin_or_the_compositor() {
    let mut composer = composer();
    let first = map(&mut composer, WindowId::new(1), WINDOW);
    let second = map(&mut composer, WindowId::new(2), Rect::new(300, 100, 80, 60));
    let toplevel = toplevel_of(&mut composer, first);
    let root = composer.with_scene(|scene| scene.root()).expect("the tree's root");
    for window in [first, second] {
        plugin(
            &mut composer,
            vec![TreeOp::Insert {
                node: window,
                parent: root,
                index: None,
            }],
        )
        .expect("the plugin places the window");
    }
    for parent in [first, toplevel] {
        let nested = TreeOp::Insert {
            node: second,
            parent,
            index: None,
        };
        assert_eq!(
            plugin(&mut composer, vec![nested]),
            Err(Code::WindowNested),
            "under {parent:?}"
        );
    }
    let refused = composer.with_scene(|scene| scene.reparent(second, Some(first)));
    assert!(
        matches!(refused, Err(SceneError::WindowNested { .. })),
        "got {refused:?}"
    );
}

// ---------------------------------------------------------------------------
// `toplevel_id` and `extent`
// ---------------------------------------------------------------------------

#[test]
fn a_window_node_publishes_the_identifier_the_foreign_toplevel_list_uses() {
    let mut composer = composer();
    let node = map(&mut composer, WindowId::new(42), WINDOW);
    assert_eq!(
        value_of(&mut composer, node, "toplevel_id"),
        Some(TreeValue::Text("gnoblin-000000000000002a".to_owned()))
    );
    let changes = composer.take_tree_changes();
    assert!(
        changes.iter().any(|change| matches!(
            change,
            TreeChange::Set { node: set, key, .. } if *set == node && key == "toplevel_id"
        )),
        "the plugin is told, with the node's other first values"
    );
}

#[test]
fn the_extent_of_a_bare_window_is_its_rectangle_and_is_published_with_the_first_frame() {
    let mut composer = composer();
    let node = map(&mut composer, WindowId::new(1), WINDOW);
    frame(&mut composer);
    assert_eq!(
        extent_of(&mut composer, node),
        Some(vec![0.0, 0.0, 100.0, 100.0]),
        "in the window's own plane"
    );
}

#[test]
fn the_extent_grows_with_a_client_margin_a_plugin_frame_and_a_popup_and_shrinks_back() {
    let mut composer = composer();
    let window = WindowId::new(1);
    let node = map(&mut composer, window, Rect::new(100, 100, 140, 140));
    composer.set_window_client_geometry(window, Some(Rect::new(20, 20, 100, 100)));
    frame(&mut composer);
    assert_eq!(
        extent_of(&mut composer, node),
        Some(vec![-20.0, -20.0, 140.0, 140.0]),
        "the client's own margin is in the extent"
    );

    // A titlebar the plugin put above the window, outside the buffer's margin.
    let bar = NodeId::new(900);
    composer.with_scene(|scene| {
        let mut spec = NodeSpec::new(Rect::new(0, -50, 100, 50));
        spec.parent = Some(node);
        scene.insert_as(Actor::Plugin, bar, spec).expect("the titlebar node");
        scene.set_class(bar, Some("canvas".to_owned())).expect("class");
    });
    frame(&mut composer);
    assert_eq!(extent_of(&mut composer, node), Some(vec![-20.0, -50.0, 140.0, 170.0]));

    composer
        .with_scene(|scene| scene.set_visible(bar, false))
        .expect("hidden");
    frame(&mut composer);
    assert_eq!(
        extent_of(&mut composer, node),
        Some(vec![-20.0, -20.0, 140.0, 140.0]),
        "a hidden node adds nothing"
    );

    // A popup that reaches past the client's buffer.
    let size = Size::new(60, 40);
    composer.set_window_surfaces(
        window,
        vec![TreeSurface {
            key: 1,
            parent: None,
            role: TreeSurfaceRole::Popup,
            behind: false,
            offset: Point::new(110, 120),
            alpha: 1.0,
            content: content_of(size),
            source: flat(size),
            damaged: false,
            buffer_damage: None,
        }],
    );
    frame(&mut composer);
    assert_eq!(
        extent_of(&mut composer, node),
        Some(vec![-20.0, -20.0, 170.0, 160.0]),
        "the popup is at (110, 120) in the buffer, so (90, 100) in the window, and reaches x 150 and y 140"
    );
}

#[test]
fn the_extent_is_written_once_when_it_changes_and_not_while_it_holds() {
    let mut composer = composer();
    let node = map(&mut composer, WindowId::new(1), WINDOW);
    frame(&mut composer);
    composer.take_tree_changes();
    let extents = |changes: &[TreeChange]| {
        changes
            .iter()
            .filter(
                |change| matches!(change, TreeChange::Set { node: set, key, .. } if *set == node && key == "extent"),
            )
            .count()
    };

    for _ in 0..3 {
        frame(&mut composer);
    }
    assert_eq!(
        extents(&composer.take_tree_changes()),
        0,
        "frames that change nothing write nothing"
    );

    let bar = NodeId::new(900);
    composer.with_scene(|scene| {
        let mut spec = NodeSpec::new(Rect::new(0, -28, 100, 28));
        spec.parent = Some(node);
        scene.insert_as(Actor::Plugin, bar, spec).expect("the titlebar node");
    });
    frame(&mut composer);
    frame(&mut composer);
    assert_eq!(
        extents(&composer.take_tree_changes()),
        1,
        "one write for the change, and none after"
    );
    assert_eq!(extent_of(&mut composer, node), Some(vec![0.0, -28.0, 100.0, 128.0]));
}

#[test]
fn the_window_nodes_own_placement_and_visibility_are_not_in_its_extent() {
    let mut composer = composer();
    let node = map(&mut composer, WindowId::new(1), WINDOW);
    frame(&mut composer);
    composer
        .with_scene(|scene| scene.set_visible(node, false))
        .expect("hidden");
    composer
        .with_scene(|scene| {
            let mut transform = scene.transform(node).copied().expect("a transform");
            transform.base.offset.x += 300.0;
            transform.opacity = 0.0;
            scene.set_transform(node, transform)
        })
        .expect("moved and faded");
    frame(&mut composer);
    assert_eq!(
        extent_of(&mut composer, node),
        Some(vec![0.0, 0.0, 100.0, 100.0]),
        "a capture is the window as it is, not as the plugin now shows it"
    );
}
