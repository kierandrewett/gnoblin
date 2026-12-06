//! The window node's rules (`crates/gnoblin-render/DESIGN.md`, "Rules the core enforces"): who may make a `window` or a
//! `surface` node, who may move the toplevel surface node, and that no window sits inside another window.
//!
//! Every refusal test asserts the tree hash is unchanged afterwards: a refused transaction changes nothing.

mod common;

use common::tree_hash;
use gnoblin_render::scene_ids::{Actor, COMPOSITOR_ID_BASE};
use gnoblin_render::transaction::{
    ClassInfo, Code, PropertyInfo, TreeOp, TreeRefusal, TreeTransaction, validate_and_apply,
};
use gnoblin_render::{NodeSpec, Scene, SceneError};
use gnoblin_types::{NodeId, Rect};

/// The classes the rules name, with no properties: these tests make and move nodes only.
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

const ROOT: u64 = COMPOSITOR_ID_BASE | 1;

/// A compositor-made window node, as the composer makes one: unparented, for the plugin to place.
const WINDOW_A: u64 = COMPOSITOR_ID_BASE | 10;
/// The toplevel surface node of [`WINDOW_A`], a compositor-made child of it.
const SURFACE_A: u64 = COMPOSITOR_ID_BASE | 11;
/// A second compositor-made window node.
const WINDOW_B: u64 = COMPOSITOR_ID_BASE | 20;

fn id(raw: u64) -> NodeId {
    NodeId::new(raw)
}

fn rect() -> Rect {
    Rect::new(0, 0, 100, 100)
}

fn insert_class(scene: &mut Scene, actor: Actor, raw: u64, parent: Option<NodeId>, class: &str) -> NodeId {
    let node = id(raw);
    let mut spec = NodeSpec::new(rect());
    spec.parent = parent;
    scene.insert_as(actor, node, spec).expect("the node is inserted");
    scene.set_class(node, Some(class.to_owned())).expect("the class is set");
    node
}

/// The tree's root, the two windows (unparented) and the first window's toplevel surface node, all the compositor's.
fn scene() -> Scene {
    let mut scene = Scene::new();
    let root = insert_class(&mut scene, Actor::Compositor, ROOT, None, "node");
    scene.set_root(Some(root)).expect("the root");
    let window = insert_class(&mut scene, Actor::Compositor, WINDOW_A, None, "window");
    insert_class(&mut scene, Actor::Compositor, SURFACE_A, Some(window), "surface");
    insert_class(&mut scene, Actor::Compositor, WINDOW_B, None, "window");
    scene
}

/// A plugin-made node of `class` (a `canvas` or a `node`) under `parent`.
fn plugin_node(scene: &mut Scene, raw: u64, parent: Option<NodeId>, class: &str) -> NodeId {
    insert_class(scene, Actor::Plugin, raw, parent, class)
}

fn new(class: &str, raw: u64) -> TreeOp {
    TreeOp::New {
        class: class.into(),
        id: id(raw),
    }
}

fn insert(node: NodeId, parent: NodeId) -> TreeOp {
    TreeOp::Insert {
        node,
        parent,
        index: None,
    }
}

fn run(scene: &mut Scene, actor: Actor, ops: Vec<TreeOp>) -> Result<(), TreeRefusal> {
    validate_and_apply(scene, &Classes, actor, TreeTransaction::new(ops)).map(|_| ())
}

/// Runs `ops` as `actor`, expects a refusal and checks the tree is as it was.
fn refused(scene: &mut Scene, actor: Actor, ops: Vec<TreeOp>) -> TreeRefusal {
    let before = tree_hash(scene);
    let result = run(scene, actor, ops);
    assert_eq!(tree_hash(scene), before, "a refused transaction must change nothing");
    result.expect_err("the transaction should be refused")
}

fn assert_refused(refusal: &TreeRefusal, failed_op: i32, code: Code) {
    assert_eq!(refusal.failed_op, failed_op, "failed_op");
    assert_eq!(refusal.code, code, "code");
}

// ---------------------------------------------------------------------------
// R2: a plugin cannot make a window or a surface node
// ---------------------------------------------------------------------------

#[test]
fn a_plugin_cannot_make_a_window_node() {
    let mut scene = scene();
    let refusal = refused(&mut scene, Actor::Plugin, vec![new("window", 1)]);
    assert_refused(&refusal, 0, Code::NotOwner);
    assert!(!scene.contains(id(1)), "no node was left behind");
}

#[test]
fn a_plugin_cannot_make_a_surface_node() {
    let mut scene = scene();
    let refusal = refused(&mut scene, Actor::Plugin, vec![new("surface", 1)]);
    assert_refused(&refusal, 0, Code::NotOwner);
    assert!(!scene.contains(id(1)), "no node was left behind");
}

