//! The tree classes and messages as stock schema.
//!
//! The classes live in `schema/tree/`, one file each, namespace `tree`, and the messages in
//! `schema/tree/messages.toml`. These tests read the stock schema directory and pin the
//! surface the generators see.

use std::path::Path;

use gnoblin_schema::{Catalog, DefaultValue, ObjectType, Type};

fn stock() -> Catalog {
    Catalog::load_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("schema")).expect("the stock schema loads")
}

fn tree_objects(catalog: &Catalog) -> Vec<&ObjectType> {
    catalog
        .schemas()
        .iter()
        .filter(|schema| schema.namespace.as_str() == "tree")
        .flat_map(|schema| schema.objects.iter())
        .collect()
}

fn object<'a>(catalog: &'a Catalog, name: &str) -> &'a ObjectType {
    tree_objects(catalog)
        .into_iter()
        .find(|object| object.name == name)
        .unwrap_or_else(|| panic!("no tree object `{name}`"))
}

const CLASSES: &[&str] = &[
    "node",
    "surface",
    "window",
    "buffer",
    "view",
    "screen",
    "camera",
    "seat",
    "lock",
    "controller",
];

#[test]
fn the_classes_exist_in_the_tree_namespace() {
    let catalog = stock();
    for class in CLASSES {
        object(&catalog, class);
    }
}

/// Gnoblin draws no UI: the tree has no class that paints a list of shapes and text. A plugin draws with its own toolkit and hands
/// the pixels to a `buffer`.
#[test]
fn the_tree_has_no_painting_class() {
    let catalog = stock();
    for gone in ["canvas", "paint", "text", "label", "widget"] {
        assert!(
            tree_objects(&catalog).into_iter().all(|object| object.name != gone),
            "the tree has no `{gone}` class"
        );
    }
}

#[test]
fn the_classes_derive_as_node_core_says() {
    let catalog = stock();
    let bases: &[(&str, Option<&str>)] = &[
        ("node", None),
        ("surface", Some("node")),
        ("window", Some("node")),
        ("buffer", Some("node")),
        ("view", Some("node")),
        ("screen", Some("view")),
        ("camera", Some("node")),
        ("seat", Some("node")),
        ("lock", Some("node")),
        ("controller", Some("node")),
    ];
    for (name, base) in bases {
        assert_eq!(object(&catalog, name).base.as_deref(), *base, "the base of `{name}`");
    }
}

#[test]
fn a_controller_is_a_node_with_a_pose_and_the_values_of_a_hand_and_the_plugin_writes_only_its_claims() {
    let catalog = stock();
    let controller = object(&catalog, "controller");
    let property = |name: &str| {
        controller
            .properties
            .iter()
            .find(|property| property.name == name)
            .unwrap_or_else(|| panic!("a controller has no `{name}`"))
    };
    // The pose is the node's own: the aim ray in x y z rotation.
    for name in ["x", "y", "z", "rotation"] {
        property(name);
    }
    let measured = [
        ("hand", "string", DefaultValue::Text(String::new())),
        ("tracked", "bool", DefaultValue::Bool(false)),
        ("trigger", "double", DefaultValue::Double(0.0)),
        ("grip", "double", DefaultValue::Double(0.0)),
        ("thumbstick_x", "double", DefaultValue::Double(0.0)),
        ("thumbstick_y", "double", DefaultValue::Double(0.0)),
        ("thumbstick_click", "bool", DefaultValue::Bool(false)),
        ("primary", "bool", DefaultValue::Bool(false)),
        ("secondary", "bool", DefaultValue::Bool(false)),
    ];
    for (name, ty, default) in measured {
        let property = property(name);
        assert_eq!(property.ty, Type::parse(ty).unwrap(), "the type of `{name}`");
        assert_eq!(property.default.as_ref(), Some(&default), "the default of `{name}`");
        assert!(property.readonly, "`{name}` is the program's: the plugin reads it");
    }
    let claimed = property("claimed");
    assert_eq!(claimed.ty, Type::parse("list<string>").unwrap());
    assert!(!claimed.readonly, "the plugin writes the claims");
    assert!(!claimed.animated);
    assert!(
        controller.signals.iter().all(|signal| signal.name == "destroyed"),
        "a controller has no signals of its own"
    );
}

