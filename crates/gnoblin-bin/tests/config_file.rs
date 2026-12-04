//! `gnoblin --config FILE`: a session whose configuration is a file of its own, in place of `$XDG_CONFIG_HOME/gnoblin/config.kdl`.
//!
//! The session is the shipped binary on a headless backend, started as the guardian in a private home. What is proved:
//!
//! - the plugins the file's blocks name run, and the ones of `$XDG_CONFIG_HOME`'s `config.kdl` do not;
//! - a relative FILE is the working directory's, and its `include`s are found beside it, wherever the session was started;
//! - an edit of FILE applies live (a plugin switched off, a setting added), and an edit of `config.kdl` does not;
//! - the session reports FILE over its IPC, so `gnoblinctl config validate` with no file checks FILE and `config reload` reads it;
//! - a FILE that is not there yet is a session with no configuration yet, and writing it applies it;
//! - the plugin set follows every file FILE includes: an edit of an included file, and a new file an include's glob matches,
//!   enable and disable plugins live, as an edit of FILE does.

use std::fs;
use std::time::{Duration, Instant};

mod support;
use support::native_plugin::*;

/// The document the session accepted last, as JSON.
fn accepted(session: &Gnoblin) -> serde_json::Value {
    let (code, out, err) = ctl(session, &["--json", "config", "get"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    serde_json::from_str(&out).expect("`config get` prints JSON")
}

/// Waits until the accepted document satisfies `check`.
#[track_caller]
fn wait_for_document(session: &Gnoblin, what: &str, check: impl Fn(&serde_json::Value) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let current = accepted(session);
        if check(&current["document"]) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the session never accepted: {what}; it holds {current}"
        );
        std::thread::sleep(POLL);
    }
}

