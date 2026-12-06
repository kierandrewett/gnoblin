//! The bundled `output-profiles` plugin, driven through `config.kdl` the way a user drives it: a headless session whose second
//! monitor is plugged in and out over the IPC (`output.add`, `output.remove`, as a virtual output), the profiles of the block, and
//! the supersample factor each screen of the compositor's tree then has. The factor is the setting asserted because it keeps an
//! output's logical size, so the layout of the two outputs is the same whichever profile applies.

use std::path::Path;

use gnoblin_client::Client;
use gnoblin_client::unix::UnixTransport;

use crate::support::native_plugin::{Gnoblin, Prefix, save_over};
use crate::support::snapshot;

use super::bundled_plugins::start;
use super::desktop_windows::NO_PINGS;

/// A profile for the session's own output alone, and one for it with the second output beside it.
const PROFILES: &str = r#"    profile "two" {
        output "HEADLESS-1" {
            supersample 1
        }
        output "HEADLESS-2" {
            supersample 2
        }
    }
    profile "one" {
        output "HEADLESS-1" {
            supersample 2
        }
    }
"#;

/// The `config.kdl` of a session whose `output-profiles` block holds `profiles`.
fn config(profiles: &str) -> String {
    format!("{NO_PINGS}output-profiles {{\n{profiles}}}\n")
}

/// Starts the bundled plugins with `profiles` as the `output-profiles` block, and waits until the plugin read it.
fn start_with(profiles: &str) -> (Prefix, Gnoblin) {
    let (prefix, mut session) = start(&config(profiles));
    session.wait_log("output-profiles read its block", |line| {
        line.contains("output-profiles: profiles ") || line.contains("output-profiles: no profiles")
    });
    (prefix, session)
}

/// The session owner's IPC connection, which may add and remove virtual outputs.
fn owner(ipc: &Path) -> Client<UnixTransport> {
    let (major, minor, patch) = gnoblin_proto::IPC_VERSION;
    Client::connect(
        UnixTransport::connect(ipc).expect("the session is listening"),
        gnoblin_proto::Version::new(major, minor, patch),
    )
    .expect("the session accepts this build")
}

/// The supersample factor of the screen of `connector`: 1 while the tree carries the default, `None` with no such screen.
fn supersample(ipc: &Path, connector: &str) -> Option<f64> {
    let screen = snapshot(ipc).into_iter().find(|node| {
        node.class == "screen"
            && node
                .props
                .iter()
                .any(|prop| prop.key == "connector" && prop.value_text == connector)
    })?;
    Some(
        screen
            .props
            .iter()
            .find(|prop| prop.key == "supersample")
            .map_or(1.0, |prop| prop.value_double),
    )
}

/// How many times the log holds `text`.
fn count(session: &Gnoblin, text: &str) -> usize {
    session.log_text().matches(text).count()
}

