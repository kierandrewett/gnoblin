//! TreeTransaction validation and apply. Every refusal
//! test asserts that the tree hash is unchanged: a refused transaction changes nothing.

mod common;

use common::tree_hash;
use gnoblin_animation::{PropertyValue, VisualProperty};
use gnoblin_render::scene_ids::{Actor, COMPOSITOR_ID_BASE, MAX_DEPTH, MAX_NODES, NodeIdAllocator};
use gnoblin_render::transaction::{
    ClassInfo, Code, MAX_OPS, Motion, PropertyInfo, Timing, TreeChange, TreeOp, TreeRefusal, TreeTransaction,
    TreeValue, ValueType, land_at_once, validate_and_apply,
};
use gnoblin_render::{NodeSpec, Scene, SceneError};
use gnoblin_secret::SecretText;
use gnoblin_types::{NodeId, Rect};

/// The test schema: one class with every kind of member the transaction layer sees.
struct Table;

impl ClassInfo for Table {
    fn has_class(&self, class: &str) -> bool {
        class == "Window"
    }

    fn property(&self, class: &str, key: &str) -> Option<PropertyInfo> {
        if class == "seat" {
            return match key {
                "focus" => Some(PropertyInfo {
                    kind: ValueType::Node("window".into()),
                    readonly: false,
                    animated: false,
                }),
                "name" => Some(PropertyInfo {
                    kind: ValueType::Text,
                    readonly: false,
                    animated: false,
                }),
                _ => None,
            };
        }
        if class != "Window" {
            return None;
        }
        let (kind, readonly, animated) = match key {
            "opacity" | "x" | "y" | "z" | "pivot_x" | "pivot_y" => (ValueType::Double, false, true),
            "width" | "height" => (ValueType::Double, false, false),
            "visible" | "clip" | "input" => (ValueType::Bool, false, false),
            "id" => (ValueType::Uint, true, false),
            _ => return None,
        };
        Some(PropertyInfo {
            kind,
            readonly,
            animated,
        })
    }

    fn has_method(&self, class: &str, method: &str) -> bool {
        class == "Window" && method == "focus"
    }
}

const ROOT: u64 = COMPOSITOR_ID_BASE | 1;
const LINEAR: [f64; 3] = [0.0, 0.5, 1.0];

fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
    Rect::new(x, y, width, height)
}

fn id(raw: u64) -> NodeId {
    NodeId::new(raw)
}

/// A scene whose compositor-owned root is the tree's root node.
fn scene() -> Scene {
    let mut scene = Scene::new();
    let root = id(ROOT);
    scene.insert(root, NodeSpec::new(rect(0, 0, 1920, 1080))).unwrap();
    scene.set_class(root, Some("Window".into())).unwrap();
    scene.set_root(Some(root)).unwrap();
    scene
}

/// A plugin node under `parent`, of class `Window`.
fn plugin_node(scene: &mut Scene, raw: u64, parent: NodeId) -> NodeId {
    let node = id(raw);
    let mut spec = NodeSpec::new(rect(0, 0, 100, 100));
    spec.parent = Some(parent);
    scene.insert_as(Actor::Plugin, node, spec).unwrap();
    scene.set_class(node, Some("Window".into())).unwrap();
    node
}

fn set_number(node: NodeId, key: &str, value: f64) -> TreeOp {
    TreeOp::Set {
        node,
        key: key.into(),
        value: TreeValue::Double(value),
        timing: None,
    }
}

fn set_uint(node: NodeId, key: &str, value: u64) -> TreeOp {
    TreeOp::Set {
        node,
        key: key.into(),
        value: TreeValue::Uint(value),
        timing: None,
    }
}

fn set_bool(node: NodeId, key: &str, value: bool) -> TreeOp {
    TreeOp::Set {
        node,
        key: key.into(),
        value: TreeValue::Bool(value),
        timing: None,
    }
}