#[test]
fn a_refused_new_window_names_its_op_and_discards_the_batch() {
    let mut scene = scene();
    let refusal = refused(
        &mut scene,
        Actor::Plugin,
        vec![new("canvas", 1), insert(id(1), id(ROOT)), new("window", 2)],
    );
    assert_refused(&refusal, 2, Code::NotOwner);
    assert!(
        !scene.contains(id(1)),
        "the canvas made before the refused op is gone too"
    );
}

#[test]
fn a_plugin_still_makes_every_other_class() {
    let mut scene = scene();
    run(
        &mut scene,
        Actor::Plugin,
        vec![
            new("node", 1),
            new("canvas", 2),
            insert(id(2), id(1)),
            insert(id(1), id(ROOT)),
        ],
    )
    .expect("a node and a canvas are the plugin's to make");
    assert_eq!(scene.class(id(2)), Some("canvas"));
}

#[test]
fn the_compositor_makes_window_and_surface_nodes() {
    let mut scene = scene();
    run(
        &mut scene,
        Actor::Compositor,
        vec![
            new("window", COMPOSITOR_ID_BASE | 30),
            new("surface", COMPOSITOR_ID_BASE | 31),
        ],
    )
    .expect("the compositor makes the nodes the plugin may not");
    assert_eq!(scene.class(id(COMPOSITOR_ID_BASE | 30)), Some("window"));
    assert_eq!(scene.class(id(COMPOSITOR_ID_BASE | 31)), Some("surface"));
}

// ---------------------------------------------------------------------------
// R3: a plugin cannot move or destroy the toplevel surface node
// ---------------------------------------------------------------------------

#[test]
fn a_plugin_cannot_move_the_toplevel_surface_node() {
    let mut scene = scene();
    let (window, surface, root) = (id(WINDOW_A), id(SURFACE_A), id(ROOT));
    // Out of its window, under the root, under a node of its own, and under the other window.
    let canvas = plugin_node(&mut scene, 1, Some(root), "canvas");
    for parent in [root, canvas, id(WINDOW_B)] {
        let refusal = refused(&mut scene, Actor::Plugin, vec![insert(surface, parent)]);
        assert_refused(&refusal, 0, Code::NotOwner);
        assert_eq!(
            scene.parent(surface),
            Some(window),
            "the client's node stays in its window"
        );
    }
}

#[test]
fn a_plugin_cannot_destroy_the_toplevel_surface_node_or_its_window() {
    let mut scene = scene();
    let refusal = refused(&mut scene, Actor::Plugin, vec![TreeOp::Destroy { node: id(SURFACE_A) }]);
    assert_refused(&refusal, 0, Code::NotOwner);
    let refusal = refused(&mut scene, Actor::Plugin, vec![TreeOp::Destroy { node: id(WINDOW_A) }]);
    assert_refused(&refusal, 0, Code::NotOwner);
}

#[test]
fn a_plugin_places_a_window_node_and_it_takes_its_toplevel_surface_along() {
    let mut scene = scene();
    run(&mut scene, Actor::Plugin, vec![insert(id(WINDOW_A), id(ROOT))]).expect("the plugin places the window");
    assert_eq!(scene.parent(id(WINDOW_A)), Some(id(ROOT)));
    assert_eq!(
        scene.parent(id(SURFACE_A)),
        Some(id(WINDOW_A)),
        "the toplevel surface node is still inside it"
    );
}

// ---------------------------------------------------------------------------
// R4: a window cannot be inside another window's subtree and cannot contain one
// ---------------------------------------------------------------------------

#[test]
fn a_window_node_cannot_be_put_inside_another_window_node() {
    let mut scene = scene();
    let root = id(ROOT);
    run(
        &mut scene,
        Actor::Plugin,
        vec![insert(id(WINDOW_A), root), insert(id(WINDOW_B), root)],
    )
    .expect("two windows side by side under the root");
    let refusal = refused(&mut scene, Actor::Plugin, vec![insert(id(WINDOW_B), id(WINDOW_A))]);
    assert_refused(&refusal, 0, Code::WindowNested);
}

#[test]
fn a_window_node_cannot_be_put_under_anything_inside_a_window_node() {
    let mut scene = scene();
    let root = id(ROOT);
    run(&mut scene, Actor::Plugin, vec![insert(id(WINDOW_A), root)]).expect("the window is placed");
    // A frame canvas, and a node three levels down in it.
    let frame = plugin_node(&mut scene, 1, Some(id(WINDOW_A)), "canvas");
    let group = plugin_node(&mut scene, 2, Some(frame), "node");
    let deep = plugin_node(&mut scene, 3, Some(group), "node");
    for parent in [frame, group, deep, id(SURFACE_A)] {
        let refusal = refused(&mut scene, Actor::Plugin, vec![insert(id(WINDOW_B), parent)]);
        assert_refused(&refusal, 0, Code::WindowNested);
    }
}

