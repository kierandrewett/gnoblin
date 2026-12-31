//! Where a native plugin's pages come from: the installed file when nothing can change it under the mapping, a private copy
//! otherwise (`gnoblin-plugin-host`'s `native/copies.rs`).
//!
//! A plugin file its user cannot write runs from its own path, so the pages are the installed file's page cache and a
//! session with thirteen large plugins holds no second copy of them. A file the user can write gets a copy: a build that
//! overwrites it in place would otherwise rewrite the pages of a running mapping. The proof is the compositor's own
//! `/proc/PID/maps`.

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

mod support;
use support::native_plugin::*;

/// The lines of the compositor's memory map that name the plugin's library, by file name.
fn mapped(session: &Gnoblin, file: &str) -> Vec<String> {
    fs::read_to_string(format!("/proc/{}/maps", session.pid()))
        .expect("the compositor's memory map")
        .lines()
        .filter(|line| line.contains(file))
        .map(str::to_owned)
        .collect()
}

/// Starts a session with the plugin at `live` and returns it once the plugin runs.
fn run(live: &Path, home: Home) -> Gnoblin {
    home.write(
        "config/gnoblin/config.kdl",
        &format!("hot_reload {{\n    path \"{}\"\n}}\n", live.display()),
    );
    let mut session = Gnoblin::launch(home, Launch::compositor(&[]));
    session.wait_serving();
    session.wait_log("the plugin runs", |line| {
        line.contains("the plugin hot_reload runs from ")
    });
    session
}

#[test]
fn a_plugin_file_the_user_cannot_write_runs_from_its_own_path_and_one_the_user_can_write_runs_from_a_copy() {
    if rustix::process::geteuid().is_root() {
        println!("skipping: root can write any file, so it copies every plugin");
        return;
    }
    let hot = hot();

    let home = Home::new();
    let live = home.copy(&hot.v1, "live/libhot_reload.so");
    fs::set_permissions(&live, fs::Permissions::from_mode(0o555)).expect("the file takes no writes");
    let session = run(&live, home);
    let maps = mapped(&session, "libhot_reload.so");
    assert!(
        maps.iter().any(|line| line.ends_with(&live.display().to_string())),
        "the library is mapped from {}: {maps:#?}",
        live.display()
    );
    assert!(
        !maps
            .iter()
            .any(|line| line.contains("gen-") || line.contains("(deleted)")),
        "no private copy is mapped: {maps:#?}"
    );
    drop(session);

    let home = Home::new();
    let live = home.copy(&hot.v1, "live/libhot_reload.so");
    fs::set_permissions(&live, fs::Permissions::from_mode(0o755)).expect("the file is open to writes");
    let session = run(&live, home);
    let maps = mapped(&session, "libhot_reload.so");
    assert!(
        maps.iter()
            .any(|line| line.contains("gen-") && line.contains("(deleted)")),
        "the library is mapped from a private copy, whose name is gone: {maps:#?}"
    );
    assert!(
        !maps.iter().any(|line| line.ends_with(&live.display().to_string())),
        "the file itself is not mapped: {maps:#?}"
    );
}
