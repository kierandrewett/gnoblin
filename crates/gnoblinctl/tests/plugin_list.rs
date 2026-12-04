//! `gnoblinctl plugin list` and `gnoblinctl plugin call` from the real binary, without a session.
//!
//! The list is what the session's plugin host reports (`plugin.list`), and a call runs in that host (`plugin.call`), so both
//! commands need a session: with none they exit 3 naming the socket they tried, and read nothing from the disk instead. What a
//! running session lists and answers is `gnoblin-bin/tests/modular/bundled_plugins.rs`'s. Only private temporary directories are
//! used.

use std::process::Command;

#[test]
fn plugin_list_and_plugin_call_need_a_session_and_name_the_socket_they_tried() {
    let root = tempfile::tempdir().expect("a temporary directory");
    let socket = root.path().join("ipc.sock");
    for arguments in [
        &["plugin", "list"][..],
        &["plugin", "list", "--json"][..],
        &["plugin", "call", "osd::show", "Volume 40%"][..],
        &["plugin", "call", "osd::show", "--json"][..],
    ] {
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