fn new_window(raw: u64) -> TreeOp {
    TreeOp::New {
        class: "Window".into(),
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

/// Run `ops` as `actor`, expect a refusal, and check that the tree is unchanged.
fn refused(scene: &mut Scene, actor: Actor, ops: Vec<TreeOp>) -> TreeRefusal {
    let before = tree_hash(scene);
    let result = validate_and_apply(scene, &Table, actor, TreeTransaction::new(ops));
    assert_eq!(tree_hash(scene), before, "a refused transaction must change nothing");
    result.expect_err("the transaction should be refused")
}

fn assert_refused(refusal: &TreeRefusal, failed_op: i32, code: Code) {
    assert_eq!(refusal.failed_op, failed_op, "failed_op");
    assert_eq!(refusal.code, code, "code");
}

// ---------------------------------------------------------------------------
// Whole-transaction atomicity and the op order
// ---------------------------------------------------------------------------

#[test]
fn f8_op_on_destroyed_id_refuses_whole_transaction() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    let refusal = refused(
        &mut scene,
        Actor::Plugin,
        vec![
            set_number(window, "opacity", 0.5),
            TreeOp::Destroy { node: window },
            set_number(window, "opacity", 0.25),
        ],
    );
    assert_refused(&refusal, 2, Code::UnknownNode);
}

#[test]
fn failed_op_is_the_first_failing_op() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    let refusal = refused(
        &mut scene,
        Actor::Plugin,
        vec![
            set_number(window, "opacity", 0.5),
            set_number(window, "nope", 1.0),
            set_number(id(99), "opacity", 1.0),
        ],
    );
    assert_refused(&refusal, 1, Code::UnknownMember);
}

#[test]
fn op_sees_an_earlier_new_in_the_same_transaction() {
    let mut scene = scene();
    let root = id(ROOT);
    let applied = validate_and_apply(
        &mut scene,
        &Table,
        Actor::Plugin,
        TreeTransaction::new(vec![
            new_window(7),
            insert(id(7), root),
            set_number(id(7), "opacity", 0.5),
        ]),
    )
    .expect("the later ops see the new node");
    assert_eq!(scene.parent(id(7)), Some(root));
    assert_eq!(
        scene.property(id(7), VisualProperty::Opacity).unwrap(),
        PropertyValue::number(0.5)
    );
    assert!(matches!(applied.changes[0], TreeChange::Created { node, .. } if node == id(7)));
    assert!(matches!(applied.changes[1], TreeChange::Parented { node, parent, .. } if node == id(7) && parent == root));
}

#[test]
fn f39_second_transaction_sees_the_first_writes() {
    let mut scene = scene();
    let root = id(ROOT);
    validate_and_apply(
        &mut scene,
        &Table,
        Actor::Plugin,
        TreeTransaction::new(vec![new_window(7)]),
    )
    .expect("the first transaction creates the node");
    validate_and_apply(
        &mut scene,
        &Table,
        Actor::Plugin,
        TreeTransaction::new(vec![insert(id(7), root)]),
    )
    .expect("the second transaction sees the node");
    assert_eq!(scene.parent(id(7)), Some(root));
}

#[test]
fn a_valid_transaction_applies_every_op() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    validate_and_apply(
        &mut scene,
        &Table,
        Actor::Plugin,
        TreeTransaction::new(vec![set_number(window, "opacity", 0.5), set_bool(window, "clip", true)]),
    )
    .expect("both ops are valid");
    assert_eq!(scene.clip(window), Some(true));
    assert_eq!(
        scene.property(window, VisualProperty::Opacity).unwrap(),
        PropertyValue::number(0.5)
    );
}

#[test]
fn destroy_reports_the_removed_subtree() {
    let mut scene = scene();
    let root = id(ROOT);
    let parent = plugin_node(&mut scene, 1, root);
    let child = plugin_node(&mut scene, 2, parent);
    let applied = validate_and_apply(
        &mut scene,
        &Table,
        Actor::Plugin,
        TreeTransaction::new(vec![TreeOp::Destroy { node: parent }]),
    )
    .expect("the plugin destroys its own subtree");
    assert!(!scene.contains(child));
    assert!(
        matches!(&applied.changes[0], TreeChange::Destroyed { node, removed } if *node == parent && removed.len() == 2)
    );
}

