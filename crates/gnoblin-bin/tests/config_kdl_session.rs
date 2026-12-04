//! A real `gnoblin` session whose configuration is a `config.kdl` split over included files.
//!
//! The session is the shipped binary on a headless backend, started the way a login starts it (no path on the command line:
//! discovery finds the plugin in the config directory). The configuration is `config.kdl`, which only includes a drop-in directory.
//! What is proved: a setting written in an included file is in the document the session accepted; an edit saved over that file
//! (a temporary file renamed over it, as editors save) is applied while the session runs; a new file in the drop-in directory is
//! applied; and a file that no longer parses leaves the running configuration in force and says where the error is.

use std::ffi::OsString;
use std::fs;
use std::path::Path;

use gnoblinctl::SocketConnection;

mod support;
use support::native_plugin::*;

/// `gnoblinctl ARGS` against the session, through the real entry point: the exit code, standard output and standard error.
fn ctl(session: &Gnoblin, args: &[&str]) -> (u8, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = gnoblinctl::run(
        args.iter().map(OsString::from),
        SocketConnection::at(session.ipc()),
        &mut out,
        &mut err,
    );
    (
        code,
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    )
}

/// The document the session accepted last, as JSON.
fn accepted(session: &Gnoblin) -> serde_json::Value {
    let (code, out, err) = ctl(session, &["--json", "config", "get"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    serde_json::from_str(&out).expect("`config get` prints JSON")
}

/// Waits until the accepted document satisfies `check`.
#[track_caller]
fn wait_for_document(session: &Gnoblin, what: &str, check: impl Fn(&serde_json::Value) -> bool) {
    let deadline = std::time::Instant::now() + PATIENCE;
    loop {
        let current = accepted(session);
        if check(&current["document"]) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the session never accepted: {what}; it holds {current}"
        );
        std::thread::sleep(POLL);
    }
}

/// Saves `text` over `live` the way an editor does: a temporary file in the same directory, renamed over the target.
fn save_over(live: &Path, text: &str) {
    let part = live.with_extension("kdl.part");
    fs::write(&part, text).expect("the replacement is written");
    fs::rename(&part, live).expect("the replacement takes the name");
}

#[test]
fn a_session_started_from_a_split_config_kdl_applies_included_files_and_live_edits_of_them() {
    let home = Home::new();
    home.copy(&plugins().minimal, "config/gnoblin/plugin.so");
    home.write(
        "config/gnoblin/config.kdl",
        "// the settings are split over the files in conf.d\ninclude \"conf.d/*.kdl\"\n",
    );
    let cursor = home.write("config/gnoblin/conf.d/10-cursor.kdl", "cursor {\n    size 32\n}\n");
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]));
    session.wait_serving();

    // A setting from an included file is in the accepted document.
    wait_for_document(&session, "a cursor size of 32", |document| {
        document["cursor"]["size"] == 32
    });

    // An edit saved over the included file applies without a restart.
    save_over(&cursor, "cursor {\n    size 48\n}\n");
    wait_for_document(&session, "a cursor size of 48", |document| {
        document["cursor"]["size"] == 48
    });

    // A new file in the drop-in directory applies, and what the other files say stays.
    fs::write(
        cursor.with_file_name("20-keyring.kdl"),
        "keyring {\n    enabled #false\n}\n",
    )
    .expect("a new drop-in file");
    wait_for_document(&session, "the keyring section of the new file", |document| {
        document["keyring"]["enabled"] == false && document["cursor"]["size"] == 48
    });

    // A file that does not parse is refused with its place, and the running configuration stays.
    save_over(&cursor, "cursor {\n    size\n");
    let refused = {
        let deadline = std::time::Instant::now() + PATIENCE;
        loop {
            let (code, _, err) = ctl(&session, &["config", "reload"]);
            if code != 0 {
                break err;
            }
            assert!(std::time::Instant::now() < deadline, "the reload never named the error");
            std::thread::sleep(POLL);
        }
    };
    assert!(
        refused.contains("10-cursor.kdl:"),
        "the error names the file: {refused}"
    );
    assert_eq!(accepted(&session)["document"]["cursor"]["size"], 48);

    // Repairing the file applies it.
    save_over(&cursor, "cursor {\n    size 24\n}\n");
    wait_for_document(&session, "the repaired cursor size", |document| {
        document["cursor"]["size"] == 24
    });
}

#[test]
fn a_config_kdl_created_after_the_session_started_applies_and_deleting_it_takes_its_settings_back() {
    // No `config.kdl` when the session starts: the directory is watched anyway.
    let home = Home::new();
    home.copy(&plugins().minimal, "config/gnoblin/plugin.so");
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]));
    session.wait_serving();
    assert!(accepted(&session)["document"]["cursor"].is_null());

    // The file appears, split over an include like any other.
    let dir = session.home().config();
    fs::create_dir_all(dir.join("conf.d")).expect("the drop-in directory");
    fs::write(dir.join("conf.d/10-cursor.kdl"), "cursor {\n    size 36\n}\n").expect("the included file");
    fs::write(dir.join("config.kdl"), "include \"conf.d/*.kdl\"\n").expect("config.kdl");
    wait_for_document(&session, "a cursor size of 36", |document| {
        document["cursor"]["size"] == 36
    });

    // `config reload` is answered from the file from now on.
    let (code, out, err) = ctl(&session, &["config", "reload"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");

    // Deleting it takes its settings back, and creating it again applies it again.
    fs::remove_file(dir.join("config.kdl")).expect("delete config.kdl");
    wait_for_document(&session, "no cursor section", |document| document["cursor"].is_null());
    fs::write(dir.join("config.kdl"), "include \"conf.d/*.kdl\"\n").expect("config.kdl again");
    wait_for_document(&session, "a cursor size of 36 again", |document| {
        document["cursor"]["size"] == 36
    });
}
