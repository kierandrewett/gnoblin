//! The bundled `blur` plugin in a real session of the bundled plugins: it runs, and what it writes to a window's node is what its
//! rules and the window's client ask for. With no rule, a window whose client asks for nothing is not blurred; a window whose
//! client asks for a blur region (`ext-background-effect-v1`) gets the blur behind that region only.
//!
//! The session draws with the software renderer, which draws no program: what is asserted is the tree (the window node's
//! `effects`), the plugin listing and the log, not pixels. The renderers' own tests and the plugin's parity tests prove the drawing.
//! The test clients' buffers are ARGB and cleared, so every window here is translucent and would show the blur.

use std::path::Path;
use std::time::Duration;

use crate::support::native_plugin::{Gnoblin, plugin_row, save_over};
use crate::support::snapshot;

use super::bundled_plugins::start;
use super::desktop_windows::{NO_PINGS, open, titlebar_of};

/// How long the test waits to see that something does not happen.
const QUIET: Duration = Duration::from_millis(1500);

/// The log line the plugin writes each time it has read its block.
const READ: &str = "blur: radius ";

/// The `pad` of the blur the default block builds (`ceil(3.5 * 12 / 2 * sqrt(3))` of reach, five pixels for each of the four
/// the picture is reduced by, and one), and of a block with `radius 6` (reduced by two).
pub const DEFAULT_PAD: f64 = 58.0;
pub const SMALL_PAD: f64 = 30.0;

/// The `pad` of the program effect on the window node of `app`, or `None` when it has none (or no node).
fn program_pad(ipc: &Path, app: &str) -> Option<f64> {
    let node = snapshot(ipc)
        .into_iter()
        .find(|node| node.class == "window" && node.app_id == app)?;
    let effects = node.props.iter().find(|prop| prop.key == "effects")?;
    effects
        .value_effects
        .iter()
        .find(|effect| effect.kind == "program")
        .map(|effect| effect.pad)
}

/// The source of the last pass (the resolve) of the program effect on the window node of `app`, or `None` when it has none.
fn resolve_of(ipc: &Path, app: &str) -> Option<String> {
    let node = snapshot(ipc)
        .into_iter()
        .find(|node| node.class == "window" && node.app_id == app)?;
    let effects = node.props.iter().find(|prop| prop.key == "effects")?;
    let program = effects.value_effects.iter().find(|effect| effect.kind == "program")?;
    program.program.last().map(|pass| pass.source.clone())
}

#[test]
fn a_window_whose_client_asks_for_a_region_is_blurred_behind_it_only_unless_a_rule_names_it() {
    let (_prefix, mut session) = start(&format!(
        "{NO_PINGS}blur {{\n    rule \"glass\" {{\n        window app-id=\"glass\"\n    }}\n}}\n"
    ));
    session.wait_log("blur read its block", |line| {
        line.contains("blur: radius 12; rules glass")
    });
    let mut panel = open(&mut session, "panel", (400, 300));
    panel.blur_region(0, &[(0, 0, 400, 40), (0, 260, 100, 100)]);
    // The second rectangle is clipped to the 300 pixel high surface.
    session.wait_for("the panel's region is blurred", |session| {
        resolve_of(&session.ipc(), "panel").is_some_and(|source| {
            source.contains("fn inside(")
                && source.contains(
                    "array<vec4<f32>, 2>(vec4<f32>(0.000, 0.000, 400.000, 40.000), vec4<f32>(0.000, 260.000, 100.000, 300.000))",
                )
        })
    });
    assert_eq!(
        program_pad(&session.ipc(), "panel"),
        Some(DEFAULT_PAD),
        "the look of the block"
    );

    // A rule names a window whole, whatever region its client asks for.
    let mut glass = open(&mut session, "glass", (400, 300));
    glass.blur_region(0, &[(0, 0, 50, 50)]);
    session.wait_for("the matched window has the whole-window program", |session| {
        resolve_of(&session.ipc(), "glass").is_some_and(|source| !source.contains("fn inside("))
    });
    std::thread::sleep(QUIET);
    assert!(
        resolve_of(&session.ipc(), "glass").is_some_and(|source| !source.contains("fn inside(")),
        "the region does not take the place of the rule"
    );

    // No region, no blur.
    panel.blur_region(0, &[]);
    session.wait_for("the panel's blur is gone with its region", |session| {
        program_pad(&session.ipc(), "panel").is_none()
    });
    let log = session.log_text();
    assert!(
        !log.lines().any(|line| line.contains("blur: ") && !line.contains(READ)),
        "no listener of the plugin failed: {log}"
    );
    assert!(session.exited().is_none(), "{log}");
}

