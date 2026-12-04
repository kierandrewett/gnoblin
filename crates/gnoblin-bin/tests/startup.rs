//! Which plugin `gnoblin` starts, as processes (examples 13 to 16).
//!
//! Every test runs the shipped binary in a private home: the config, data and system-data directories discovery reads are
//! the test's own, so nothing of the machine's reaches it. The plugins are the workspace's own `.so` examples (`plugins()`).
//!
//! | example | what is proved |
//! | ------- | -------------- |
//! | 13 | `gnoblin` with no arguments finds `plugin.so` in the config directory (tier 3), runs it, and the log names the tier |
//! | 14 | a launcher file in `$XDG_DATA_DIRS` is run by name (`--plugin NAME`), its `module` key relative to the core's library directory; `--list-plugins` prints its row |
//! | 15 | two equal candidates are an error with the candidate list and the tiers, a plugin named `default` wins, a `config.kdl` does not choose a plugin, and the table is in tier order |
//! | 16 | nothing installed: the built-in desktop beside the core runs; with no built-in desktop either, exit 1 with where it looked, and no compositor was started |
//!
//! The built-in desktop and `--isolate` are here too: an installed layout (`Prefix`) is the only way to show what the
//! launcher finds beside itself.

use std::process::Output;

mod support;
use support::Mapper;
use support::native_plugin::*;

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn stderr(output: &Output) -> String {
    text(&output.stderr)
}

fn stdout(output: &Output) -> String {
    text(&output.stdout)
}

/// Whether a window of `app_id` sits where the minimal plugin's cascade puts its `n`th (60 + 40n on both axes).
fn cascaded(window: &support::Window, n: u32) -> bool {
    let at = 60.0 + 40.0 * f64::from(n);
    (window.x - at).abs() < 0.5 && (window.y - at).abs() < 0.5
}

/// Waits for the session to serve and its plugin to start, and returns the log line that says which plugin was chosen.
#[track_caller]
fn started(session: &mut Gnoblin) -> String {
    let chosen = session.wait_log("the launcher says which plugin it chose", |line| {
        line.contains("plugin: ")
    });
    session.wait_serving();
    session.wait_log("the plugin serves in process", |line| {
        line.contains("serves in process")
    });
    chosen.text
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

// ---- example 13 ----------------------------------------------------------------------------------------------------------

#[test]
fn example_13_gnoblin_with_no_arguments_runs_the_plugin_in_the_config_directory_and_names_the_tier() {
    let home = Home::new();
    home.copy(&plugins().minimal, "config/gnoblin/plugin.so");
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]));
    let chosen = started(&mut session);
    assert!(
        chosen.contains("chosen by tier 3 (user-config)") && chosen.contains("plugin.so"),
        "the log names the tier that answered: {chosen}"
    );
    session.wait_log("the guardian heard the plugin accepted", |line| {
        line.contains("[guardian] configuration revision 0 accepted")
    });
    let _mapper = minimal_places_a_window(&mut session);
    assert!(
        !session.log_text().contains("started plugin ("),
        "an in-process plugin has no child:\n{}",
        session.log_text()
    );
}

#[test]
fn a_plugin_named_by_the_environment_beats_the_config_directory_and_a_path_beats_the_environment() {
    let home = Home::new();
    home.copy(&plugins().minimal, "config/gnoblin/plugin.so");
    let tiler = home.copy(&plugins().tiler, "elsewhere/libtiler.so");
    let mut session = Gnoblin::launch(
        home,
        Launch::guardian(&[]).with_env("GNOBLIN_PLUGIN", &tiler.display().to_string()),
    );
    let chosen = started(&mut session);
    assert!(chosen.contains("chosen by tier 2 (environment)"), "{chosen}");
    drop(session);

    let home = Home::new();
    let minimal = home.copy(&plugins().minimal, "elsewhere/libminimal.so");
    let tiler = home.copy(&plugins().tiler, "elsewhere/libtiler.so");
    let mut session = Gnoblin::launch(
        home,
        Launch::guardian(&[])
            .with_arg(&minimal)
            .with_env("GNOBLIN_PLUGIN", &tiler.display().to_string()),
    );
    let chosen = started(&mut session);
    assert!(chosen.contains("chosen by tier 1 (command-line)"), "{chosen}");
    minimal_places_a_window(&mut session);
}

// ---- example 14 ----------------------------------------------------------------------------------------------------------