#[test]
fn the_profile_for_exactly_the_connected_outputs_applies_as_monitors_come_and_go() {
    let (_prefix, mut session) = start_with(PROFILES);
    let ipc = session.ipc();
    session.wait_log("the profile for one output applies", |line| {
        line.contains("output-profiles: profile one applies to HEADLESS-1")
    });
    session.wait_for("HEADLESS-1 is composed at twice its mode", |_| {
        supersample(&ipc, "HEADLESS-1") == Some(2.0)
    });

    // A second monitor: the connected outputs are the two of `two`.
    let mut owner = owner(&ipc);
    let added = owner
        .output_add(800, 600, 100)
        .expect("a headless session adds an output");
    assert_eq!(added.connector, "HEADLESS-2");
    session.wait_log("the profile for two outputs applies", |line| {
        line.contains("output-profiles: profile two applies to HEADLESS-1, HEADLESS-2")
    });
    session.wait_for("each output has the factor of `two`", |_| {
        supersample(&ipc, "HEADLESS-1") == Some(1.0) && supersample(&ipc, "HEADLESS-2") == Some(2.0)
    });

    // Unplugged again: `one` applies again.
    let applied = count(&session, "output-profiles: profile one applies to HEADLESS-1");
    owner.output_remove(added.number).expect("the output is removed");
    session.wait_for("the profile for one output applies again", |session| {
        count(session, "output-profiles: profile one applies to HEADLESS-1") > applied
    });
    session.wait_for("HEADLESS-1 is composed at twice its mode again", |_| {
        supersample(&ipc, "HEADLESS-1") == Some(2.0)
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_saved_block_applies_at_once_and_with_no_profile_for_the_outputs_nothing_changes() {
    let (_prefix, mut session) = start_with(PROFILES);
    let ipc = session.ipc();
    session.wait_for("`one` applies", |_| supersample(&ipc, "HEADLESS-1") == Some(2.0));

    // A profile for a monitor that is not connected is not for these outputs: the output keeps what it has.
    save_over(
        &session.home().config().join("config.kdl"),
        &config("    profile \"docked\" {\n        output \"DP-9\" {\n            supersample 1\n        }\n    }\n"),
    );
    session.wait_log("no profile is for the connected outputs", |line| {
        line.contains("output-profiles: no profile is for the connected outputs HEADLESS-1")
    });
    assert_eq!(
        supersample(&ipc, "HEADLESS-1"),
        Some(2.0),
        "the output keeps its factor"
    );

    // A saved `one` with another factor applies at once to the same monitor.
    save_over(
        &session.home().config().join("config.kdl"),
        &config(
            "    profile \"one\" {\n        output \"HEADLESS-1\" {\n            supersample 1\n        }\n    }\n",
        ),
    );
    session.wait_for("the saved factor applies", |_| {
        supersample(&ipc, "HEADLESS-1") == Some(1.0)
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_profile_whose_layout_overlaps_is_refused_whole_and_the_arrangement_stays() {
    // `two` puts the second output on top of the first: the compositor refuses the layout, and as the profile is one transaction
    // the first output's own change (supersample 1) is refused with it.
    let (_prefix, mut session) = start_with(
        "    profile \"two\" {\n        output \"HEADLESS-1\" {\n            supersample 1\n        }\n        output \"HEADLESS-2\" {\n            position x=0 y=0\n            supersample 2\n        }\n    }\n    profile \"one\" {\n        output \"HEADLESS-1\" {\n            supersample 2\n        }\n    }\n",
    );
    let ipc = session.ipc();
    session.wait_for("`one` applies", |_| supersample(&ipc, "HEADLESS-1") == Some(2.0));

    let mut owner = owner(&ipc);
    let added = owner
        .output_add(800, 600, 100)
        .expect("a headless session adds an output");
    assert_eq!(added.connector, "HEADLESS-2");
    session.wait_log("the overlapping profile is refused as a whole", |line| {
        line.contains("output-profiles: profile two (HEADLESS-1, HEADLESS-2) was refused")
    });
    assert_eq!(
        supersample(&ipc, "HEADLESS-1"),
        Some(2.0),
        "the first output keeps the factor of `one`: {}",
        session.log_text()
    );
    assert_eq!(
        supersample(&ipc, "HEADLESS-2"),
        Some(1.0),
        "the second output keeps the factor it came with"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_mistake_is_logged_at_its_line_and_leaves_its_profile_out() {
    let (_prefix, mut session) = start_with(
        "    profile \"bad\" {\n        output \"HEADLESS-1\" {\n            scale 9\n        }\n    }\n    profile \"one\" {\n        output \"HEADLESS-1\" {\n            supersample 2\n        }\n    }\n",
    );
    // `output-profiles {` is line 4 of the file: `window-management { check-alive-timeout 0 }` takes three.
    session.wait_log("the mistake is logged at its line", |line| {
        line.contains("config.kdl:7") && line.contains("`scale`: expected a number from 0.5 to 4, got 9")
    });
    session.wait_log("the other profile applies", |line| {
        line.contains("output-profiles: profile one applies to HEADLESS-1")
    });
}
