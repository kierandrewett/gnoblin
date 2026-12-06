//! The bundled `input-devices` plugin, driven through `config.kdl` the way a user drives it: the entries of its block reach the
//! compositor's `input_devices` object, a saved block takes back an entry it no longer has, and turning the plugin off takes back every
//! entry. What an entry does to a device of that name is the compositor's, and is tested there with virtual devices
//! (`gnoblin-compositor`'s `input_settings` test) and in the backend's device book.

use std::path::Path;

use gnoblin_client::Client;
use gnoblin_client::unix::UnixTransport;
use gnoblin_model::{Filter, TypeKey, Value};

use crate::support::native_plugin::{Gnoblin, Prefix, save_over};

use super::bundled_plugins::{configure, start};
use super::desktop_windows::NO_PINGS;

/// Two devices: one by name in the block form, one by vendor and product in the property form.
const DEVICES: &str = r#"    device "Logitech MX Master 3" {
        speed 0.3
        natural-scroll true
    }
    device "046D:4082" speed=-0.5 accel-profile="flat"
"#;

/// The `config.kdl` of a session whose `input-devices` block holds `devices`.
fn config(devices: &str) -> String {
    format!("{NO_PINGS}input-devices {{\n{devices}}}\n")
}

/// Starts the bundled plugins with `devices` as the `input-devices` block, and waits until the plugin read it.
fn start_with(devices: &str) -> (Prefix, Gnoblin) {
    let (prefix, mut session) = start(&config(devices));
    session.wait_log("input-devices read its block", |line| {
        line.contains("input-devices: settings for ") || line.contains("input-devices: no devices")
    });
    (prefix, session)
}

/// The devices the compositor's `input_devices` object says have entries, in order.
fn entries(ipc: &Path) -> Vec<String> {
    let (major, minor, patch) = gnoblin_proto::IPC_VERSION;
    let mut client = Client::connect(
        UnixTransport::connect(ipc).expect("the session is listening"),
        gnoblin_proto::Version::new(major, minor, patch),
    )
    .expect("the session accepts this build");
    let snapshot = client.subscribe(Filter::All).expect("the snapshot");
    let object = snapshot
        .objects()
        .iter()
        .find(|view| view.ty() == &TypeKey::gnoblin("input_devices"))
        .expect("the input_devices object");
    match object.property("devices") {
        Some(Value::List(devices)) => devices
            .iter()
            .filter_map(|device| match device {
                Value::Text(device) => Some(device.clone()),
                _ => None,
            })
            .collect(),
        other => panic!("`devices` is a list of strings, got {other:?}"),
    }
}

#[test]
fn the_entries_of_the_block_reach_the_compositor_and_go_with_the_block_and_the_plugin() {
    let (_prefix, mut session) = start_with(DEVICES);
    let ipc = session.ipc();
    session.wait_log("both entries were handed over", |line| {
        line.contains("input-devices: settings for Logitech MX Master 3, 046D:4082")
    });
    session.wait_for("the compositor holds both entries", |_| {
        entries(&ipc) == ["Logitech MX Master 3", "046d:4082"]
    });

    // A saved block without the named mouse takes its entry back and keeps the other.
    save_over(
        &session.home().config().join("config.kdl"),
        &config("    device \"046D:4082\" speed=-0.5\n"),
    );
    session.wait_for("only the numbered device has an entry", |_| {
        entries(&ipc) == ["046d:4082"]
    });

    // Off: the generation ends, and the core takes back what it set.
    configure(
        &mut session,
        &format!("{NO_PINGS}input-devices false\n"),
        "input-devices",
        "disabled",
    );
    session.wait_for("no device has an entry", |_| entries(&ipc).is_empty());
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_mistake_is_logged_at_its_line_and_leaves_only_its_entry_out() {
    let (_prefix, mut session) =
        start_with("    device \"Bad Mouse\" {\n        speed 4\n    }\n    device \"Good Mouse\" speed=0.1\n");
    // `input-devices {` is line 4 of the file: `window-management { check-alive-timeout 0 }` takes three.
    session.wait_log("the mistake is logged at its line", |line| {
        line.contains("config.kdl:6") && line.contains("`speed`: expected a number from -1 to 1, got 4")
    });
    let ipc = session.ipc();
    session.wait_for("the other entry is in force", |_| entries(&ipc) == ["Good Mouse"]);
}