/// Saves `block` as the plugin's block and waits until the plugin has read it.
fn save_block(session: &mut Gnoblin, block: &str) {
    let reads = session.log_text().matches(READ).count();
    save_over(
        &session.home().config().join("config.kdl"),
        &format!("{NO_PINGS}blur {{\n{block}}}\n"),
    );
    session.wait_for("blur read its block again", |session| {
        session.log_text().matches(READ).count() > reads
    });
}

#[test]
fn two_rules_each_blur_their_window_with_their_settings_and_a_saved_block_applies_at_once() {
    let (_prefix, mut session) = start(&format!(
        "{NO_PINGS}blur {{\n    rule \"glass\" {{\n        window app-id=\"glass\"\n    }}\n    rule \"frost\" {{\n        window app-id=\"frost\"\n        radius 6\n    }}\n}}\n"
    ));
    session.wait_log("blur read its block", |line| {
        line.contains("blur: radius 12; rules glass, frost")
    });
    let _glass = open(&mut session, "glass", (400, 300));
    let _frost = open(&mut session, "frost", (400, 300));
    let _plain = open(&mut session, "plain", (400, 300));
    // The block's look, and the rule `frost`'s.
    session.wait_for("each rule's window has its rule's program", |session| {
        program_pad(&session.ipc(), "glass") == Some(DEFAULT_PAD)
            && program_pad(&session.ipc(), "frost") == Some(SMALL_PAD)
    });
    std::thread::sleep(QUIET);
    assert_eq!(
        program_pad(&session.ipc(), "plain"),
        None,
        "a window no rule names has no program"
    );

    // The child form of a match, and a new look: the plugin is not reloaded, and the windows follow the block.
    save_block(
        &mut session,
        "    radius 6\n    rule \"plain\" {\n        window {\n            app-id \"plain\"\n        }\n    }\n",
    );
    session.wait_for("the newly matched window has the smaller blur", |session| {
        program_pad(&session.ipc(), "plain") == Some(SMALL_PAD)
    });
    session.wait_for("the windows no rule names any more have no program", |session| {
        program_pad(&session.ipc(), "glass").is_none() && program_pad(&session.ipc(), "frost").is_none()
    });
    let log = session.log_text();
    assert!(!log.contains("the plugin blur did not start"), "{log}");
    assert!(session.exited().is_none(), "{log}");
}

/// The kinds of the effects the window node of `app` holds, or `None` while the window has no node.
fn effect_kinds(ipc: &Path, app: &str) -> Option<Vec<String>> {
    let node = snapshot(ipc)
        .into_iter()
        .find(|node| node.class == "window" && node.app_id == app)?;
    Some(
        node.props
            .iter()
            .find(|prop| prop.key == "effects")
            .map(|prop| prop.value_effects.iter().map(|effect| effect.kind.clone()).collect())
            .unwrap_or_default(),
    )
}

#[test]
fn the_blur_plugin_runs_and_with_no_rule_blurs_no_window() {
    let (_prefix, mut session) = start("");
    let row = plugin_row(&session, "blur").expect("blur is listed");
    assert_eq!(row["state"], "running", "{row}");

    let _window = open(&mut session, "plain", (400, 300));
    session.wait_for("the window has a titlebar", |session: &Gnoblin| {
        titlebar_of(session, "plain").is_some()
    });
    std::thread::sleep(QUIET);
    let kinds = effect_kinds(&session.ipc(), "plain").expect("the window's node");
    assert!(
        !kinds.iter().any(|kind| kind == "program"),
        "a window no rule names and whose client asks for no blur has no program: {kinds:?}"
    );
    let log = session.log_text();
    assert!(!log.contains("the plugin blur did not start"), "{log}");
    assert!(session.exited().is_none(), "{log}");
}
