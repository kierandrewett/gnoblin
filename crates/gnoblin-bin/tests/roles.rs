//! The shipped binary: its flags, its exit codes and its refusals.
//!
//! These tests run `gnoblin` itself, so what they check is the process a supervisor
//! starts: the exit code it sees, the standard error it logs and the flags `--help`
//! promises. A role this build does not serve is the case that matters most — a supervisor
//! that mistook the refusal for a crash would restart a process that can never do the work.
//!
//! The roles that do run are `tests/guardian.rs`'s: a session is processes, so it is tested
//! as processes rather than as a function call.

use std::os::unix::fs::PermissionsExt as _;
use std::process::{Command, Output};

use tempfile::TempDir;

/// The binary under test, built by cargo for this test.
const BIN: &str = env!("CARGO_BIN_EXE_gnoblin");

/// Runs `gnoblin` with `arguments`.
fn gnoblin(arguments: &[&str]) -> Output {
    Command::new(BIN).args(arguments).output().expect("the binary runs")
}

/// The exit code, which a supervisor reads before anything else.
fn code(output: &Output) -> i32 {
    output.status.code().unwrap_or(-1)
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A directory that is private, as `$XDG_RUNTIME_DIR` is.
fn private_directory() -> TempDir {
    let directory = tempfile::tempdir().expect("a temporary directory");
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).expect("the directory mode");
    directory
}

#[test]
fn an_unknown_role_is_a_command_line_error() {
    let output = gnoblin(&["--role", "daemon"]);
    assert_eq!(code(&output), 2, "a bad command line is exit 2");
    let message = stderr(&output);
    for role in ["guardian", "compositor", "services", "check"] {
        assert!(message.contains(role), "the refusal lists `{role}`: {message}");
    }
    for gone in ["runtime", "shell", "plugin"] {
        assert!(
            !message.contains(&format!("[possible values: {gone}")) && !message.contains(&format!(", {gone}")),
            "no plugin runs in a role of its own: {message}"
        );
    }
}

#[test]
fn the_help_documents_only_the_flags_this_build_has() {
    let output = gnoblin(&["--help"]);
    assert_eq!(code(&output), 0, "help is not an error");
    let help = stdout(&output);
    assert!(help.contains("--config <FILE>"), "{help}");

    // Every long flag the help shows is one this build documents. A flag that appeared
    // here without a role reading it would be a promise the binary does not keep. `--role` and
    // `--check-plugin` are the session's own, for its children, and are not shown.
    let mut flags: Vec<&str> = help
        .split(|character: char| character.is_whitespace() || character == ',')
        .filter(|token| token.starts_with("--"))
        .map(|token| token.trim_end_matches(|character: char| !character.is_ascii_alphanumeric()))
        .collect();
    flags.sort_unstable();
    flags.dedup();
    assert_eq!(flags, ["--config", "--help", "--version"], "{help}");
    // The help says where the plugins come from: config.kdl (or the --config file), the bundled set it can switch off, the
    // blocks, and `gnoblinctl plugin list` for what runs.
    for text in [
        "bundled plugin",
        "config.kdl",
        "`window-menu false`",
        "$XDG_CONFIG_HOME/gnoblin/plugins/",
        "gnoblinctl plugin list",
    ] {
        assert!(help.contains(text), "the help documents `{text}`:\n{help}");
    }
    for gone in [
        "shell",
        "built-in desktop",
        "GNOBLIN_PLUGIN",
        "--plugin",
        "--watch",
        "--role",
        "--check-plugin",
        "--isolate",
        "--list-plugins",
    ] {
        assert!(!help.contains(gone), "the help no longer mentions `{gone}`:\n{help}");
    }
}

#[test]
fn a_positional_path_and_the_removed_flags_are_usage_errors() {
    for arguments in [
        &["./x.so"][..],
        &["--plugin", "./x.so"][..],
        &["--plugin", "./x.so", "--watch"][..],
        &["--watch"][..],
        &["--role", "compositor", "--plugin", "./x.so"][..],
        &["--role", "check", "--plugin", "./x.so"][..],
        &["--config"][..],
        &["--config", "a.kdl", "b.kdl"][..],
        &["--isolate"][..],
        &["--list-plugins"][..],
        &["--role", "shell"][..],
        &["--role", "plugin"][..],
    ] {
        let output = gnoblin(arguments);
        assert_eq!(code(&output), 2, "{arguments:?}: {}", stderr(&output));
        assert!(
            stderr(&output).starts_with("error: "),
            "{arguments:?}: {}",
            stderr(&output)
        );
    }
}