// ---------------------------------------------------------------------------
// §4.4 refusal codes, one named case each
// ---------------------------------------------------------------------------

#[test]
fn f10_reparent_into_own_subtree_is_cycle() {
    let mut scene = scene();
    let root = id(ROOT);
    let parent = plugin_node(&mut scene, 1, root);
    let child = plugin_node(&mut scene, 2, parent);
    let refusal = refused(
        &mut scene,
        Actor::Plugin,
        vec![set_number(parent, "opacity", 0.5), insert(parent, child)],
    );
    assert_refused(&refusal, 1, Code::Cycle);
}

#[test]
fn f11_destroying_root_is_root_immutable() {
    let mut scene = scene();
    let root = id(ROOT);
    let refusal = refused(&mut scene, Actor::Compositor, vec![TreeOp::Destroy { node: root }]);
    assert_refused(&refusal, 0, Code::RootImmutable);
}

#[test]
fn f11_moving_root_is_root_immutable() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    let refusal = refused(&mut scene, Actor::Compositor, vec![insert(root, window)]);
    assert_refused(&refusal, 0, Code::RootImmutable);
}

#[test]
fn f12_plugin_destroying_a_compositor_node_is_not_owner() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = id(COMPOSITOR_ID_BASE | 2);
    let mut spec = NodeSpec::new(rect(0, 0, 100, 100));
    spec.parent = Some(root);
    scene.insert_as(Actor::Compositor, window, spec).unwrap();
    let refusal = refused(&mut scene, Actor::Plugin, vec![TreeOp::Destroy { node: window }]);
    assert_refused(&refusal, 0, Code::NotOwner);
}

#[test]
fn f12_plugin_moving_a_compositor_parented_node_is_not_owner() {
    let mut scene = scene();
    let root = id(ROOT);
    let other = plugin_node(&mut scene, 1, root);
    let window = id(COMPOSITOR_ID_BASE | 2);
    let mut spec = NodeSpec::new(rect(0, 0, 100, 100));
    spec.parent = Some(root);
    scene.insert_as(Actor::Compositor, window, spec).unwrap();
    let refusal = refused(&mut scene, Actor::Plugin, vec![insert(window, other)]);
    assert_refused(&refusal, 0, Code::NotOwner);
}

#[test]
fn plugin_writes_to_a_compositor_window_apply() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = id(COMPOSITOR_ID_BASE | 2);
    let mut spec = NodeSpec::new(rect(0, 0, 100, 100));
    spec.parent = Some(root);
    scene.insert_as(Actor::Compositor, window, spec).unwrap();
    scene.set_class(window, Some("Window".into())).unwrap();
    validate_and_apply(
        &mut scene,
        &Table,
        Actor::Plugin,
        TreeTransaction::new(vec![
            set_number(window, "opacity", 0.25),
            set_number(window, "width", 300.0),
        ]),
    )
    .expect("property writes are governed by readonly, not by ownership");
    assert_eq!(
        scene.property(window, VisualProperty::Opacity).unwrap(),
        PropertyValue::number(0.25)
    );
    assert_eq!(scene.bounds(window), Some(rect(0, 0, 300, 100)));
}

/// A scene with the compositor's window node (class `window`, as the compositor names it) and a plugin node of no class.
fn scene_with_window() -> (Scene, NodeId, NodeId) {
    let mut scene = scene();
    let root = id(ROOT);
    let window = id(COMPOSITOR_ID_BASE | 2);
    let mut spec = NodeSpec::new(rect(0, 0, 100, 100));
    spec.parent = Some(root);
    scene.insert_as(Actor::Compositor, window, spec).unwrap();
    scene.set_class(window, Some("window".into())).unwrap();
    let other = plugin_node(&mut scene, 1, root);
    (scene, window, other)
}

