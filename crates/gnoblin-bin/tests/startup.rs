//! Which shell `gnoblin` starts, as processes.
//!
//! Every test runs the shipped binary in a private home: the config, data and system-data directories discovery reads are
//! the test's own, so nothing of the machine's reaches it. The tiers themselves are `gnoblin-shell-discovery`'s tests; what is
//! proved here is what the launcher does with the answer: it names the failure and starts nothing, or it lists what it sees.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The binary under test, built by cargo for this test.
const BIN: &str = env!("CARGO_BIN_EXE_gnoblin");

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// A private home: the directories discovery reads, empty.
///
/// ```text
/// <root>/config  $XDG_CONFIG_HOME
/// <root>/data    $XDG_DATA_HOME
/// <root>/share   $XDG_DATA_DIRS
/// <root>/home    $HOME
/// ```
struct Home {
    directory: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        // Canonical, so the paths a test expects are the paths the launcher prints.
        let directory = tempfile::Builder::new()
            .prefix("gnoblin-home-")
            .tempdir_in(std::fs::canonicalize(std::env::temp_dir()).expect("the temporary directory resolves"))
            .expect("a temporary directory");
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).expect("the directory mode");
        for name in ["config", "data", "share", "home"] {
            std::fs::create_dir(directory.path().join(name)).expect("a session directory");
        }
        Self { directory }
    }

    fn root(&self) -> &Path {
        self.directory.path()
    }

    /// `$XDG_CONFIG_HOME/gnoblin`.
    fn config(&self) -> PathBuf {
        self.root().join("config/gnoblin")
    }

    /// `$XDG_DATA_HOME/gnoblin/shells`.
    fn user_shells(&self) -> PathBuf {
        self.root().join("data/gnoblin/shells")
    }

    /// Writes `text` to `relative` under the root, making the directories, and returns the path.
    fn write(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.root().join(relative);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("the directories");
        std::fs::write(&path, text).expect("the file");
        path
    }

    /// A `gnoblin` command for this home: the places it looks in are the home's, the backend is headless however the
    /// machine is set up, and nothing of the developer's shell choice reaches it.
    fn command(&self) -> Command {
        let root = self.root();
        let mut command = Command::new(BIN);
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("XDG_RUNTIME_DIR", root)
            .env("XDG_STATE_HOME", root.join("state"))
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_DATA_DIRS", root.join("share"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("HOME", root.join("home"))
            .env("GNOBLIN_IPC_SOCKET", root.join("ipc.sock"))
            .env("GNOBLIN_BACKEND", "headless");
        command
    }
}

#[test]
fn with_no_shell_anywhere_gnoblin_says_where_it_looked_and_starts_no_compositor() {
    let home = Home::new();
    let output = home.command().output().expect("the binary runs");
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert_eq!(stdout(&output), "", "the failure is on standard error");
    let message = stderr(&output);
    assert!(
        message.starts_with("gnoblin: no shell found.\n\nLooked in this order:\n"),
        "{message}"
    );
    assert!(
        message.contains(&home.config().join("config.toml").display().to_string()),
        "{message}"
    );
    assert!(
        message.contains("Run a shell directly:     gnoblin ./myshell"),
        "{message}"
    );
    // Nothing was started: no socket, no Wayland display.
    for name in ["ipc.sock", gnoblin_wayland::DEFAULT_SOCKET_NAME] {
        assert!(
            !home.root().join(name).exists(),
            "`{name}` exists, so a compositor started"
        );
    }
}

#[test]
fn a_bare_word_that_is_not_a_file_asks_whether_a_name_was_meant() {
    let home = Home::new();
    let output = home.command().arg("tiler").output().expect("the binary runs");
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr(&output).trim_end(),
        "gnoblin: tiler: no such file (from the command line).\nDid you mean --shell tiler?    (a path needs a `/`, as in ./tiler)"
    );
}

#[test]
fn a_name_that_is_not_installed_says_so_and_starts_nothing() {
    let home = Home::new();
    let output = home
        .command()
        .args(["--shell", "tiler"])
        .output()
        .expect("the binary runs");
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(stderr(&output).contains("tiler"), "{}", stderr(&output));
    assert!(!home.root().join("ipc.sock").exists(), "no compositor was started");
}

#[test]
fn the_list_shows_an_installed_shell_and_marks_the_one_that_would_run() {
    let home = Home::new();
    let shell = home.write("data/gnoblin/shells/tiler.so", "#!/bin/sh\n");
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).expect("executable");
    home.write("config/gnoblin/config.toml", "[shell]\ndefault = \"tiler\"\n");
    let output = home.command().arg("--list-shells").output().expect("the binary runs");
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let table = stdout(&output);
    let row = table
        .lines()
        .find(|line| line.starts_with("tiler"))
        .unwrap_or_else(|| panic!("the shell is listed:\n{table}"));
    assert!(
        row.contains(&home.user_shells().join("tiler.so").display().to_string()),
        "{row}"
    );
    assert!(row.contains("yes"), "the default is marked: {row}");
    assert!(!home.root().join("ipc.sock").exists(), "listing starts no compositor");
}