#[test]
fn a_session_started_with_a_config_file_runs_its_plugins_and_applies_its_edits_and_not_config_kdls() {
    let home = Home::new();
    let minimal = home.copy(&plugins().minimal, "elsewhere/libminimal.so");
    let tiler = home.copy(&plugins().tiler, "elsewhere/libtiler.so");
    // `$XDG_CONFIG_HOME`'s config.kdl names the tiler and a cursor size: neither is this session's.
    let xdg = home.write(
        "config/gnoblin/config.kdl",
        &format!("{}cursor {{\n    size 20\n}}\n", plugin_block("tiler", &tiler, false)),
    );
    let dev = home.write(
        "project/dev.kdl",
        &format!(
            "{}cursor {{\n    size 40\n}}\n",
            plugin_block("minimal", &minimal, false)
        ),
    );
    // FILE is relative to the working directory.
    let project = dev.parent().expect("the project directory").to_path_buf();
    let launch = Launch::guardian(&["--config", "dev.kdl"]).with_current_dir(&project);
    let mut session = Gnoblin::launch(home, launch);
    session.wait_serving();
    wait_plugin_state(&mut session, "minimal", "running");
    assert_eq!(
        plugin_row(&session, "tiler"),
        None,
        "config.kdl's plugin is not this session's"
    );
    wait_for_document(&session, "FILE's cursor size", |document| {
        document["cursor"]["size"] == 40
    });

    // The session says which file it reads: `config validate` with no file checks FILE, with its plugin set.
    let (code, out, err) = ctl(&session, &["--json", "config", "validate"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    let validated: serde_json::Value = serde_json::from_str(&out).expect("`config validate --json` prints JSON");
    assert_eq!(validated["file"], dev.display().to_string(), "{validated}");
    assert!(
        validated["plugins"].as_array().is_some_and(|plugins| plugins
            .iter()
            .any(|plugin| plugin["name"] == "minimal" && plugin["configured"] == true)),
        "{validated}"
    );

    // An edit of config.kdl is not this session's: give its watchers time to see it, then edit FILE.
    fs::write(
        &xdg,
        format!("{}cursor {{\n    size 24\n}}\n", plugin_block("arrange", &tiler, false)),
    )
    .expect("an edit of config.kdl");
    std::thread::sleep(Duration::from_millis(1500));
    save_over(
        &dev,
        "minimal false\ncursor {\n    size 40\n}\nkeyring {\n    enabled #false\n}\n",
    );
    wait_plugin_state(&mut session, "minimal", "disabled");
    wait_for_document(&session, "FILE's new keyring section", |document| {
        document["keyring"]["enabled"] == false
    });
    assert_eq!(
        plugin_row(&session, "arrange"),
        None,
        "config.kdl's edit loaded nothing"
    );
    assert_eq!(
        accepted(&session)["document"]["cursor"]["size"],
        40,
        "config.kdl's cursor size never applied"
    );

    // `config reload` reads FILE.
    let (code, out, err) = ctl(&session, &["config", "reload"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    let document = &accepted(&session)["document"];
    assert_eq!(document["cursor"]["size"], 40, "{document}");
    assert_eq!(document["keyring"]["enabled"], false, "{document}");
}

#[test]
fn the_includes_of_a_config_file_are_found_beside_it() {
    let home = Home::new();
    let minimal = home.copy(&plugins().minimal, "elsewhere/libminimal.so");
    home.write(
        "project/conf.d/10-plugins.kdl",
        &plugin_block("minimal", &minimal, false),
    );
    home.write("project/conf.d/20-cursor.kdl", "cursor {\n    size 36\n}\n");
    let dev = home.write("project/dev.kdl", "include \"conf.d/*.kdl\"\n");
    // An absolute FILE, and a working directory that is not FILE's: the includes are FILE's directory's.
    let dev = dev.to_str().expect("a UTF-8 path").to_owned();
    let launch = Launch::guardian(&["--config", &dev]).with_current_dir(home.root());
    let mut session = Gnoblin::launch(home, launch);
    session.wait_serving();
    wait_plugin_state(&mut session, "minimal", "running");
    wait_for_document(&session, "the included cursor size", |document| {
        document["cursor"]["size"] == 36
    });
}

#[test]
fn a_config_file_that_is_not_there_yet_applies_when_it_is_written() {
    let home = Home::new();
    let minimal = home.copy(&plugins().minimal, "elsewhere/libminimal.so");
    fs::create_dir_all(home.root().join("project")).expect("the project directory");
    let dev = home.root().join("project/dev.kdl");
    let path = dev.to_str().expect("a UTF-8 path").to_owned();
    let mut session = Gnoblin::launch(home, Launch::guardian(&["--config", &path]));
    session.wait_serving();
    assert!(accepted(&session)["document"]["cursor"].is_null());

    fs::write(
        &dev,
        format!(
            "{}cursor {{\n    size 30\n}}\n",
            plugin_block("minimal", &minimal, false)
        ),
    )
    .expect("FILE, written while the session runs");
    wait_plugin_state(&mut session, "minimal", "running");
    wait_for_document(&session, "the new file's cursor size", |document| {
        document["cursor"]["size"] == 30
    });
}

/// The dev loop's `dev.kdl` includes the user's `config.kdl` and a drop-in directory: a block written in either loads its plugin live,
/// though FILE itself is never saved.
#[test]
fn a_plugin_enabled_in_an_included_file_loads_live() {
    let home = Home::new();
    let minimal = home.copy(&plugins().minimal, "elsewhere/libminimal.so");
    let tiler = home.copy(&plugins().tiler, "elsewhere/libtiler.so");
    let user = home.write("config/gnoblin/config.kdl", "cursor {\n    size 20\n}\n");
    fs::create_dir_all(home.root().join("project/conf.d")).expect("the drop-in directory");
    let drop_in = home.root().join("project/conf.d/20-tiler.kdl");
    let dev = home.write(
        "project/dev.kdl",
        &format!("include \"{}\"\ninclude \"conf.d/*.kdl\"\n", user.display()),
    );
    let path = dev.to_str().expect("a UTF-8 path").to_owned();
    let mut session = Gnoblin::launch(home, Launch::guardian(&["--config", &path]));
    session.wait_serving();
    wait_for_document(&session, "the included cursor size", |document| {
        document["cursor"]["size"] == 20
    });
    assert_eq!(plugin_row(&session, "minimal"), None, "no block names minimal yet");

    // An edit of the included config.kdl.
    save_over(
        &user,
        &format!(
            "{}cursor {{\n    size 20\n}}\n",
            plugin_block("minimal", &minimal, false)
        ),
    );
    wait_plugin_state(&mut session, "minimal", "running");

    // A new file the glob matches.
    fs::write(&drop_in, plugin_block("tiler", &tiler, false)).expect("a new drop-in file");
    wait_plugin_state(&mut session, "tiler", "running");

    // Switched off in the included file, and the drop-in removed. The compositor applies the same edit (a new cursor size).
    save_over(&user, "minimal false\ncursor {\n    size 22\n}\n");
    wait_plugin_state(&mut session, "minimal", "disabled");
    wait_for_document(&session, "the included file's new cursor size", |document| {
        document["cursor"]["size"] == 22
    });
    fs::remove_file(&drop_in).expect("the drop-in file is removed");
    let deadline = Instant::now() + PATIENCE;
    while plugin_row(&session, "tiler").is_some() {
        assert!(Instant::now() < deadline, "the removed drop-in's plugin still runs");
        std::thread::sleep(POLL);
    }
}