#[test]
fn a_placed_op_names_a_window_and_changes_nothing_in_the_scene() {
    let (mut scene, window, _) = scene_with_window();
    let before = tree_hash(&scene);
    let applied = validate_and_apply(
        &mut scene,
        &Table,
        Actor::Plugin,
        TreeTransaction::new(vec![TreeOp::Placed { node: window }, TreeOp::Placed { node: window }]),
    )
    .expect("the plugin may say where a window is placed");
    assert_eq!(
        applied.placed,
        vec![window, window],
        "each word is reported, in op order"
    );
    assert!(applied.changes.is_empty() && applied.motion.is_empty() && applied.calls.is_empty());
    assert_eq!(tree_hash(&scene), before, "and the scene is as it was");
}

#[test]
fn a_placed_op_is_refused_for_a_node_that_is_not_a_live_window_and_for_the_compositor() {
    let (mut scene, window, other) = scene_with_window();
    let gone = id(COMPOSITOR_ID_BASE | 9);
    assert_refused(
        &refused(&mut scene, Actor::Plugin, vec![TreeOp::Placed { node: gone }]),
        0,
        Code::UnknownNode,
    );
    assert_refused(
        &refused(&mut scene, Actor::Plugin, vec![TreeOp::Placed { node: other }]),
        0,
        Code::WrongType,
    );
    assert_refused(
        &refused(&mut scene, Actor::Compositor, vec![TreeOp::Placed { node: window }]),
        0,
        Code::NotOwner,
    );
}

#[test]
fn f13_coordinate_beyond_2_pow_20_is_out_of_bounds() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    let refusal = refused(
        &mut scene,
        Actor::Plugin,
        vec![set_number(window, "width", 2_000_000.0)],
    );
    assert_refused(&refusal, 0, Code::OutOfBounds);
}

#[test]
fn width_as_uint_is_wrong_type() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    let refusal = refused(&mut scene, Actor::Plugin, vec![set_uint(window, "width", 300)]);
    assert_refused(&refusal, 0, Code::WrongType);
}

#[test]
fn f14_nan_value_is_not_finite() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    let refusal = refused(&mut scene, Actor::Plugin, vec![set_number(window, "opacity", f64::NAN)]);
    assert_refused(&refusal, 0, Code::NotFinite);
}

#[test]
fn f15_new_with_a_live_id_is_duplicate_node() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    let refusal = refused(&mut scene, Actor::Plugin, vec![new_window(window.get())]);
    assert_refused(&refusal, 0, Code::DuplicateNode);
}

#[test]
fn f16_more_than_4096_ops_is_too_large() {
    assert_eq!(MAX_OPS, 4096);
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    let ops = (0..=MAX_OPS).map(|_| set_number(window, "opacity", 0.5)).collect();
    let refusal = refused(&mut scene, Actor::Plugin, ops);
    assert_refused(&refusal, -1, Code::TooLarge);
}

#[test]
fn f16_exactly_4096_ops_are_accepted() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    let ops = (0..MAX_OPS).map(|_| set_number(window, "opacity", 0.5)).collect();
    validate_and_apply(&mut scene, &Table, Actor::Plugin, TreeTransaction::new(ops)).expect("the limit is inclusive");
}

#[test]
fn f18_new_past_65536_nodes_is_too_many_nodes() {
    let mut scene = scene();
    let root = id(ROOT);
    let mut raw = 1;
    while raw < MAX_NODES as u64 {
        plugin_node(&mut scene, raw, root);
        raw += 1;
    }
    let refusal = refused(&mut scene, Actor::Plugin, vec![new_window(raw)]);
    assert_refused(&refusal, 0, Code::TooManyNodes);
}

#[test]
fn f38_insert_past_depth_256_is_too_deep() {
    let mut scene = scene();
    let mut deepest = id(ROOT);
    let mut raw = 1;
    loop {
        let node = id(raw);
        let mut spec = NodeSpec::new(rect(0, 0, 10, 10));
        spec.parent = Some(deepest);
        match scene.insert_as(Actor::Plugin, node, spec) {
            Ok(()) => deepest = node,
            Err(SceneError::TooDeep) => break,
            Err(error) => panic!("unexpected error building the chain: {error}"),
        }
        raw += 1;
    }
    let refusal = refused(
        &mut scene,
        Actor::Plugin,
        vec![new_window(raw), insert(id(raw), deepest)],
    );
    assert_refused(&refusal, 1, Code::TooDeep);
    assert_eq!(MAX_DEPTH, 256);
}