#[test]
fn a_node_that_holds_a_window_cannot_be_put_under_a_window_node() {
    let mut scene = scene();
    let root = id(ROOT);
    run(&mut scene, Actor::Plugin, vec![insert(id(WINDOW_A), root)]).expect("the window is placed");
    // A group of the plugin's that holds the other window, which is fine while it is not under a window.
    let group = plugin_node(&mut scene, 1, Some(root), "node");
    let inner = plugin_node(&mut scene, 2, Some(group), "node");
    run(&mut scene, Actor::Plugin, vec![insert(id(WINDOW_B), inner)]).expect("a window under plain nodes");
    let frame = plugin_node(&mut scene, 3, Some(id(WINDOW_A)), "canvas");
    for parent in [id(WINDOW_A), frame] {
        let refusal = refused(&mut scene, Actor::Plugin, vec![insert(group, parent)]);
        assert_refused(&refusal, 0, Code::WindowNested);
    }
}

#[test]
fn a_window_node_that_holds_nodes_cannot_be_put_under_a_window_node() {
    let mut scene = scene();
    let root = id(ROOT);
    run(
        &mut scene,
        Actor::Plugin,
        vec![insert(id(WINDOW_A), root), insert(id(WINDOW_B), root)],
    )
    .expect("two windows side by side under the root");
    plugin_node(&mut scene, 1, Some(id(WINDOW_B)), "canvas");
    let refusal = refused(&mut scene, Actor::Plugin, vec![insert(id(WINDOW_B), id(WINDOW_A))]);
    assert_refused(&refusal, 0, Code::WindowNested);
    assert_eq!(scene.parent(id(WINDOW_B)), Some(root));
}

#[test]
fn nodes_move_freely_where_no_window_is_nested() {
    let mut scene = scene();
    let root = id(ROOT);
    run(
        &mut scene,
        Actor::Plugin,
        vec![insert(id(WINDOW_A), root), insert(id(WINDOW_B), root)],
    )
    .expect("two windows side by side under the root");
    let group = plugin_node(&mut scene, 1, Some(root), "node");
    let canvas = plugin_node(&mut scene, 2, Some(id(WINDOW_A)), "canvas");
    // A window into a group and back, a frame canvas from one window to the other, a group of two windows.
    run(
        &mut scene,
        Actor::Plugin,
        vec![
            insert(id(WINDOW_A), group),
            insert(id(WINDOW_B), group),
            insert(id(WINDOW_A), root),
            insert(canvas, id(WINDOW_B)),
            insert(canvas, id(WINDOW_A)),
        ],
    )
    .expect("none of these puts a window inside a window");
    assert_eq!(scene.parent(canvas), Some(id(WINDOW_A)));
    assert_eq!(scene.parent(id(WINDOW_B)), Some(group));
}

#[test]
fn a_refusal_for_nesting_discards_the_whole_batch_and_names_its_op() {
    let mut scene = scene();
    let root = id(ROOT);
    run(
        &mut scene,
        Actor::Plugin,
        vec![insert(id(WINDOW_A), root), insert(id(WINDOW_B), root)],
    )
    .expect("two windows side by side under the root");
    let canvas = plugin_node(&mut scene, 1, Some(root), "canvas");
    let refusal = refused(
        &mut scene,
        Actor::Plugin,
        vec![insert(canvas, id(WINDOW_A)), insert(id(WINDOW_B), canvas)],
    );
    assert_refused(&refusal, 1, Code::WindowNested);
    assert_eq!(
        scene.parent(canvas),
        Some(root),
        "the canvas move before the refused op is undone"
    );
}

#[test]
fn the_scene_holds_the_rule_for_the_compositor_too() {
    let mut scene = scene();
    let root = id(ROOT);
    scene
        .reparent(id(WINDOW_A), Some(root))
        .expect("a window under the root");
    scene
        .reparent(id(WINDOW_B), Some(root))
        .expect("a second window under the root");

    let error = scene
        .reparent(id(WINDOW_B), Some(id(WINDOW_A)))
        .expect_err("a window in a window");
    assert_eq!(
        error,
        SceneError::WindowNested {
            inner: id(WINDOW_B),
            outer: id(WINDOW_A),
        }
    );
    let error = scene
        .reparent(id(WINDOW_B), Some(id(SURFACE_A)))
        .expect_err("a window under the toplevel surface node");
    assert!(matches!(error, SceneError::WindowNested { .. }), "got {error:?}");

    // A node under a window cannot become a window, and neither can one that holds a window.
    let canvas = plugin_node(&mut scene, 1, Some(id(WINDOW_A)), "canvas");
    let error = scene
        .set_class(canvas, Some("window".to_owned()))
        .expect_err("a window inside a window");
    assert!(matches!(error, SceneError::WindowNested { .. }), "got {error:?}");
    let group = plugin_node(&mut scene, 2, Some(root), "node");
    scene
        .reparent(id(WINDOW_B), Some(group))
        .expect("a window under a plain node");
    let error = scene
        .set_class(group, Some("window".to_owned()))
        .expect_err("a window that holds a window");
    assert!(matches!(error, SceneError::WindowNested { .. }), "got {error:?}");
}
