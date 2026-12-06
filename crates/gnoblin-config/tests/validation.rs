//! What a document must be refused for, and what a refusal must say.
//!
//! Each test names one failure of the document layer: an unknown key, a wrong
//! shape, an out-of-range value, a removed setting, a silent alias, a conflict
//! between two sections. The assertions are on the fault and the path, not on the
//! wording, so a message can be reworded without rewriting the suite.

mod support;

use gnoblin_config::{Blur, Config, Fault, Inherit, MAX_DEPTH, Value};

use support::{flag, int, kitchen_sink, list, number, table, text};

fn problems(document: Value) -> Vec<(String, Fault)> {
    let report = Config::from_value(document).expect_err("the document must be refused");
    report
        .problems()
        .iter()
        .map(|problem| (problem.path.to_string(), problem.fault.clone()))
        .collect()
}

fn accepted_keys(problem: &(String, Fault)) -> Option<&'static [&'static str]> {
    match &problem.1 {
        Fault::UnknownKey { accepted } => Some(accepted),
        _ => None,
    }
}

#[test]
fn a_complete_document_is_accepted() {
    let config = Config::from_value(kitchen_sink()).expect("the reference document validates");
    assert_eq!(config.document(), &kitchen_sink(), "the accepted document is the input");
}

#[test]
fn the_typed_values_are_available_without_reparsing() {
    let config = Config::from_value(kitchen_sink()).expect("valid");
    let compositor = config.compositor.as_ref().expect("compositor");
    assert_eq!(compositor.blur, Some(Blur::On));
    assert_eq!(compositor.debug, Some(false));
    let cursor = config.cursor.as_ref().expect("cursor");
    assert_eq!(cursor.theme.as_deref(), Some("default"));
    assert_eq!(cursor.size, Some(24));
    let workspaces = &config.workspaces;
    assert_eq!(workspaces.len(), 2);
    assert_eq!(workspaces[0].id.as_deref(), Some("main"));
    assert_eq!(workspaces[1].name.as_deref(), Some("Chat"));
    let protocols = config.protocols.as_ref().expect("protocols");
    assert_eq!(protocols.toggles.len(), 1);
    let gesture = &config.touchpad_gestures[0];
    assert_eq!(gesture.threshold, Some(48.0), "a swipe threshold defaults to 48");
    let mouse = config
        .input
        .as_ref()
        .and_then(|input| input.mouse.as_ref())
        .expect("mouse");
    assert_eq!(mouse.speed, Some(Inherit::Value(0.5)));
}

#[test]
fn an_unknown_key_names_its_section_and_the_accepted_keys() {
    let document = table([("compositor", table([("debug2", flag(true))]))]);
    let problems = problems(document);
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].0, "compositor.debug2");
    let accepted = accepted_keys(&problems[0]).expect("an unknown key reports what is accepted");
    assert!(accepted.contains(&"debug"));
    assert!(accepted.contains(&"blur"));
}

#[test]
fn every_problem_is_reported_at_once() {
    let document = table([
        ("compositor", table([("debug2", flag(true))])),
        ("cursor", table([("size", int(0))])),
        ("window-management", table([("check-alive-timeout", text("yes"))])),
    ]);
    let problems = problems(document);
    let paths: Vec<&str> = problems.iter().map(|problem| problem.0.as_str()).collect();
    assert_eq!(
        paths,
        vec![
            "compositor.debug2",
            "cursor.size",
            "window-management.check-alive-timeout"
        ],
        "one reload reports every problem, in document order"
    );
}

#[test]
fn a_wrong_shape_reports_what_was_expected_and_found() {
    let document = table([("cursor", table([("size", text("24"))]))]);
    let problems = problems(document);
    assert_eq!(problems[0].0, "cursor.size");
    assert_eq!(
        problems[0].1,
        Fault::WrongType {
            expected: "an integer",
            found: "a string"
        }
    );
}

#[test]
fn an_out_of_range_value_reports_the_range() {
    let document = table([("cursor", table([("size", int(0))]))]);
    let problems = problems(document);
    assert_eq!(
        problems[0].1,
        Fault::UnsupportedValue {
            expected: "an integer from 1 to 256".to_owned()
        }
    );
}