#[test]
fn example_14_a_system_installed_plugin_is_run_by_name_and_listed_with_its_row() {
    let prefix = Prefix::new();
    // The launcher file names its module relative to the core's library directory, `<prefix>/lib/gnoblin/plugins`, which the
    // launcher finds by asking the loader where the core is mapped from.
    prefix.install(&plugins().tiler, &prefix.module_dir(), "libtiler.so");
    let home = Home::new();
    let launcher = home.write(
        "share/gnoblin/plugins/tiler.toml",
        "module = \"libtiler.so\"\ndescription = \"A master and stack tiler\"\n",
    );

    let listing = home
        .command(&prefix.binary())
        .arg("--list-plugins")
        .output_copy()
        .expect("the binary runs");
    assert_eq!(listing.status.code(), Some(0), "{}", stderr(&listing));
    let module = prefix.module_dir().join("libtiler.so");
    assert_eq!(
        stdout(&listing),
        format!(
            "NAME   TIER  DEFAULT  LOCATION\ntiler  5     yes      {} -> {}\n",
            launcher.display(),
            module.display()
        )
    );

    let mut session = Gnoblin::launch(
        home,
        Launch::guardian(&["--plugin", "tiler"]).with_binary(prefix.binary()),
    );
    let chosen = started(&mut session);
    assert!(
        chosen.contains("chosen by tier 1 (command-line), found in tier 5"),
        "{chosen}"
    );
    // The tiler, not the compositor's own window management: one window fills the screen less the 10 pixel gaps.
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("a", "A");
    let (width, height) = screen_size(&session.ipc());
    wait_for_window(&mut session, "the named plugin tiles the window", "a", |window| {
        (window.x - 10.0).abs() < 0.5
            && (window.y - 10.0).abs() < 0.5
            && (window.width - (width - 20.0)).abs() < 0.5
            && (window.height - (height - 20.0)).abs() < 0.5
    });
}

#[test]
fn a_name_that_is_not_installed_says_so_and_starts_nothing() {
    let prefix = Prefix::new();
    let home = Home::new();
    home.copy(&plugins().minimal, "share/gnoblin/plugins/lines.so");
    let output = home
        .command(&prefix.binary())
        .args(["--plugin", "linez"])
        .output_copy()
        .expect("the binary runs");
    assert_eq!(output.status.code(), Some(1));
    let message = stderr(&output);
    assert!(message.starts_with("gnoblin: no plugin named \"linez\""), "{message}");
    assert!(message.contains("lines"), "the installed plugin is listed: {message}");
    assert!(!home.root().join("ipc.sock").exists(), "no compositor was started");
}

// ---- example 15 ----------------------------------------------------------------------------------------------------------

/// The remedies of every failure that has no explicit request.
fn remedies() -> &'static str {
    "Run a plugin directly:     gnoblin ./myplugin.so\n\
     Pick an installed plugin:  gnoblin --plugin NAME    (gnoblin --list-plugins)"
}

/// The "Looked in this order" block, with the tier 4 line a test changes given as text.
fn looked_in(home: &Home, user: &str) -> String {
    format!(
        "Looked in this order:\n\
         \x20 1. command line            not given\n\
         \x20 2. GNOBLIN_PLUGIN           not set\n\
         \x20 3. {config_dir}/plugin.so   none present\n\
         \x20 4. {user_dir}/  {user}\n\
         \x20 5. {system}/  {system_state}",
        config_dir = home.config().display(),
        user_dir = home.user_plugins().display(),
        system = home.system_plugins().display(),
        system_state = if home.system_plugins().is_dir() {
            "empty"
        } else {
            "missing"
        },
    )
}

#[test]
fn example_15_two_equal_candidates_are_an_error_that_lists_them_and_where_it_looked() {
    let prefix = Prefix::new();
    let home = Home::new();
    let lines = home.copy(&plugins().minimal, "data/gnoblin/plugins/lines.so");
    let tiler = home.copy(&plugins().tiler, "data/gnoblin/plugins/tiler.so");
    let output = home.command(&prefix.binary()).output_copy().expect("the binary runs");
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(!home.root().join("ipc.sock").exists(), "no compositor was started");
    let expected = format!(
        "gnoblin: several plugins are equally preferred:\n\
         \x20 lines  {}\n\
         \x20 tiler  {}\n\n{}\n\n{}",
        lines.display(),
        tiler.display(),
        looked_in(&home, "2 plugins").replace(
            &format!("{}/  missing", home.system_plugins().display()),
            &format!("{}/  not reached", home.system_plugins().display())
        ),
        remedies(),
    );
    assert_eq!(stderr(&output).trim_end(), expected);
}