#[test]
fn node_carries_the_section_2_4_properties_with_their_defaults() {
    let catalog = stock();
    let node = object(&catalog, "node");
    let property = |name: &str| {
        node.properties
            .iter()
            .find(|property| property.name == name)
            .unwrap_or_else(|| panic!("node has no `{name}`"))
    };
    let defaults = [
        ("name", DefaultValue::Text(String::new())),
        ("x", DefaultValue::Double(0.0)),
        ("opacity", DefaultValue::Double(1.0)),
        ("visible", DefaultValue::Bool(true)),
        ("clip", DefaultValue::Bool(false)),
        ("input", DefaultValue::Bool(true)),
        ("input_mode", DefaultValue::Text("forward".to_owned())),
        ("yield_to_windows", DefaultValue::Bool(false)),
        ("secure", DefaultValue::Bool(false)),
        ("band", DefaultValue::Text("normal".to_owned())),
    ];
    for (name, default) in defaults {
        assert_eq!(
            property(name).default.as_ref(),
            Some(&default),
            "the default of `{name}`"
        );
    }
    assert!(property("id").readonly, "id is readonly");
    assert!(property("parent").readonly, "parent is readonly");
    assert!(property("x").animated, "x is animated");
    assert!(property("opacity").animated, "opacity is animated");
    assert!(!property("visible").animated, "visible is not animated");
    assert!(!property("name").readonly, "name is settable");
    assert!(
        !property("band").readonly && !property("band").animated,
        "the plugin sets band, at once"
    );
}

#[test]
fn node_declares_the_rotation_and_scale_lists_as_animated_doubles() {
    let catalog = stock();
    let node = object(&catalog, "node");
    for name in ["rotation", "scale"] {
        let property = node
            .properties
            .iter()
            .find(|property| property.name == name)
            .unwrap_or_else(|| panic!("node has no `{name}`"));
        assert_eq!(
            property.ty,
            Type::parse("list<double>").unwrap(),
            "`{name}` is a list of doubles"
        );
        assert!(property.animated, "`{name}` is animated");
    }
}

#[test]
fn node_declares_the_destroyed_signal() {
    let catalog = stock();
    let node = object(&catalog, "node");
    assert!(node.signals.iter().any(|signal| signal.name == "destroyed"));
}

#[test]
fn a_window_inherits_every_node_property() {
    let catalog = stock();
    let node = object(&catalog, "node");
    let window = object(&catalog, "window");
    for property in &node.properties {
        assert!(
            window
                .properties
                .iter()
                .any(|candidate| candidate.name == property.name),
            "window has the node property `{}`",
            property.name
        );
    }
    for own in ["title", "focused", "fullscreen"] {
        assert!(
            window.properties.iter().any(|property| property.name == own),
            "window declares `{own}`"
        );
    }
}

#[test]
fn the_tree_messages_carry_the_section_4_1_methods_and_signals() {
    let catalog = stock();
    let messages = object(&catalog, "tree");
    for name in ["attach", "transact", "call"] {
        assert!(
            messages.methods.iter().any(|method| method.name == name),
            "tree has the method `{name}`"
        );
    }
    for name in ["attached", "snapshot", "reply", "changes", "event", "answer"] {
        assert!(
            messages.signals.iter().any(|signal| signal.name == name),
            "tree has the signal `{name}`"
        );
    }
}

#[test]
fn the_op_object_has_every_section_4_1_field() {
    let catalog = stock();
    let op = object(&catalog, "op");
    let fields = [
        "kind",
        "node",
        "class",
        "id",
        "key",
        "value_kind",
        "value_bool",
        "value_int",
        "value_uint",
        "value_double",
        "value_text",
        "value_node",
        "value_list",
        "seconds",
        "samples",
        "parent",
        "index",
        "method",
        "args",
    ];
    for field in fields {
        assert!(
            op.properties.iter().any(|property| property.name == field),
            "op has `{field}`"
        );
    }
}

#[test]
fn only_the_call_text_tree_members_are_sensitive() {
    let catalog = stock();
    let text = gnoblin_schema::proto::sensitive_table(&catalog);
    let tree: Vec<&str> = text.lines().filter(|line| line.contains("\"tree\"")).collect();
    // transact carries call text; lock.authenticate carries the password; seat.commit_text carries the text a plugin types, which
    // may be a password.
    assert_eq!(
        tree.len(),
        3,
        "exactly three tree members are sensitive, transact, lock.authenticate and seat.commit_text: {tree:?}"
    );
    assert!(tree.iter().any(|line| line.contains("tree.transact")), "{tree:?}");
    assert!(tree.iter().any(|line| line.contains("lock.authenticate")), "{tree:?}");
    assert!(tree.iter().any(|line| line.contains("seat.commit_text")), "{tree:?}");
}
#[test]
fn the_owner_socket_only_tree_is_excluded_by_load_dir_except() {
    // The retired build excludes `tree` with `load_dir_except`. The
    // stock schema must still hold it, and the excluded catalog must hold nothing from it.
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("schema");
    let full = stock();
    assert!(!tree_objects(&full).is_empty(), "the stock schema holds the tree");
    let public = Catalog::load_dir_except(&dir, &["tree"]).expect("the schema loads without the tree");
    assert!(
        tree_objects(&public).is_empty(),
        "the excluded catalog holds no tree object"
    );
    assert!(
        public
            .schemas()
            .iter()
            .all(|schema| schema.namespace.as_str() != "tree"),
        "the excluded catalog holds no tree namespace"
    );
}