#[test]
fn a_backend_the_compositor_does_not_have_is_refused_naming_the_accepted_values() {
    let document = table([("compositor", table([("backend", text("x11"))]))]);
    let problems = problems(document);
    assert_eq!(problems.len(), 1, "one leaf is wrong, got {problems:?}");
    assert_eq!(problems[0].0, "compositor.backend");
    assert_eq!(
        problems[0].1,
        Fault::UnsupportedValue {
            expected: "one of auto, headless, nested, drm".to_owned()
        }
    );
}

#[test]
fn the_backend_leaves_take_their_values() {
    let document = table([(
        "compositor",
        table([
            ("backend", text("nested")),
            ("nested-display", text("wayland-1")),
            ("nested-outputs", int(2)),
            ("nested-width", int(1280)),
            ("nested-height", int(720)),
        ]),
    )]);
    let config = Config::from_value(document).expect("valid");
    let compositor = config.compositor.as_ref().expect("compositor");
    assert_eq!(compositor.backend, Some(gnoblin_config::BackendChoice::Nested));
    assert_eq!(compositor.nested_display.as_deref(), Some("wayland-1"));
    assert_eq!(compositor.nested_outputs, Some(2));
    assert_eq!(
        (compositor.nested_width, compositor.nested_height),
        (Some(1280), Some(720))
    );
}

#[test]
fn a_nested_output_count_outside_its_range_is_refused() {
    for count in [0, 9] {
        let document = table([("compositor", table([("nested-outputs", int(count))]))]);
        let problems = problems(document);
        assert_eq!(problems.len(), 1, "{count} is out of range, got {problems:?}");
        assert_eq!(problems[0].0, "compositor.nested-outputs");
    }
}

#[test]
fn an_out_of_range_monitors_global_scale_is_refused_naming_the_leaf() {
    let document = table([("monitors", table([("global-scale", int(5))]))]);
    let problems = problems(document);
    assert_eq!(problems.len(), 1, "one leaf is wrong, got {problems:?}");
    assert!(
        problems[0].0.contains("global-scale"),
        "the refusal names the leaf, got {}",
        problems[0].0
    );
    assert!(matches!(problems[0].1, Fault::UnsupportedValue { .. }));
}

#[test]
fn a_key_an_older_release_had_is_an_unknown_key_like_any_other() {
    let some_list = || list(vec![text("x")]);
    let cases: Vec<(Value, &str)> = vec![
        (
            table([("window-management", table([("new-window-placement", text("center"))]))]),
            "window-management.new-window-placement",
        ),
        (
            table([("window-management", table([("center-new-windows", flag(true))]))]),
            "window-management.center-new-windows",
        ),
        (
            table([("window-management", table([("workspace-ids", some_list())]))]),
            "window-management.workspace-ids",
        ),
        (table([("shell", table([("enabled", flag(true))]))]), "shell"),
        (table([("animations", table([("open", flag(true))]))]), "animations"),
        (table([("keybindings", table([("close", flag(true))]))]), "keybindings"),
        (table([("portals", table([("screencast", flag(true))]))]), "portals"),
        (
            table([("window-management", table([("disable-workarounds", flag(true))]))]),
            "window-management.disable-workarounds",
        ),
        // Focus, raising, titlebar clicks and drags moved to the bundled `window-state` plugin's block.
        (
            table([("window-management", table([("focus-mode", text("hover"))]))]),
            "window-management.focus-mode",
        ),
        (
            table([("window-management", table([("edge-tiling", flag(true))]))]),
            "window-management.edge-tiling",
        ),
        (
            table([(
                "window-management",
                table([("action-right-click-titlebar", text("menu"))]),
            )]),
            "window-management.action-right-click-titlebar",
        ),
        (
            table([("window-management", table([("attach-modal-dialogs", flag(true))]))]),
            "window-management.attach-modal-dialogs",
        ),
        (
            table([(
                "extensions",
                table([("example.ext", table([("provider", text("services"))]))]),
            )]),
            "extensions",
        ),
        (table([("extension-dirs", some_list())]), "extension-dirs"),
        (table([("extension_dirs", some_list())]), "extension_dirs"),
        (
            table([("frame-renderers", table([("cairo", some_list())]))]),
            "frame-renderers",
        ),
        (table([("window-rules", some_list())]), "window-rules"),
        (table([("workspace-sets", some_list())]), "workspace-sets"),
        (
            table([("layers", table([("gnoblin.portals", table([("secure", flag(true))]))]))]),
            "layers",
        ),
        (
            table([("protocols", table([("window-frame-renderer", flag(false))]))]),
            "protocols.window-frame-renderer",
        ),
    ];
    for (document, path) in cases {
        let problems = problems(document);
        assert_eq!(problems.len(), 1, "`{path}`: one key is wrong, got {problems:?}");
        assert_eq!(problems[0].0, path);
        assert!(
            matches!(problems[0].1, Fault::UnknownKey { .. }),
            "`{path}` is a typo-style refusal, not an explanation: {:?}",
            problems[0].1
        );
    }
}

