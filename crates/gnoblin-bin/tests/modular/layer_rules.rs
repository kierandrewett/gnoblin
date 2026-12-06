//! The bundled `layer-rules` plugin, driven through `config.kdl` the way a user drives it: real layer-shell clients (a bar on the
//! `top` layer, an overlay over the whole output), the rules of the block, and what the compositor's tree then holds for each
//! surface (its opacity, corners, tags and the `blur` plugin's effect) and who hears a pointer press. A saved block applies live
//! and takes back what a rule no longer gives; a mistake is logged with its line.
//!
//! The session draws with the software renderer, which draws no program: the blur is asserted on the tree, as in `blur_plugin`.

use std::path::Path;

use gnoblin_proto::tree::snapshot_node::Properties;

use crate::support::native_plugin::{Gnoblin, Pointer, Prefix, save_over};
use crate::support::{Mapper, snapshot};

use super::bundled_plugins::start;
use super::desktop_windows::{NO_PINGS, SCREEN, open, rect_of};

/// The left pointer button.
const BUTTON_LEFT: u32 = 0x110;

/// The height of the test bar.
const BAR: u32 = 30;

/// The `config.kdl` of a session whose `layer-rules` block holds `rules`.
fn config(rules: &str) -> String {
    format!("{NO_PINGS}layer-rules {{\n{rules}}}\n")
}

/// Starts the bundled plugins with `rules` as the `layer-rules` block, and waits until the plugin read it (a plugin with a block
/// loads after the others).
fn start_with(rules: &str) -> (Prefix, Gnoblin) {
    let (prefix, mut session) = start(&config(rules));
    session.wait_log("layer-rules read its block", |line| {
        line.contains("layer-rules: rules ")
    });
    (prefix, session)
}

/// Saves `rules` as the block and waits until the plugin read it again and logged `read`.
fn save_rules(session: &mut Gnoblin, rules: &str, read: &str) {
    let reads = session.log_text().matches(read).count();
    save_over(&session.home().config().join("config.kdl"), &config(rules));
    session.wait_for("layer-rules read the block again", |session| {
        session.log_text().matches(read).count() > reads
    });
}

/// The node of the layer surface of `namespace`, as the tree holds it now.
fn layer_of(ipc: &Path, namespace: &str) -> Option<Properties> {
    snapshot(ipc).into_iter().find(|node| {
        node.class == "surface"
            && node
                .props
                .iter()
                .any(|prop| prop.key == "namespace" && prop.value_text == namespace)
    })
}

/// The double `key` of the layer surface of `namespace`, or `default` while the tree carries the default.
fn number(ipc: &Path, namespace: &str, key: &str, default: f64) -> f64 {
    layer_of(ipc, namespace)
        .and_then(|node| node.props.into_iter().find(|prop| prop.key == key))
        .map_or(default, |prop| prop.value_double)
}

/// The tags of the layer surface of `namespace`.
fn tags(ipc: &Path, namespace: &str) -> Vec<String> {
    layer_of(ipc, namespace)
        .and_then(|node| node.props.into_iter().find(|prop| prop.key == "tags"))
        .map(|prop| prop.value_texts)
        .unwrap_or_default()
}

/// Whether the layer surface of `namespace` lets the pointer through.
fn pointer_through(ipc: &Path, namespace: &str) -> bool {
    layer_of(ipc, namespace)
        .and_then(|node| node.props.into_iter().find(|prop| prop.key == "pointer_through"))
        .is_some_and(|prop| prop.value_bool)
}

/// The source of the last pass (the resolve) of the program effect on the layer surface of `namespace`, or `None` when it has
/// none.
fn resolve_of(ipc: &Path, namespace: &str) -> Option<String> {
    let node = layer_of(ipc, namespace)?;
    let effects = node.props.iter().find(|prop| prop.key == "effects")?;
    let program = effects.value_effects.iter().find(|effect| effect.kind == "program")?;
    program.program.last().map(|pass| pass.source.clone())
}

#[test]
fn a_rule_gives_a_bar_its_look_and_the_blur_and_a_saved_block_takes_back_what_it_no_longer_gives() {
    let (_prefix, mut session) = start_with(
        r#"    rule "bar" {
        match namespace="test-bar" layer="top"
        opacity 0.75
        corner-radius 6
        blur true
        ignore-alpha 0.25
    }
    rule "overlays" {
        match layer="overlay"
        opacity 0.5
    }
"#,
    );
    let mut bar = Mapper::connect(&session.wayland_privileged());
    bar.map_bar("test-bar", BAR);
    let mut other = Mapper::connect(&session.wayland_privileged());
    other.map_bar("other-bar", BAR);
    let ipc = session.ipc();
    session.wait_for("the bar has the rule's look and the alpha-masked blur", |_| {
        number(&ipc, "test-bar", "opacity", 1.0) == 0.75
            && number(&ipc, "test-bar", "corner_radius", 0.0) == 6.0
            && resolve_of(&ipc, "test-bar").is_some_and(|source| source.contains("second(uv).a <= 0.250"))
    });
    assert_eq!(tags(&ipc, "test-bar"), ["blur", "blur-ignore-alpha=0.25"]);
    assert_eq!(
        number(&ipc, "other-bar", "opacity", 1.0),
        1.0,
        "a bar no rule matches (the overlay rule tests the layer) is left alone"
    );
    assert!(tags(&ipc, "other-bar").is_empty());
    assert_eq!(resolve_of(&ipc, "other-bar"), None);

    // The bar keeps its opacity from a later rule, and loses what no rule gives it now.
    save_rules(
        &mut session,
        r#"    rule "bar" {
        match namespace-regex="^test-"
        opacity 0.9
    }
