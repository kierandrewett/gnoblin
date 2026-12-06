//! The bundled `blur` plugin in a real session of the bundled plugins: it runs, and what it writes to a window's node is what its
//! rules and the window's client ask for. With no rule, a window whose client asks for nothing is not blurred, as with the
//! compositor's own blur before the plugin.
//!
//! The session draws with the software renderer, which draws no program: what is asserted is the tree (the window node's
//! `effects`), the plugin listing and the log, not pixels. The renderers' own tests and the plugin's parity tests prove the drawing.

use std::path::Path;
use std::time::Duration;

use crate::support::native_plugin::{Gnoblin, plugin_row};
use crate::support::snapshot;

use super::bundled_plugins::start;
use super::desktop_windows::{open, titlebar_of};

/// How long the test waits to see that something does not happen.
const QUIET: Duration = Duration::from_millis(1500);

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
