//! Which plugins `gnoblin` starts, as processes.
//!
//! Every test runs the shipped binary in a private home: the config and data directories plugin lookup reads are the test's own,
//! so nothing of the machine's reaches it. A session runs from a bare prefix in its home (no bundled plugin installed) unless the
//! test installs the bundled ones. The plugins are the workspace's own `.so` examples (`plugins()`).
//!
//! | what is proved |
//! | -------------- |
//! | a block with no `path` runs the plugin of its name from the user's plugin directory, and `plugin list` says where it came from |
//! | an installed plugin (`$XDG_DATA_DIRS`) is found by its name; a user's plugin of the same name replaces it, and the log says so |
//! | a block whose plugin is installed nowhere is `missing`, with the places looked in, and the other plugins run |
//! | `--plugin PATH` loads after the plugins of `config.kdl`, with the name of its file |
//! | a `config.kdl` that cannot be read does not stop a plugin named on the command line |
//! | a prefix's bundled plugins all run from beside its core, and `name false` keeps one from starting |

mod support;
use support::Mapper;
use support::native_plugin::*;

/// Whether a window sits where the minimal plugin's cascade puts its `n`th (60 + 40n on both axes).
fn cascaded(window: &support::Window, n: u32) -> bool {
    let at = 60.0 + 40.0 * f64::from(n);
    (window.x - at).abs() < 0.5 && (window.y - at).abs() < 0.5
}

/// Waits for the session to serve and the plugin `name` to start, and returns the log line that says where it runs from.
#[track_caller]
fn started(session: &mut Gnoblin, name: &str) -> String {
    session.wait_serving();
    session
        .wait_log("the plugin says where it runs from", |line| {
            line.contains(&format!("the plugin {name} runs from "))
        })
        .text
}

/// Maps a window and waits for the minimal plugin to cascade it first.
#[track_caller]
fn minimal_places_a_window(session: &mut Gnoblin) -> Mapper {
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("first", "First");
    wait_for_window(session, "the minimal plugin places the window", "first", |window| {
        cascaded(window, 0)
    });
    mapper
}

/// Maps a window and waits for the tiler to fill the screen with it, less its 10 pixel gaps.
#[track_caller]
fn tiler_tiles_a_window(session: &mut Gnoblin) -> Mapper {
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("a", "A");
    let (width, height) = screen_size(&session.ipc());
    wait_for_window(session, "the tiler tiles the window", "a", |window| {
        (window.x - 10.0).abs() < 0.5
            && (window.y - 10.0).abs() < 0.5
            && (window.width - (width - 20.0)).abs() < 0.5
            && (window.height - (height - 20.0)).abs() < 0.5
    });
    mapper
}

#[test]
fn a_block_with_no_path_runs_the_plugin_of_its_name_from_the_users_plugin_directory() {
    let home = Home::new();
    let file = home.copy(&plugins().minimal, "config/gnoblin/plugins/libcascade.so");
    home.write("config/gnoblin/config.kdl", "cascade true\n");
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]));
    let line = started(&mut session, "cascade");
    assert!(line.contains(&file.display().to_string()), "{line}");
    session.wait_log("the guardian heard the host ready", |line| {
        line.contains("[guardian] configuration revision 0 accepted")
    });
    let _mapper = minimal_places_a_window(&mut session);

    let row = wait_plugin_state(&mut session, "cascade", "running");
    assert_eq!(row["source"], "user", "{row}");
    assert_eq!(row["path"], file.display().to_string(), "{row}");
    // The first load, not a reload: the generation the start line named, with no reload behind it. Generation numbers are the
    // process's (the std host's own context is generation 1), so a plugin's first is not 1.
    assert_eq!(row["generation"], generation_of(&line), "{row}");
    assert!(
        row["status"]
            .as_str()
            .is_some_and(|status| status.contains("0 reload(s) committed")),
        "{row}"
    );
    assert!(
        !session.log_text().contains("started plugin ("),
        "a plugin runs in the compositor's process and has no child:\n{}",
        session.log_text()
    );
}