#[test]
fn example_15_a_plugin_named_default_wins_and_config_kdl_does_not_choose_a_plugin() {
    let prefix = Prefix::new();
    let home = Home::new();
    home.copy(&plugins().minimal, "data/gnoblin/plugins/lines.so");
    home.copy(&plugins().tiler, "data/gnoblin/plugins/default.so");
    let listing = home
        .command(&prefix.binary())
        .arg("--list-plugins")
        .output_copy()
        .expect("the binary runs");
    assert_eq!(listing.status.code(), Some(0));
    let table = stdout(&listing);
    let marked: Vec<&str> = table.lines().filter(|line| line.contains("yes")).collect();
    assert_eq!(marked.len(), 1, "one plugin is marked: {table}");
    assert!(
        marked[0].starts_with("default"),
        "`default` is the one that would run: {table}"
    );

    // `default` wins: the tiler runs, so one window fills the screen.
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    started(&mut session);
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("a", "A");
    wait_for_window(&mut session, "the default plugin (the tiler) tiles", "a", |window| {
        (window.x - 10.0).abs() < 0.5 && (window.y - 10.0).abs() < 0.5
    });
    drop(session);

    // A `config.kdl` beside them is no part of the lookup: the plugin named `default` still runs.
    let home = Home::new();
    home.copy(&plugins().minimal, "data/gnoblin/plugins/lines.so");
    home.copy(&plugins().tiler, "data/gnoblin/plugins/default.so");
    home.write("config/gnoblin/config.kdl", "lines {\n    path \"/x/liblines.so\"\n}\n");
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    let chosen = started(&mut session);
    assert!(chosen.contains("chosen by tier 4 (user-plugins)"), "{chosen}");
}

#[test]
fn example_15_the_list_is_in_tier_order_and_marks_the_one_that_would_run() {
    let prefix = Prefix::new();
    let home = Home::new();
    let user = home.copy(&plugins().minimal, "config/gnoblin/plugin.so");
    let installed = home.copy(&plugins().tiler, "data/gnoblin/plugins/tiler.so");
    let system = home.copy(&plugins().fault, "share/gnoblin/plugins/fault.so");
    let listing = home
        .command(&prefix.binary())
        .arg("--list-plugins")
        .output_copy()
        .expect("the binary runs");
    assert_eq!(listing.status.code(), Some(0), "{}", stderr(&listing));
    assert_eq!(
        stdout(&listing),
        format!(
            "NAME   TIER  DEFAULT  LOCATION\n\
             plugin  3     yes      {}\n\
             tiler  4              {}\n\
             fault  5              {}\n",
            user.display(),
            installed.display(),
            system.display(),
        )
    );
}

// ---- example 16 ----------------------------------------------------------------------------------------------------------

