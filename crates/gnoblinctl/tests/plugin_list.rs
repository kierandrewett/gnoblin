//! `gnoblinctl plugin list` from the real binary, without a session.
//!
//! The list is what the session's plugin host reports (`plugin.list`), so the command needs a session: with none it exits 3
//! naming the socket it tried, and reads nothing from the disk instead. What a running session lists is
//! `gnoblin-bin/tests/modular/bundled_plugins.rs`'s. Only private temporary directories are used.

use std::process::Command;

#[test]
fn plugin_list_needs_a_session_and_names_the_socket_it_tried() {
    let root = tempfile::tempdir().expect("a temporary directory");
    let socket = root.path().join("ipc.sock");
    for arguments in [&["plugin", "list"][..], &["plugin", "list", "--json"][..]] {
        let output = Command::new(env!("CARGO_BIN_EXE_gnoblinctl"))
            .args(arguments)
            .env("GNOBLIN_IPC_SOCKET", &socket)
            .env("XDG_CONFIG_HOME", root.path().join("config"))
            .env("HOME", root.path())
            .output()
            .expect("gnoblinctl runs");
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert_eq!(output.status.code(), Some(3), "{arguments:?}: {stdout}{stderr}");
        assert!(
            stdout.is_empty(),
            "{arguments:?} printed a list without a session: {stdout}"
        );
        assert!(
            format!("{stdout}{stderr}").contains(&socket.display().to_string()),
            "{arguments:?} names the socket it tried: {stdout}{stderr}"
        );
    }
}