#[test]
fn f26_wrong_value_kind_is_wrong_type() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    let refusal = refused(&mut scene, Actor::Plugin, vec![set_bool(window, "opacity", true)]);
    assert_refused(&refusal, 0, Code::WrongType);
}

#[test]
fn f27_unknown_class_is_unknown_class() {
    let mut scene = scene();
    let refusal = refused(
        &mut scene,
        Actor::Plugin,
        vec![TreeOp::New {
            class: "Nope".into(),
            id: id(7),
        }],
    );
    assert_refused(&refusal, 0, Code::UnknownClass);
}

#[test]
fn f27_unknown_property_is_unknown_member() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    let refusal = refused(&mut scene, Actor::Plugin, vec![set_number(window, "nope", 1.0)]);
    assert_refused(&refusal, 0, Code::UnknownMember);
}

#[test]
fn f27_unknown_method_is_unknown_member() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    let refusal = refused(
        &mut scene,
        Actor::Plugin,
        vec![TreeOp::TreeCall {
            node: window,
            method: "explode".into(),
            args: Vec::new(),
            token: 1,
            text: SecretText::default(),
        }],
    );
    assert_refused(&refusal, 0, Code::UnknownMember);
}

#[test]
fn f31_seconds_on_a_non_animated_property_is_not_animated() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    let op = TreeOp::Set {
        node: window,
        key: "width".into(),
        value: TreeValue::Double(300.0),
        timing: Some(Timing::new(0.5, LINEAR.to_vec())),
    };
    let refusal = refused(&mut scene, Actor::Plugin, vec![op]);
    assert_refused(&refusal, 0, Code::NotAnimated);
}

#[test]
fn f32_bad_samples_are_bad_curve() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    for samples in [
        Vec::new(),
        vec![0.0, 1.0, 0.5],
        vec![0.5, 0.0, 1.0],
        vec![0.0, 1.5],
        vec![-0.5, 1.0],
    ] {
        let op = TreeOp::Set {
            node: window,
            key: "opacity".into(),
            value: TreeValue::Double(1.0),
            timing: Some(Timing::new(0.5, samples.clone())),
        };
        let refusal = refused(&mut scene, Actor::Plugin, vec![op]);
        assert_eq!(refusal.code, Code::BadCurve, "samples {samples:?}");
    }
}

#[test]
fn f33_seconds_out_of_range_is_out_of_range() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    for seconds in [-1.0, 3600.5] {
        let op = TreeOp::Set {
            node: window,
            key: "opacity".into(),
            value: TreeValue::Double(1.0),
            timing: Some(Timing::new(seconds, LINEAR.to_vec())),
        };
        let refusal = refused(&mut scene, Actor::Plugin, vec![op]);
        assert_eq!(refusal.code, Code::OutOfRange, "seconds {seconds}");
    }
}

#[test]
fn f41_set_on_a_read_only_property_is_read_only() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    let refusal = refused(&mut scene, Actor::Plugin, vec![set_uint(window, "id", 5)]);
    assert_refused(&refusal, 0, Code::ReadOnly);
}

#[test]
fn animated_set_is_validated_and_stored_in_applied() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    let op = TreeOp::Set {
        node: window,
        key: "opacity".into(),
        value: TreeValue::Double(0.0),
        timing: Some(Timing::new(0.5, LINEAR.to_vec())),
    };
    let applied = validate_and_apply(&mut scene, &Table, Actor::Plugin, TreeTransaction::new(vec![op]))
        .expect("a valid animated set applies");
    assert_eq!(applied.motion.len(), 1);
    let Motion::Play(animation) = &applied.motion[0] else {
        panic!("a timed set asks for a track: {:?}", applied.motion);
    };
    assert_eq!(animation.node, window);
    assert_eq!(animation.seconds, 0.5);
    // The compositor plays the track (slice 7); the scene value is not written here.
    assert_eq!(
        scene.property(window, VisualProperty::Opacity).unwrap(),
        PropertyValue::number(1.0)
    );
}