#[test]
fn an_installed_plugin_is_found_by_its_name_and_a_users_plugin_of_that_name_replaces_it() {
    let home = Home::new();
    let installed = home.copy(&plugins().tiler, "share/gnoblin/plugins/libarrange.so");
    home.write("config/gnoblin/config.kdl", "arrange true\n");
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]));
    let line = started(&mut session, "arrange");
    assert!(line.contains(&installed.display().to_string()), "{line}");
    tiler_tiles_a_window(&mut session);
    assert_eq!(
        wait_plugin_state(&mut session, "arrange", "running")["source"],
        "installed"
    );
    drop(session);

    // The user's plugin directory is searched first: the same name there runs instead, and the log names the file it replaces.
    let home = Home::new();
    let installed = home.copy(&plugins().tiler, "share/gnoblin/plugins/libarrange.so");
    let user = home.copy(&plugins().minimal, "config/gnoblin/plugins/arrange.so");
    home.write("config/gnoblin/config.kdl", "arrange true\n");
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]));
    let line = started(&mut session, "arrange");
    assert!(line.contains(&user.display().to_string()), "{line}");
    let replaced = session.wait_log("the log says which file the user's replaces", |line| {
        line.contains(" replaces ")
    });
    assert!(
        replaced
            .text
            .contains(&format!("{} replaces {}", user.display(), installed.display())),
        "{}",
        replaced.text
    );
    minimal_places_a_window(&mut session);
    assert_eq!(wait_plugin_state(&mut session, "arrange", "running")["source"], "user");
}

#[test]
fn a_block_whose_plugin_is_installed_nowhere_is_missing_and_the_other_plugins_run() {
    let home = Home::new();
    home.write("config/gnoblin/config.kdl", "nowhere true\n");
    let plugin = home.copy(&plugins().minimal, "elsewhere/libminimal.so");
    let user_dir = home.user_plugins();
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_plugin(&plugin));
    started(&mut session, "minimal");
    minimal_places_a_window(&mut session);

    let row = wait_plugin_state(&mut session, "nowhere", "missing");
    let error = row["error"].as_str().expect("a missing plugin says why");
    assert!(
        error.starts_with("the plugin nowhere is not installed: no libnowhere.so or nowhere.so in "),
        "{error}"
    );
    assert!(
        error.contains(&user_dir.display().to_string()),
        "the places looked in are listed: {error}"
    );
    assert!(
        error.ends_with("give its block a `path`, or turn it off with `nowhere false`"),
        "{error}"
    );
    assert_eq!(row["generation"], 0, "{row}");
    assert_eq!(plugin_row(&session, "minimal").expect("minimal")["state"], "running");
}

#[test]
fn a_plugin_named_on_the_command_line_loads_after_the_plugins_of_config_kdl() {
    let home = Home::new();
    let tiler = home.copy(&plugins().tiler, "elsewhere/libtiler.so");
    home.write(
        "config/gnoblin/config.kdl",
        &format!("tiler {{\n    path \"{}\"\n}}\n", tiler.display()),
    );
    let minimal = home.copy(&plugins().minimal, "elsewhere/libminimal.so");
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_plugin(&minimal));
    started(&mut session, "minimal");
    let log = session.log_text();
    let tiler_at = log
        .find("the plugin tiler runs from ")
        .unwrap_or_else(|| panic!("the tiler runs:\n{log}"));
    let minimal_at = log.find("the plugin minimal runs from ").expect("minimal runs");
    assert!(tiler_at < minimal_at, "config.kdl's plugins load first:\n{log}");

    let rows: Vec<(String, String)> = plugin_rows(&session)
        .iter()
        .filter(|row| row["state"] == "running")
        .map(|row| {
            (
                row["name"].as_str().unwrap_or_default().to_owned(),
                row["source"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("tiler".to_owned(), "path".to_owned()),
            ("minimal".to_owned(), "path".to_owned())
        ]
    );
}

#[test]
fn a_config_kdl_that_cannot_be_read_does_not_stop_a_plugin_named_on_the_command_line() {
    let home = Home::new();
    home.write("config/gnoblin/config.kdl", "overview {\n");
    let plugin = home.copy(&plugins().minimal, "elsewhere/libminimal.so");
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_plugin(&plugin));
    started(&mut session, "minimal");
    minimal_places_a_window(&mut session);
}