#[test]
fn a_spelling_an_older_release_accepted_is_refused_like_any_other_wrong_value() {
    // `lrm` was once accepted as another spelling of `left-right-middle`. There is one spelling for each value now, and
    // the error lists them.
    let found = problems(table([(
        "input",
        table([("touchpad", table([("tap-button-map", text("lrm"))]))]),
    )]));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0, "input.touchpad.tap-button-map");
    match &found[0].1 {
        Fault::UnsupportedValue { expected } => {
            assert_eq!(expected, "one of default, left-right-middle, left-middle-right");
        }
        other => panic!("expected an unsupported value, got {other:?}"),
    }
}

#[test]
fn inherit_is_kept_apart_from_a_value() {
    let document = table([("input", table([("mouse", table([("speed", text("inherit"))]))]))]);
    let config = Config::from_value(document).expect("valid");
    let mouse = config
        .input
        .as_ref()
        .and_then(|input| input.mouse.as_ref())
        .expect("mouse");
    assert_eq!(mouse.speed, Some(Inherit::Inherit));
}

/// A swipe along x from the origin, the path every gesture test below starts from.
fn swipe_right_path() -> Value {
    list(vec![
        table([("x", number(0.0)), ("y", number(0.0))]),
        table([("x", number(1.0)), ("y", number(0.0))]),
    ])
}

#[test]
fn a_gesture_needs_a_command() {
    let gesture = table([
        ("name", text("bare")),
        ("gesture", text("swipe")),
        ("fingers", int(3)),
        ("path", swipe_right_path()),
    ]);
    let problems = problems(table([("touchpad-gestures", list(vec![gesture]))]));
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].0, "touchpad-gestures[1].command");
    assert!(matches!(problems[0].1, Fault::Missing { .. }));
}

#[test]
fn a_gesture_that_still_names_an_action_is_an_unknown_key() {
    let alone = table([
        ("name", text("old")),
        ("gesture", text("swipe")),
        ("fingers", int(3)),
        ("path", swipe_right_path()),
        ("action", text("workspace.next")),
    ]);
    let with_command = table([
        ("name", text("old")),
        ("gesture", text("swipe")),
        ("fingers", int(3)),
        ("path", swipe_right_path()),
        ("action", text("workspace.next")),
        ("command", list(vec![text("kgx")])),
    ]);
    // With a command the unknown key is the only problem; without one, the entry is refused for the missing command alone.
    let problems_with = problems(table([("touchpad-gestures", list(vec![with_command]))]));
    assert_eq!(problems_with.len(), 1, "{problems_with:?}");
    assert_eq!(problems_with[0].0, "touchpad-gestures[1].action");
    assert!(
        matches!(problems_with[0].1, Fault::UnknownKey { .. }),
        "{:?}",
        problems_with[0].1
    );
    let problems_alone = problems(table([("touchpad-gestures", list(vec![alone]))]));
    assert!(!problems_alone.is_empty(), "an entry with no command is refused");
}

#[test]
fn a_gesture_that_still_sets_when_is_refused_as_an_unknown_key() {
    let gesture = table([
        ("name", text("lock-screen")),
        ("gesture", text("swipe")),
        ("fingers", int(3)),
        (
            "path",
            list(vec![
                table([("x", number(0.0)), ("y", number(0.0))]),
                table([("x", number(1.0)), ("y", number(0.0))]),
            ]),
        ),
        ("command", list(vec![text("kgx")])),
        ("when", text("locked")),
    ]);
    let problems = problems(table([("touchpad-gestures", list(vec![gesture]))]));
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].0, "touchpad-gestures[1].when");
    assert!(matches!(problems[0].1, Fault::UnknownKey { .. }));
}