/// The compositor's own window animations and a window's frame callbacks are the plugin's to control (lane
/// CoreFrameAnim): the seat's `builtin_motion` switch and a window's pacing and presentation members, each with the
/// default that keeps today's behaviour, so a plugin that writes none of them sees no change.
#[test]
fn the_motion_switch_and_the_frame_controls_default_to_the_compositors_own_behaviour() {
    let catalog = stock();
    let property_of = |object: &ObjectType, name: &str| {
        object
            .properties
            .iter()
            .find(|property| property.name == name)
            .map(|property| {
                (
                    property.ty.clone(),
                    property.default.clone(),
                    property.readonly,
                    property.animated,
                )
            })
            .unwrap_or_else(|| panic!("`{}` has no `{name}`", object.name))
    };
    let seat = object(&catalog, "seat");
    let window = object(&catalog, "window");
    let builtin = property_of(seat, "builtin_motion");
    assert_eq!(builtin.0, Type::parse("bool").unwrap());
    assert_eq!(builtin.1, Some(DefaultValue::Bool(true)));
    assert!(!builtin.2, "the plugin writes it");

    let measured = [
        ("frame_policy", "string", DefaultValue::Text("auto".to_owned()), false),
        ("frame_rate", "double", DefaultValue::Double(30.0), false),
        ("report_presented", "bool", DefaultValue::Bool(false), false),
        ("presented", "uint", DefaultValue::Uint(0), true),
    ];
    for (name, ty, default, readonly) in measured {
        let property = property_of(window, name);
        assert_eq!(property.0, Type::parse(ty).unwrap(), "the type of `{name}`");
        assert_eq!(property.1.as_ref(), Some(&default), "the default of `{name}`");
        assert_eq!(property.2, readonly, "who writes `{name}`");
        assert!(!property.3, "`{name}` is not animated");
    }
}

/// The plugin host may place, restack and hide the surfaces the compositor made nodes of: a
/// popup, a subsurface or a layer surface. Every member is additive with the default that keeps the protocol's own
/// behaviour, so a plugin that writes none of them sees the compositor as before, and what a layer surface asked for is
/// read-only.
#[test]
fn the_surface_overrides_default_to_the_protocols_own_placement() {
    let catalog = stock();
    let surface = object(&catalog, "surface");
    let property_of = |name: &str| {
        surface
            .properties
            .iter()
            .find(|property| property.name == name)
            .map(|property| {
                (
                    property.ty.clone(),
                    property.default.clone(),
                    property.readonly,
                    property.animated,
                )
            })
            .unwrap_or_else(|| panic!("`surface` has no `{name}`"))
    };
    let list = |items: &[f64]| DefaultValue::List(items.iter().map(|item| DefaultValue::Double(*item)).collect());
    let measured = [
        ("placement_override", "bool", DefaultValue::Bool(false), false),
        ("stack", "int", DefaultValue::Int(0), false),
        ("reserve", "list<double>", list(&[]), false),
        ("namespace", "string", DefaultValue::Text(String::new()), true),
        ("layer", "string", DefaultValue::Text(String::new()), true),
        ("anchor", "list<string>", DefaultValue::List(Vec::new()), true),
        ("margin", "list<double>", list(&[0.0, 0.0, 0.0, 0.0]), true),
        ("requested_size", "list<double>", list(&[0.0, 0.0]), true),
        ("exclusive_zone", "double", DefaultValue::Double(0.0), true),
        ("pointer_through", "bool", DefaultValue::Bool(false), false),
    ];
    for (name, ty, default, readonly) in measured {
        let property = property_of(name);
        assert_eq!(property.0, Type::parse(ty).unwrap(), "the type of `{name}`");
        assert_eq!(property.1.as_ref(), Some(&default), "the default of `{name}`");
        assert_eq!(property.2, readonly, "who writes `{name}`");
        assert!(!property.3, "`{name}` is not animated");
    }
}