#[test]
fn example_16_with_no_plugin_anywhere_gnoblin_runs_the_built_in_desktop_beside_the_core() {
    let prefix = Prefix::new();
    let desktop = prefix.install_desktop();
    let home = Home::new();
    let listing = home
        .command(&prefix.binary())
        .arg("--list-plugins")
        .output_copy()
        .expect("the binary runs");
    assert_eq!(listing.status.code(), Some(0), "{}", stderr(&listing));
    assert_eq!(
        stdout(&listing),
        "NAME  TIER  DEFAULT  LOCATION\nNo plugin found in any tier: gnoblin runs its built-in desktop.\n"
    );
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    let chosen = started(&mut session);
    assert!(
        chosen.contains(&format!(
            "no plugin found in any tier, so the built-in desktop runs: {}",
            desktop.display()
        )),
        "{chosen}"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn example_16_with_no_plugin_and_no_built_in_desktop_gnoblin_says_where_it_looked_and_starts_no_compositor() {
    let prefix = Prefix::new();
    let home = Home::new();
    let output = home.command(&prefix.binary()).output_copy().expect("the binary runs");
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert_eq!(stdout(&output), "", "the failure is on standard error");
    let lib = prefix.root().join("lib");
    let expected = format!(
        "gnoblin: no plugin found, and the built-in desktop is not installed (looked for {} and {}); reinstall gnoblin, or run a \
         plugin: gnoblin ./myplugin.so",
        lib.join("gnoblin/libgnoblin-desktop.so").display(),
        lib.join("libgnoblin_desktop.so").display(),
    );
    assert_eq!(stderr(&output).trim_end(), expected);
    // Nothing was started: no socket, no Wayland display, no children.
    for name in ["ipc.sock", gnoblin_wayland::DEFAULT_SOCKET_NAME] {
        assert!(
            !home.root().join(name).exists(),
            "`{name}` exists, so a compositor started"
        );
    }
}

#[test]
fn a_bare_word_that_is_not_a_file_asks_whether_a_name_was_meant() {
    let prefix = Prefix::new();
    let home = Home::new();
    let output = home
        .command(&prefix.binary())
        .arg("tiler")
        .output_copy()
        .expect("the binary runs");
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr(&output).trim_end(),
        "gnoblin: tiler: no such file (from the command line).\nDid you mean --plugin tiler?    (a path needs a `/`, as in ./tiler)"
    );
}

// ---- the one code path ------------------------------------------------------------------------------------------------------

#[test]
fn an_explicit_path_and_a_discovered_plugin_run_through_the_same_loader() {
    // `gnoblin ./x.so` and `gnoblin` differ only in which tier answered: the compositor child is started with the same words.
    let home = Home::new();
    let plugin = home.copy(&plugins().minimal, "config/gnoblin/plugin.so");
    let mut discovered = Gnoblin::launch(
        Home::new(),
        Launch::guardian(&[]).with_env("GNOBLIN_PLUGIN", &plugin.display().to_string()),
    );
    started(&mut discovered);
    let mut explicit = Gnoblin::launch(home, Launch::guardian(&[]).with_arg(&plugin));
    started(&mut explicit);
    for session in [&discovered, &explicit] {
        let log = session.log_text();
        assert!(log.contains("serves in process (generation 1)"), "{log}");
    }
}

#[test]
fn an_unreadable_config_kdl_is_not_part_of_the_lookup() {
    let prefix = Prefix::new();
    let home = Home::new();
    home.write("config/gnoblin/config.kdl", "overview {\n");
    let plugin = home.copy(&plugins().minimal, "elsewhere/libminimal.so");
    let mut session = Gnoblin::launch(
        home,
        Launch::guardian(&[]).with_binary(prefix.binary()).with_arg(&plugin),
    );
    started(&mut session);
}

// ---- isolation -------------------------------------------------------------------------------------------------------------

/// The pid of the latest `started <name> (generation N, pid P)` the guardian logged.
fn pid_of(session: &Gnoblin, name: &str) -> i32 {
    session
        .log()
        .iter()
        .rev()
        .find(|line| line.text.contains(&format!("started {name} (")))
        .and_then(|line| {
            let rest = line.text.split("pid ").nth(1)?;
            rest.split(')').next()?.trim().parse().ok()
        })
        .unwrap_or_else(|| panic!("no `started {name}` in:\n{}", session.log_text()))
}

/// An unreadable maps file fails the test: an empty string would let the "does not map" assertion pass unseen.
fn maps_of(pid: i32) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/maps"))
        .unwrap_or_else(|error| panic!("cannot read /proc/{pid}/maps: {error}"))
}

#[test]
fn isolate_runs_the_plugin_in_a_process_of_its_own_and_a_crash_in_it_does_not_take_the_compositor() {
    let home = Home::new();
    let plugin = home.copy(&plugins().minimal, "elsewhere/libminimal.so");
    let mut session = Gnoblin::launch(home, Launch::guardian(&["--isolate"]).with_arg(&plugin));
    session.wait_log("the plugin child is ready", |line| {
        line.contains("serves in its own process")
    });
    session.wait_serving();
    session.wait_log("the guardian heard the plugin accepted", |line| {
        line.contains("[guardian] configuration revision 0 accepted")
    });
    let compositor = pid_of(&session, "compositor");
    let host = pid_of(&session, "shell");
    assert_ne!(compositor, host);
    assert!(
        maps_of(host).contains("/gen-"),
        "the plugin's copy of the module is mapped in the plugin's process"
    );
    assert!(
        !maps_of(compositor).contains("/gen-"),
        "and not in the compositor's: {}",
        maps_of(compositor)
    );

    // The plugin holds the tree: it places the window.
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("first", "First");
    wait_for_window(
        &mut session,
        "the isolated plugin places the window",
        "first",
        |window| cascaded(window, 0),
    );

    // A crash in plugin code (an abort here, as a native plugin's panic across the boundary ends) is the plugin's: the compositor and the client carry on, and the guardian starts the plugin again.
    let id = rustix::process::Pid::from_raw(host).expect("a pid");
    rustix::process::kill_process(id, rustix::process::Signal::ABORT).expect("the plugin is aborted");
    session.wait_log("the guardian started the plugin again", |line| {
        line.contains("started plugin (generation 2")
    });
    session.wait_for("the new plugin serves", |session| {
        session
            .log()
            .iter()
            .filter(|line| line.text.contains("serves in its own process (generation 1)"))
            .count()
            >= 2
    });
    assert!(
        rustix::process::test_kill_process(rustix::process::Pid::from_raw(compositor).expect("a pid")).is_ok(),
        "the compositor is still there:\n{}",
        session.log_text()
    );
    mapper.roundtrip();
    mapper.map_window("second", "Second");
    wait_for_window(
        &mut session,
        "the restarted plugin places the next window",
        "second",
        |window| window.x >= 60.0,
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