#[test]
fn two_gestures_that_claim_the_same_movement_conflict() {
    let gesture = |name: &str| {
        table([
            ("name", text(name)),
            ("gesture", text("swipe")),
            ("fingers", int(3)),
            (
                "path",
                list(vec![
                    table([("x", number(0.0)), ("y", number(0.0))]),
                    table([("x", number(1.0)), ("y", number(0.0))]),
                ]),
            ),
            ("command", list(vec![text("kgx")])),
        ])
    };
    let problems = problems(table([(
        "touchpad-gestures",
        list(vec![gesture("first"), gesture("second")]),
    )]));
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].0, "touchpad-gestures[2]");
    assert!(matches!(problems[0].1, Fault::Conflict { .. }));
}

#[test]
fn a_swipe_path_must_start_at_the_origin() {
    let gesture = table([
        ("name", text("away")),
        ("gesture", text("swipe")),
        ("fingers", int(3)),
        (
            "path",
            list(vec![
                table([("x", number(0.5)), ("y", number(0.0))]),
                table([("x", number(1.0)), ("y", number(0.0))]),
            ]),
        ),
        ("command", list(vec![text("kgx")])),
    ]);
    let problems = problems(table([("touchpad-gestures", list(vec![gesture]))]));
    assert_eq!(problems[0].0, "touchpad-gestures[1].path");
}

#[test]
fn an_unknown_protocol_is_refused_with_the_protocol_list() {
    let document = table([("protocols", table([("wlr_screencopy", flag(false))]))]);
    let problems = problems(document);
    assert_eq!(problems[0].0, "protocols.wlr_screencopy");
    let accepted = accepted_keys(&problems[0]).expect("the protocol list is the hint");
    assert!(
        accepted.contains(&"wlr-screencopy"),
        "the hint spells the name in kebab-case"
    );
}

#[test]
fn a_workspace_id_must_be_unique() {
    let document = table([(
        "workspaces",
        list(vec![
            table([("id", text("main")), ("name", text("Main"))]),
            table([("id", text("main")), ("name", text("Other"))]),
        ]),
    )]);
    let problems = problems(document);
    assert_eq!(problems[0].0, "workspaces[2].id");
}

#[test]
fn a_workspace_entry_must_have_a_name() {
    let document = table([("workspaces", list(vec![table([("id", text("main"))])]))]);
    let problems = problems(document);
    assert_eq!(problems[0].0, "workspaces[1].name");
    assert_eq!(
        problems[0].1,
        Fault::Missing {
            expected: "a workspace name"
        }
    );
}

#[test]
fn an_invalid_device_id_is_refused_at_its_path() {
    let document = table([(
        "input",
        table([("tablets", table([("123:", table([("mapping", text("absolute"))]))]))]),
    )]);
    let problems = problems(document);
    assert_eq!(problems[0].0, "input.tablets.123:");
    assert!(matches!(problems[0].1, Fault::UnsupportedValue { .. }));
}

#[test]
fn a_non_finite_number_is_reported_at_its_path() {
    let document = table([("input", table([("mouse", table([("speed", number(f64::NAN))]))]))]);
    let problems = problems(document);
    assert_eq!(problems[0].0, "input.mouse.speed");
    assert_eq!(problems[0].1, Fault::NotFinite);
}

#[test]
fn a_tree_nested_past_the_limit_is_refused_before_any_section() {
    let mut nested = Value::Integer(1);
    for _ in 0..=MAX_DEPTH {
        nested = Value::table([("k", nested)]);
    }
    let problems = problems(nested);
    assert_eq!(
        problems.len(),
        1,
        "a tree that cannot be walked is refused before its keys are read"
    );
    assert!(matches!(problems[0].1, Fault::TooDeep { maximum } if maximum == MAX_DEPTH));
}

#[test]
fn a_root_that_is_not_a_table_names_the_document() {
    let problems = problems(list(vec![]));
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].0, "<document>");
}

#[test]
fn a_committed_document_that_sets_a_table_no_release_reads_is_one_unknown_setting_line() {
    // The runtime commits a document as JSON bytes, so this is the text a person who still has the table sees.
    let error =
        Config::from_json_bytes(br#"{"layers":{"gnoblin.portals":{"secure":true}}}"#).expect_err("an unknown table");
    assert!(error.starts_with("layers: unknown setting; accepted: "), "{error}");
    assert_eq!(
        error.lines().count(),
        1,
        "one table is wrong, one line says so: {error}"
    );
}