/// A pivot is an animated number like the scale: a timed write plays a track on it, and an untimed one lands at once.
#[test]
fn a_pivot_is_written_at_once_and_a_timed_write_of_it_plays_a_track() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    validate_and_apply(
        &mut scene,
        &Table,
        Actor::Plugin,
        TreeTransaction::new(vec![set_number(window, "pivot_y", 1.0)]),
    )
    .expect("an untimed pivot applies");
    assert_eq!(
        scene.property(window, VisualProperty::PivotY).unwrap(),
        PropertyValue::number(1.0)
    );

    let timed = TreeOp::Set {
        node: window,
        key: "pivot_x".into(),
        value: TreeValue::Double(0.0),
        timing: Some(Timing::new(0.5, LINEAR.to_vec())),
    };
    let applied = validate_and_apply(&mut scene, &Table, Actor::Plugin, TreeTransaction::new(vec![timed]))
        .expect("a timed pivot applies");
    assert!(
        matches!(applied.motion.as_slice(), [Motion::Play(animation)] if animation.key == "pivot_x"),
        "{:?}",
        applied.motion
    );
    assert_eq!(
        gnoblin_render::transaction::animated_properties("pivot_x"),
        &[VisualProperty::PivotX]
    );
    assert_eq!(
        scene.property(window, VisualProperty::PivotX).unwrap(),
        PropertyValue::number(0.5),
        "the track plays the value in; the scene is not written here"
    );
}

#[test]
fn an_untimed_set_of_an_animated_key_settles_after_the_track_it_follows() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    let timed = TreeOp::Set {
        node: window,
        key: "x".into(),
        value: TreeValue::Double(40.0),
        timing: Some(Timing::new(0.5, LINEAR.to_vec())),
    };
    let applied = validate_and_apply(
        &mut scene,
        &Table,
        Actor::Plugin,
        TreeTransaction::new(vec![timed, set_number(window, "x", 10.0)]),
    )
    .expect("the batch applies");
    assert!(
        matches!(
            applied.motion.as_slice(),
            [Motion::Play(_), Motion::Settle { node, key }] if *node == window && key == "x"
        ),
        "the play comes first and the settle ends it: {:?}",
        applied.motion
    );
    assert_eq!(
        scene.property(window, VisualProperty::OffsetX).unwrap(),
        PropertyValue::number(10.0),
        "the untimed write landed"
    );
}

#[test]
fn a_set_of_a_key_that_is_not_animated_asks_nothing_of_the_compositor() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    let op = TreeOp::Set {
        node: window,
        key: "visible".into(),
        value: TreeValue::Bool(false),
        timing: None,
    };
    let applied =
        validate_and_apply(&mut scene, &Table, Actor::Plugin, TreeTransaction::new(vec![op])).expect("the set applies");
    assert!(applied.motion.is_empty(), "{:?}", applied.motion);
}

#[test]
fn landing_a_timed_set_at_once_writes_its_target() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    let op = TreeOp::Set {
        node: window,
        key: "opacity".into(),
        value: TreeValue::Double(0.25),
        timing: Some(Timing::new(2.0, LINEAR.to_vec())),
    };
    let applied = validate_and_apply(&mut scene, &Table, Actor::Plugin, TreeTransaction::new(vec![op]))
        .expect("a valid animated set applies");
    let Motion::Play(animation) = &applied.motion[0] else {
        panic!("a timed set asks for a track");
    };
    land_at_once(&mut scene, animation).expect("the target lands");
    assert_eq!(
        scene.property(window, VisualProperty::Opacity).unwrap(),
        PropertyValue::number(0.25)
    );
}