#[test]
fn the_session_flags_are_refused_by_the_roles_they_do_not_belong_to() {
    for arguments in [
        &["--role", "services", "--config", "dev.kdl"][..],
        &["--role", "compositor", "--config", "dev.kdl"][..],
        &["--role", "check"][..],
        &["--role", "services", "--check-plugin", "./x.so"][..],
        &["--check-plugin", "./x.so"][..],
    ] {
        let output = gnoblin(arguments);
        assert_eq!(code(&output), 2, "{arguments:?}: {}", stderr(&output));
        assert!(
            stderr(&output).starts_with("gnoblin: "),
            "{arguments:?}: {}",
            stderr(&output)
        );
    }
}

#[test]
fn a_check_plugin_that_is_not_a_file_is_refused_before_the_check_runs() {
    let output = gnoblin(&["--role", "check", "--check-plugin", "/nonexistent/libplugin.so"]);
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    assert!(
        stderr(&output).contains("cannot find the plugin module `/nonexistent/libplugin.so`"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_config_file_is_accepted_and_one_that_is_not_there_is_no_usage_error() {
    // A file not written yet is a session with no configuration yet, as a missing config.kdl is: the start goes on until it
    // needs the runtime directory, which this one has not got.
    let directory = private_directory();
    let output = Command::new(BIN)
        .args(["--config", "not-written-yet.kdl"])
        .current_dir(directory.path())
        .env("XDG_RUNTIME_DIR", "")
        .env("GNOBLIN_IPC_SOCKET", "")
        .env("XDG_STATE_HOME", directory.path())
        .output()
        .expect("the binary runs");
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    assert!(stderr(&output).contains("GNOBLIN_IPC_SOCKET"), "{}", stderr(&output));
}

#[test]
fn the_version_is_the_full_gnoblin_version() {
    let output = gnoblin(&["--version"]);
    assert_eq!(code(&output), 0);
    let line = stdout(&output);
    let version = gnoblin_compositor::version().to_string();
    assert!(line.contains(&version), "the IPC version {version}: {line}");
    assert_eq!(version.split('.').count(), 3, "the version is a full triple");
    assert!(
        line.contains(env!("CARGO_PKG_VERSION")),
        "the build it came from: {line}"
    );
    assert!(line.starts_with("gnoblin "), "{line}");
}

#[test]
fn the_compositor_reports_a_refused_start() {
    // A socket in a directory another account can enter is refused before anything
    // binds, so the process exits instead of running a session nobody should reach.
    let directory = private_directory();
    let shared = directory.path().join("shared");
    std::fs::create_dir(&shared).expect("the directory");
    std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o755)).expect("the mode");
    let socket = shared.join("ipc.sock");

    let output = Command::new(BIN)
        .args(["--role", "compositor"])
        .env("GNOBLIN_IPC_SOCKET", &socket)
        .env("XDG_RUNTIME_DIR", directory.path())
        .env("XDG_STATE_HOME", directory.path())
        .output()
        .expect("the binary runs");
    assert_eq!(code(&output), 1, "a refused start is exit 1: {}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("compositor"), "{message}");
    assert!(message.contains("0700"), "the refusal says why: {message}");
    assert!(!socket.exists(), "nothing was bound");
}

#[test]
fn a_start_that_cannot_resolve_a_socket_names_both_variables() {
    let directory = private_directory();
    let output = Command::new(BIN)
        .args(["--role", "compositor"])
        .env("GNOBLIN_IPC_SOCKET", "")
        .env("XDG_RUNTIME_DIR", "")
        .env("HOME", directory.path())
        .output()
        .expect("the binary runs");
    // With neither variable naming a path there is nothing to serve, and the process
    // exits instead of choosing one.
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("GNOBLIN_IPC_SOCKET"), "{message}");
    assert!(message.contains("XDG_RUNTIME_DIR"), "{message}");
}

#[test]
fn an_inherited_journal_stream_that_is_not_stderr_leaves_the_console_on_stderr() {
    // systemd's JOURNAL_STREAM names the journal stream a service's stderr was connected to, and a child whose stderr
    // was redirected still inherits it (a CI runner or a test harness started as a service). It describes stderr only
    // when its device and inode are stderr's, so a refusal here is printed as ordinary lines a reader of stderr sees,
    // not sent to the journal and not in the journal's `<N>` stream format.
    let directory = private_directory();
    let output = Command::new(BIN)
        .args(["--role", "compositor"])
        .env("GNOBLIN_IPC_SOCKET", "")
        .env("XDG_RUNTIME_DIR", "")
        .env("HOME", directory.path())
        .env("JOURNAL_STREAM", "1:1")
        .env_remove("GNOBLIN_LOG_FORMAT")
        .output()
        .expect("the binary runs");
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(
        message.contains("GNOBLIN_IPC_SOCKET"),
        "the refusal reaches stderr: {message:?}"
    );
    assert!(
        message.lines().all(|line| !line.starts_with('<')),
        "stderr is not the journal stream, so no line carries a `<N>` priority prefix: {message:?}"
    );
}