#[test]
fn a_prefixs_bundled_plugins_all_run_from_beside_its_core_and_one_switched_off_does_not_start() {
    let prefix = Prefix::new();
    let bundled = prefix.install_bundled();
    let home = Home::new();
    home.write("config/gnoblin/config.kdl", "launcher false\n");
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    session.wait_log("the last bundled plugin runs", |line| {
        line.contains("the plugin media-keys runs from ")
    });
    // The load order of `PluginSet`: the bundled plugins without a section in bundled order, then the ones with a section in
    // the order written, so `launcher` (its section is `launcher false`) comes last.
    let mut order: Vec<&str> = gnoblin_kdl::BUNDLED
        .iter()
        .copied()
        .filter(|name| *name != "launcher")
        .collect();
    order.push("launcher");
    let rows = plugin_rows(&session);
    let names: Vec<&str> = rows.iter().filter_map(|row| row["name"].as_str()).collect();
    assert_eq!(names, order, "every bundled plugin, in load order");
    for row in &rows {
        if row["name"] == "launcher" {
            assert_eq!(row["state"], "disabled", "{row}");
            assert_eq!(row["generation"], 0, "{row}");
            continue;
        }
        let at = gnoblin_kdl::BUNDLED
            .iter()
            .position(|name| row["name"] == *name)
            .expect("a bundled name");
        assert_eq!(row["state"], "running", "{row}");
        assert_eq!(row["source"], "bundled", "{row}");
        assert_eq!(row["path"], bundled[at].display().to_string(), "{row}");
    }
    assert!(
        !session.log_text().contains("the plugin launcher runs from"),
        "{}",
        session.log_text()
    );
}

// ---- a copy of the binary that a forked child still holds open ------------------------------------------------------------------

/// A copy that something still holds open for writing is refused by the kernel as "Text file busy" until it lets go. That is what a
/// binary copied into a prefix looks like to the thread that runs it when another thread has just forked: the child holds the copy's
/// descriptor until it execs. The copy here is held by a thread that lets go after a while, so the wait is forced and not hoped for.
#[test]
fn a_copy_that_is_held_open_for_writing_runs_once_it_is_released() {
    use std::os::unix::fs::PermissionsExt as _;
    use std::time::{Duration, Instant};

    const HELD_FOR: Duration = Duration::from_millis(150);

    let home = Home::new();
    let script = home.write("bin/copied", "#!/bin/sh\nexit 0\n");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("the copy's mode");
    let writer = std::fs::OpenOptions::new()
        .append(true)
        .open(&script)
        .expect("a write descriptor on the copy");
    // Whether this kernel refuses at all: one that does not has nothing to wait for, and the test then only runs the copy.
    let refused = match std::process::Command::new(&script).spawn() {
        Ok(mut child) => {
            child.wait().expect("the probe ends");
            false
        }
        Err(error) => error.kind() == std::io::ErrorKind::ExecutableFileBusy,
    };
    let released = Instant::now() + HELD_FOR;
    let holder = std::thread::spawn(move || {
        std::thread::sleep(HELD_FOR);
        drop(writer);
    });

    let status = std::process::Command::new(&script)
        .spawn_copy()
        .expect("the copy starts once it is released")
        .wait()
        .expect("the copy ends");
    assert!(status.success(), "the copy ran: {status}");
    if refused {
        assert!(
            Instant::now() >= released,
            "the copy was refused while it was held and started only after it was released"
        );
    }
    holder.join().expect("the holder");
}