"#,
        "layer-rules: rules bar",
    );
    session.wait_for("the bar's look follows the saved block", |_| {
        number(&ipc, "test-bar", "opacity", 1.0) == 0.9
            && number(&ipc, "test-bar", "corner_radius", 0.0) == 0.0
            && tags(&ipc, "test-bar").is_empty()
            && resolve_of(&ipc, "test-bar").is_none()
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_no_input_overlay_lets_the_pointer_through_to_the_window_under_it() {
    let (_prefix, mut session) =
        start_with("    rule \"none\" {\n        match namespace=\"nobody\"\n        no-input true\n    }\n");
    let mut window = open(&mut session, "under", (400, 300));
    let heard_window = window.pointer();
    let mut overlay = Mapper::connect(&session.wayland_privileged());
    let heard_overlay = overlay.pointer();
    overlay.map_overlay("dimmer");
    let ipc = session.ipc();
    session.wait_for("the overlay is in the tree", |_| layer_of(&ipc, "dimmer").is_some());
    let (x, y, width, height) = rect_of(&session, "under").expect("the window");
    let middle = ((x + width / 2.0) as u32, (y + height / 2.0) as u32);
    let mut pointer = Pointer::connect(&session.wayland_privileged(), SCREEN);

    // With no rule for it, the overlay takes the press over the window.
    pointer.move_to(middle.0 - 10, middle.1);
    pointer.move_to(middle.0, middle.1);
    let (window_before, overlay_before) = (heard_window.presses(), heard_overlay.presses());
    pointer.click(BUTTON_LEFT);
    session.wait_for("the overlay hears the press", |_| {
        overlay.roundtrip();
        heard_overlay.presses() > overlay_before
    });
    window.roundtrip();
    assert_eq!(
        heard_window.presses(),
        window_before,
        "the window under the overlay hears nothing"
    );

    // `no-input` lets the pointer through: the window hears the press and the overlay does not.
    save_rules(
        &mut session,
        "    rule \"dimmer\" {\n        match namespace=\"dimmer\" layer=\"overlay\"\n        no-input true\n    }\n",
        "layer-rules: rules dimmer",
    );
    session.wait_for("the overlay lets the pointer through", |_| {
        pointer_through(&ipc, "dimmer")
    });
    pointer.move_to(middle.0 + 10, middle.1);
    pointer.move_to(middle.0, middle.1);
    let (window_before, overlay_before) = (heard_window.presses(), heard_overlay.presses());
    pointer.click(BUTTON_LEFT);
    session.wait_for("the window under the overlay hears the press", |_| {
        window.roundtrip();
        heard_window.presses() > window_before
    });
    overlay.roundtrip();
    assert_eq!(heard_overlay.presses(), overlay_before, "the overlay hears nothing");

    // Without the rule the overlay takes the pointer again.
    save_rules(&mut session, "", "layer-rules: no rules");
    session.wait_for("the overlay takes the pointer again", |_| {
        !pointer_through(&ipc, "dimmer")
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_mistake_is_logged_at_its_line_and_leaves_its_rule_out() {
    let (_prefix, mut session) = start(&config(
        "    rule \"bad\" {\n        match layer=\"middle\"\n        opacity 0.5\n    }\n    rule \"good\" {\n        match namespace=\"test-bar\"\n        opacity 0.5\n    }\n",
    ));
    session.wait_log("layer-rules read its block", |line| {
        line.contains("layer-rules: rules good")
    });
    // `layer-rules {` is line 4 of the file: `window-management { check-alive-timeout 0 }` takes three.
    session.wait_log("the mistake is logged at its line", |line| {
        line.contains("config.kdl:6") && line.contains("`layer`: expected one of background, bottom, top, overlay")
    });
    let mut bar = Mapper::connect(&session.wayland_privileged());
    bar.map_bar("test-bar", BAR);
    let ipc = session.ipc();
    session.wait_for("the good rule applies", |_| {
        number(&ipc, "test-bar", "opacity", 1.0) == 0.5
    });
}