#[test]
fn call_is_validated_and_recorded_in_applied() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    let applied = validate_and_apply(
        &mut scene,
        &Table,
        Actor::Plugin,
        TreeTransaction::new(vec![TreeOp::TreeCall {
            node: window,
            method: "focus".into(),
            args: vec![1, 2],
            token: 2,
            text: SecretText::default(),
        }]),
    )
    .expect("a known method is accepted");
    assert_eq!(applied.calls.len(), 1);
    assert_eq!(applied.calls[0].method, "focus");
}

#[test]
fn set_width_and_height_apply_through_the_bounds_setter() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    validate_and_apply(
        &mut scene,
        &Table,
        Actor::Plugin,
        TreeTransaction::new(vec![
            set_number(window, "width", 300.0),
            set_number(window, "height", 200.0),
        ]),
    )
    .expect("width and height are settable");
    assert_eq!(scene.bounds(window), Some(rect(0, 0, 300, 200)));
}

#[test]
fn f13_bounds_setter_refuses_beyond_2_pow_20() {
    let mut scene = scene();
    let root = id(ROOT);
    let window = plugin_node(&mut scene, 1, root);
    assert!(matches!(
        scene.set_bounds(window, rect(0, 0, 2_000_000, 10)),
        Err(SceneError::OutOfBounds { .. })
    ));
    assert_eq!(scene.bounds(window), Some(rect(0, 0, 100, 100)));
}

// ---------------------------------------------------------------------------
// Codes whose rule lives outside the transaction layer (see the module docs)
// ---------------------------------------------------------------------------

#[test]
fn every_refusal_code_has_the_table_4_4_spelling() {
    let table = [
        (Code::UnknownNode, "unknown-node"),
        (Code::NotOwner, "not-owner"),
        (Code::RootImmutable, "root-immutable"),
        (Code::Cycle, "cycle"),
        (Code::UnknownClass, "unknown-class"),
        (Code::UnknownMember, "unknown-member"),
        (Code::WrongType, "wrong-type"),
        (Code::ReadOnly, "read-only"),
        (Code::NotAnimated, "not-animated"),
        (Code::NotFinite, "not-finite"),
        (Code::OutOfBounds, "out-of-bounds"),
        (Code::DuplicateNode, "duplicate-node"),
        (Code::BadCurve, "bad-curve"),
        (Code::OutOfRange, "out-of-range"),
        (Code::TooLarge, "too-large"),
        (Code::TooManyNodes, "too-many-nodes"),
        (Code::TooDeep, "too-deep"),
        (Code::StaleBase, "stale-base"),
        (Code::InvalidSerial, "invalid-serial"),
        (Code::NotPrivileged, "not-privileged"),
        (Code::PluginAlreadyAttached, "plugin-already-attached"),
        (Code::NotHolder, "not-holder"),
        (Code::BadValue, "bad-value"),
        (Code::RateLimited, "rate-limited"),
    ];
    for (code, spelling) in table {
        assert_eq!(code.as_str(), spelling);
    }
}

// ---------------------------------------------------------------------------
// Node ids: the plugin's range and the compositor's range never meet.

#[test]
fn a_plugin_new_at_the_compositor_base_is_refused_not_owner() {
    let mut scene = scene();
    let refusal = refused(&mut scene, Actor::Plugin, vec![new_window(COMPOSITOR_ID_BASE)]);
    assert_refused(&refusal, 0, Code::NotOwner);
}

#[test]
fn plugin_ids_below_the_base_coexist_with_every_compositor_window() {
    // The compositor's allocator is the only source of compositor ids, the root included.
    let mut allocator = NodeIdAllocator::new();
    let root = allocator.allocate().expect("the root id");
    let mut scene = Scene::new();
    scene.insert(root, NodeSpec::new(rect(0, 0, 1920, 1080))).unwrap();
    scene.set_class(root, Some("Window".into())).unwrap();
    scene.set_root(Some(root)).unwrap();

    let plugin_count: u64 = 8;
    let ops = (1..=plugin_count)
        .map(new_window)
        .chain((1..=plugin_count).map(|raw| insert(id(raw), root)))
        .collect();
    validate_and_apply(&mut scene, &Table, Actor::Plugin, TreeTransaction::new(ops))
        .expect("the plugin's transaction applies");
    for _ in 0..plugin_count {
        let node = allocator.allocate().expect("the compositor range is not exhausted");
        let mut spec = NodeSpec::new(rect(0, 0, 100, 100));
        spec.parent = Some(root);
        scene
            .insert(node, spec)
            .expect("a compositor window must not collide with a plugin node");
    }
    assert_eq!(scene.node_ids().count(), 1 + 2 * plugin_count as usize);
}

