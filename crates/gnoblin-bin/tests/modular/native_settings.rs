//! A Rust plugin writes a setting of the compositor, and the next login reads it.
//!
//! The plugin calls nothing but the setter (`gnoblin.compositor.user_shaders = false`). The core's plugin host commits what it wrote, the
//! compositor keeps it as the plugin settings layer beside its last accepted document, and the next session of the same home lays its
//! `config.kdl` (which enables the plugin) over that layer and starts with the setting. What is asserted is what the compositor holds (its
//! revision and document, read over the socket) and what the second login's plugin reads back, and not what the first plugin believes.
//!
//! A headless session has no input device, so the setting written here is the compositor's own and not a device's: the one a plugin can write
//! without one. The settings of the devices take the same path (`gnoblin.input.document` holds both), and the tests of the core hold that
//! path to the document it commits for a device (`gnoblin-core-impl/tests/input.rs`).

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::time::Duration;

use gnoblin_config::{Config, Store, Value};
use serde_json::json;

use crate::support::native_plugin::{Gnoblin, Home, plugins};

use super::native_root::seat_asks_for_reduced_motion;
use super::shader_filter::{accepted_document, start_native};

/// The revision the compositor holds and its document, once it holds one.
fn accepted(ipc: &Path) -> Option<(u64, serde_json::Value)> {
    let (major, minor, patch) = gnoblin_proto::IPC_VERSION;
    let transport = gnoblin_client::unix::UnixTransport::connect(ipc).ok()?;
    let mut client =
        gnoblin_client::Client::connect(transport, gnoblin_proto::Version::new(major, minor, patch)).ok()?;
    let (revision, bytes) = client.configuration().ok()??;
    Some((revision, serde_json::from_slice(&bytes).ok()?))
}

/// Whether the compositor holds `compositor.user-shaders = false`.
fn switched_off(ipc: &Path) -> bool {
    accepted_document(ipc).is_some_and(|document| document["compositor"]["user-shaders"] == false)
}

/// A home whose plugin settings layer (what an earlier login's plugins committed) is `document`, kept for the `config.kdl` of its
/// configuration directory, which does not exist yet: the session writes it with the plugin's block and lays it over the layer.
fn home_with_stored(document: &serde_json::Value) -> Home {
    let home = Home::new();
    let state = home.root().join("state");
    fs::create_dir(&state).expect("the state directory");
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).expect("the state mode");
    let config = Config::from_value(Value::from_json(document).expect("a document")).expect("a valid document");
    Store::new(&state)
        .plugin_settings()
        .save(&home.root().join("config/gnoblin/config.kdl"), &config)
        .expect("the stored plugin settings layer");
    home
}

/// The lines every login's plugin logs: it read the default (or what the last login left) and then what it wrote.
#[track_caller]
fn reads(session: &mut Gnoblin, before: &str) {
    session.wait_log("the plugin read the setting", |line| {
        line.contains(&format!("settings: before = {before}"))
    });
    session.wait_log("the plugin read what it wrote", |line| {
        line.contains("settings: after = false")
    });
}

#[test]
fn a_rust_plugin_writes_compositor_user_shaders_and_the_next_login_reads_it() {
    let plugin = &plugins().settings;
    let mut first = start_native(Home::new(), plugin);
    reads(&mut first, "true");
    let ipc = first.ipc();
    first.wait_for("the compositor accepted compositor.user-shaders = false", |_| {
        switched_off(&ipc)
    });

    let mut second = start_native(first.into_home(), plugin);
    reads(&mut second, "false");
}

/// The commit lays what the plugin wrote over the document the session started with: a section no setting of the plugin names is carried
/// over, and the login after it still has all of them. The document also holds `plugin-sections`, which is `config.kdl`'s: the block that
/// enables the plugin.
#[test]
fn the_commit_of_a_rust_plugin_keeps_the_sections_the_last_login_accepted() {
    let plugin = &plugins().settings;
    let home = home_with_stored(&json!({"appearance": {"reduced-motion": true}, "cursor": {"size": 32}}));
    let mut first = start_native(home, plugin);
    reads(&mut first, "true");
    let ipc = first.ipc();
    first.wait_for("the compositor accepted compositor.user-shaders = false", |_| {
        switched_off(&ipc)
    });
    let mut document = accepted_document(&ipc).expect("the compositor holds a document");
    let file = document
        .as_object_mut()
        .expect("the document is a table")
        .remove("plugin-sections");
    assert!(
        file.as_ref()
            .is_some_and(|sections| sections.get("plugin_settings").is_some()),
        "the block of config.kdl that enables the plugin: {file:?}"
    );
    assert_eq!(
        document,
        json!({
            "appearance": {"reduced-motion": true},
            "cursor": {"size": 32},
            "compositor": {"user-shaders": false},
        }),
        "the sections of the last login are still in the document"
    );

    let mut second = start_native(first.into_home(), plugin);
    reads(&mut second, "false");
    let ipc = second.ipc();
    second.wait_for("the seat still asks for reduced motion", |_| {
        seat_asks_for_reduced_motion(&ipc)
    });
}

/// A write that the document already says is not a commit, and the writes of one start are one. Every session of a plugin reads the
/// `config.kdl` that enables it, and the document the file starts the session with is revision 1: the first login of a Rust plugin makes
/// exactly one revision more for its write, and the second login, which writes the same value, none.
#[test]
fn a_rust_plugin_makes_one_revision_for_its_write_and_none_for_the_same_write_at_the_next_login() {
    let plugin = &plugins().settings;
    let mut first = start_native(Home::new(), plugin);
    reads(&mut first, "true");
    let ipc = first.ipc();
    first.wait_for("the compositor accepted compositor.user-shaders = false", |_| {
        switched_off(&ipc)
    });
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        accepted(&ipc).map(|(revision, _)| revision),
        Some(2),
        "revision 1 is the document config.kdl started the session with, revision 2 the plugin's write"
    );

    let mut second = start_native(first.into_home(), plugin);
    reads(&mut second, "false");
    let ipc = second.ipc();
    std::thread::sleep(Duration::from_millis(500));
    let held = accepted(&ipc);
    assert_eq!(
        held.as_ref().map(|(revision, _)| *revision),
        Some(1),
        "the document of the last login already says it: {held:?}"
    );
    assert_eq!(
        held.map(|(_, document)| document["compositor"]["user-shaders"].clone()),
        Some(json!(false)),
        "the session started with what the plugin wrote at the last login"
    );
}
