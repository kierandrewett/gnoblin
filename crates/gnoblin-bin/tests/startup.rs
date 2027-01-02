//! Which plugins `gnoblin` starts, as processes.
//!
//! Every test runs the shipped binary in a private home: the config and data directories plugin lookup reads are the test's own,
//! so nothing of the machine's reaches it. A session runs from a bare prefix in its home (no bundled plugin installed) unless the
//! test installs the bundled ones. The plugins are the workspace's own `.so` examples (`plugins()`).
//!
//! | what is proved |
//! | -------------- |
//! | a block with no `path` runs the plugin of its name from the user's plugin directory, and `plugin list` says where it came from |
//! | a plugin linked into the user's plugin directory runs only while `config.kdl` turns it on (`name true`), live both ways |
//! | `libmy_plugin.so` is the plugin `my-plugin`: `lib`, the extension and `_` for `-` are the file's, not the name's |
//! | an installed plugin (`$XDG_DATA_DIRS`) is found by its name; a user's plugin of the same name replaces it, and the log says so |
//! | a block whose plugin is installed nowhere is `missing`, with the places looked in, and the other plugins run |
//! | the plugins of `config.kdl`'s blocks load in the order the blocks are written |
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
    // Every file name the plugin could have, the programs' too, in the order they are tried.
    assert!(
        error.starts_with(
            "the plugin nowhere is not installed: no libnowhere.so or nowhere.so or nowhere.py or nowhere.js or nowhere.mjs or \
             nowhere.ts or nowhere.mts or nowhere in "
        ),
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
fn the_plugins_of_the_blocks_load_in_the_order_the_blocks_are_written() {
    let home = Home::new();
    let tiler = home.copy(&plugins().tiler, "elsewhere/libtiler.so");
    let minimal = home.copy(&plugins().minimal, "elsewhere/libminimal.so");
    home.write(
        "config/gnoblin/config.kdl",
        &format!("{}{}", plugin_block("tiler", &tiler), plugin_block("minimal", &minimal)),
    );
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]));
    started(&mut session, "minimal");
    let log = session.log_text();
    let tiler_at = log
        .find("the plugin tiler runs from ")
        .unwrap_or_else(|| panic!("the tiler runs:\n{log}"));
    let minimal_at = log.find("the plugin minimal runs from ").expect("minimal runs");
    assert!(tiler_at < minimal_at, "the first block's plugin loads first:\n{log}");

    // The host logs each plugin's start line as it starts the plugin and publishes the rows once the whole set has started, so the
    // rows are read after they show the plugins, not after the last start line.
    wait_plugin_state(&mut session, "tiler", "running");
    wait_plugin_state(&mut session, "minimal", "running");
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

/// Links `plugin` into the home's user plugin directory as `file`, as a developer links a build there, and returns the link.
fn link_into_the_plugin_folder(home: &Home, plugin: &std::path::Path, file: &str) -> std::path::PathBuf {
    std::fs::create_dir_all(home.user_plugins()).expect("the plugin folder");
    let link = home.user_plugins().join(file);
    std::os::unix::fs::symlink(plugin, &link).expect("the link into the plugin folder");
    link
}

#[test]
fn a_plugin_in_the_users_folder_runs_only_while_config_kdl_turns_it_on() {
    let home = Home::new();
    let link = link_into_the_plugin_folder(&home, &plugins().minimal, "libcascade.so");
    let config = home.write("config/gnoblin/config.kdl", "// nothing is turned on yet\n");
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]));
    session.wait_serving();
    session.wait_log("the guardian heard the host ready", |line| {
        line.contains("[guardian] configuration revision 0 accepted")
    });
    // In the folder with no line in config.kdl: not loaded, not even listed.
    assert_eq!(plugin_row(&session, "cascade"), None);
    assert!(
        !session.log_text().contains("the plugin cascade runs from "),
        "{}",
        session.log_text()
    );

    // `cascade true` saved while the session runs loads it, from the folder, through the link.
    std::fs::write(&config, "cascade true\n").expect("turn it on");
    let row = wait_plugin_state(&mut session, "cascade", "running");
    assert_eq!(row["source"], "user", "{row}");
    assert_eq!(row["path"], link.display().to_string(), "{row}");
    let _mapper = minimal_places_a_window(&mut session);

    // `cascade false` retires it.
    std::fs::write(&config, "cascade false\n").expect("turn it off");
    wait_plugin_state(&mut session, "cascade", "disabled");
    session.wait_log("the plugin says it is disabled", |line| {
        line.contains("the plugin cascade is disabled")
    });
}

#[test]
fn a_lib_file_with_underscores_is_the_plugin_of_its_name_with_dashes() {
    let home = Home::new();
    let link = link_into_the_plugin_folder(&home, &plugins().minimal, "libmy_plugin.so");
    home.write("config/gnoblin/config.kdl", "my-plugin true\n");
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]));
    let line = started(&mut session, "my-plugin");
    assert!(line.contains(&link.display().to_string()), "{line}");
    let row = wait_plugin_state(&mut session, "my-plugin", "running");
    assert_eq!(row["source"], "user", "{row}");
    assert_eq!(row["path"], link.display().to_string(), "{row}");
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
    // The host publishes the rows once the whole set has started, a moment after the last start line.
    wait_plugin_state(&mut session, "media-keys", "running");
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
        // `launcher false`, and an opt-in bundled plugin (the visual bell) with no section, do not start.
        if row["name"] == "launcher" || gnoblin_kdl::OPT_IN.contains(&row["name"].as_str().unwrap_or("")) {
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