/// A compositor-owned seat under the root, the way the composer adds the main seat.
fn compositor_seat(scene: &mut Scene, raw: u64) -> NodeId {
    let node = id(raw);
    let mut spec = NodeSpec::new(rect(0, 0, 0, 0));
    spec.parent = Some(id(ROOT));
    scene.insert(node, spec).unwrap();
    scene.set_class(node, Some("seat".into())).unwrap();
    node
}

fn set_focus(node: NodeId, target: Option<NodeId>) -> TreeOp {
    TreeOp::Set {
        node,
        key: "focus".into(),
        value: TreeValue::Node(target),
        timing: None,
    }
}

#[test]
fn plugin_seat_focus_accepts_a_window_and_null_and_refuses_the_rest() {
    let mut scene = scene();
    let root = id(ROOT);
    let seat = compositor_seat(&mut scene, 9);
    let window = plugin_node(&mut scene, 1, root);
    scene.set_class(window, Some("window".into())).unwrap();
    let other = plugin_node(&mut scene, 2, root);
    scene.set_class(other, Some("Other".into())).unwrap();
    scene.set_input(other, false).unwrap();

    let refusal = refused(&mut scene, Actor::Plugin, vec![set_focus(seat, Some(other))]);
    assert_refused(&refusal, 0, Code::BadValue);
    let refusal = refused(&mut scene, Actor::Plugin, vec![set_focus(seat, Some(id(77)))]);
    assert_refused(&refusal, 0, Code::BadValue);

    validate_and_apply(
        &mut scene,
        &Table,
        Actor::Plugin,
        TreeTransaction::new(vec![set_focus(seat, Some(window))]),
    )
    .expect("a window node is accepted");
    assert_eq!(scene.reference(seat, "focus"), Some(window));
    validate_and_apply(
        &mut scene,
        &Table,
        Actor::Plugin,
        TreeTransaction::new(vec![set_focus(seat, None)]),
    )
    .expect("null clears focus");
    assert_eq!(scene.reference(seat, "focus"), None);
}

/// A call's text is a secret, so every carrier of it (the op, the transaction, the validated
/// call) must hide it in both the plain and the alternate Debug form.
#[test]
fn debug_of_a_call_carrier_never_shows_its_text() {
    const SECRET: &str = "hunter2-never-print-me";
    let call = || TreeOp::TreeCall {
        node: NodeId::new(0x100),
        method: "claim".to_owned(),
        args: vec![7],
        token: 3,
        text: SecretText::new(SECRET),
    };
    let transaction = TreeTransaction::new(vec![call()]);
    let renderings = [
        format!("{:?}", call()),
        format!("{:#?}", call()),
        format!("{transaction:?}"),
        format!("{transaction:#?}"),
        format!(
            "{:?}",
            gnoblin_render::transaction::TreeCall {
                node: NodeId::new(0x100),
                method: "claim".to_owned(),
                args: vec![7],
                token: 3,
                text: SecretText::new(SECRET),
            }
        ),
        format!(
            "{:#?}",
            gnoblin_render::transaction::TreeCall {
                node: NodeId::new(0x100),
                method: "claim".to_owned(),
                args: vec![7],
                token: 3,
                text: SecretText::new(SECRET),
            }
        ),
    ];
    for rendering in &renderings {
        assert!(
            !rendering.contains(SECRET),
            "a Debug form shows the call text: {rendering}"
        );
    }
}
