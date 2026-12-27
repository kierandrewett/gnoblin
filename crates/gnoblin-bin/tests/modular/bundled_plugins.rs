//! The bundled plugins as `config.kdl` controls them, in a real session: a prefix with every bundled plugin installed beside its
//! core, started as the guardian on a headless backend, driven with a virtual keyboard and pointer and read through the tree and
//! `gnoblinctl plugin list`.
//!
//! - `window-menu false` saved to `config.kdl` takes the window menu away while the session runs (a right click on a titlebar opens
//!   nothing, Alt+F7 does nothing), and `window-menu true` brings it back.
//! - A plugin that cannot load is `failed` in `plugin list`, with the loader's reason, and every bundled plugin runs.
//! - The plugins share one object model: one plugin's workspaces hold the windows another plugin moves. Turning one plugin off takes
//!   its keys, drags and swipes with it and nothing else: the windows and the workspaces stay, and the other plugins' keys work.
//!   Turned on again, `workspace-switcher` adopts the workspaces it made before instead of making them twice.
//! - A layout a plugin set on a workspace goes with the plugin: the workspace stays, falls back to the default layout, and calls
//!   none of the retired plugin's code.
//! - A plugin whose callbacks run past the budget three times in 30 s is `degraded`: its generation retires and it loads again by
//!   itself after a back-off of 1 s, or as soon as `config.kdl` is saved; the bundled plugins run on throughout.
//! - `gnoblinctl plugin call NAME ARGS` runs the function a plugin exports as NAME and prints its answer, and a `call` shortcut in
//!   `config.kdl` runs it from the keyboard. Of two plugins that export one name, the one earlier in load order holds it; the
//!   name moves to the other when the holder is disabled, and back when it is enabled again.

use std::path::Path;
use std::time::Duration;

use crate::support::Mapper;
use crate::support::native_plugin::{
    Gnoblin, Home, KEY_SPACE, KEY_X, Launch, Pointer, Prefix, Typist, ctl, plugin_row, plugin_rows, plugins, save_over,
    screen_size, staged_library_path, std_plugins, wait_plugin_state,
};

use super::desktop_windows::{MOVE_HINT, NO_PINGS, SCREEN, open, rect_of, shows, titlebar_of, wait_focused, window_of};
use super::native_workspaces::Panel;

/// The evdev codes of the keys and buttons the tests press.
const KEY_ESCAPE: u32 = 1;
const KEY_1: u32 = 2;
const KEY_2: u32 = 3;
const KEY_3: u32 = 4;
const KEY_F7: u32 = 65;
const BUTTON_LEFT: u32 = 0x110;
const BUTTON_RIGHT: u32 = 0x111;

/// A label of the window menu.
const MENU_ITEM: &str = "Always on top";

/// How long a test waits to see that something does not happen.
const QUIET: Duration = Duration::from_millis(1500);

/// A `workspace-switcher` block declaring the workspaces `1` to `4`, named `Workspace 1` to `Workspace 4`: without one the session
/// has no workspace.
pub(super) const FOUR: &str = r#"workspace-switcher {
    workspace "1" {
        name "Workspace 1"
    }
    workspace "2" {
        name "Workspace 2"
    }
    workspace "3" {
        name "Workspace 3"
    }
    workspace "4" {
        name "Workspace 4"
    }
}
"#;

/// Starts a session of the bundled plugins with `config` as its `config.kdl`, and waits until the last bundled plugin runs. The prefix
/// is the session's install: keep it for the session's life, bound before the session so it is dropped after it.
pub(super) fn start(config: &str) -> (Prefix, Gnoblin) {
    start_with_env(config, &[])
}

/// [`start`], with `env` added to the session's environment.
pub(super) fn start_with_env(config: &str, env: &[(&str, &str)]) -> (Prefix, Gnoblin) {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    home.write("config/gnoblin/config.kdl", config);
    let launch = env.iter().fold(
        Launch::guardian(&[]).with_binary(prefix.binary()),
        |launch, (key, value)| launch.with_env(key, value),
    );
    let mut session = Gnoblin::launch(home, launch);
    session.wait_serving();
    session.wait_log("the last bundled plugin runs", |line| {
        line.contains("the plugin media-keys runs from ")
    });
    (prefix, session)
}

/// The session's `config.kdl`.
fn config_of(session: &Gnoblin) -> std::path::PathBuf {
    session.home().config().join("config.kdl")
}

/// Saves `text` as the session's `config.kdl` and waits until `plugin list` shows `plugin` in `state`.
pub(super) fn configure(session: &mut Gnoblin, text: &str, plugin: &str, state: &str) {
    save_over(&config_of(session), text);
    wait_plugin_state(session, plugin, state);
}

/// Right-clicks the titlebar of the window of `app`.
fn right_click_titlebar(session: &mut Gnoblin, pointer: &mut Pointer, app: &str) {
    let mut at = None;
    session.wait_for(&format!("{app} has a titlebar"), |session| {
        at = titlebar_of(session, app);
        at.is_some()
    });
    let (x, y) = at.expect("the titlebar");
    pointer.move_to(x as u32, y as u32);
    pointer.click(BUTTON_RIGHT);
}

/// Waits a moment and checks that no canvas paints `text`.
#[track_caller]
fn stays_hidden(session: &Gnoblin, text: &str, what: &str) {
    std::thread::sleep(QUIET);
    assert!(!shows(session, text), "{what}\n{}", session.log_text());
}

#[test]
fn window_menu_false_in_config_kdl_takes_the_window_menu_away_live_and_true_brings_it_back() {
    // The test's client answers no pings, so the alive check is off: the `alerts` plugin would otherwise take the keyboard once the
    // test has run past its timeout.
    let (_prefix, mut session) = start(NO_PINGS);
    let _window = open(&mut session, "menu", (400, 300));
    wait_focused(&mut session, "menu");
    let mut keys = Typist::connect(&session.wayland());
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);

    // On: a right click on the titlebar opens the menu, and Alt+F7 starts moving the window with the keys.
    right_click_titlebar(&mut session, &mut pointer, "menu");
    session.wait_for("the window menu opens", |session| shows(session, MENU_ITEM));
    keys.tap(KEY_ESCAPE);
    session.wait_for("Escape closes the menu", |session| !shows(session, MENU_ITEM));
    wait_focused(&mut session, "menu");
    // Alt+space, which the plugin binds, opens the focused window's menu.
    keys.alt_plus(KEY_SPACE);
    session.wait_for("Alt+space opens the window menu", |session| shows(session, MENU_ITEM));
    keys.tap(KEY_ESCAPE);
    session.wait_for("Escape closes the menu", |session| !shows(session, MENU_ITEM));
    wait_focused(&mut session, "menu");
    keys.alt_plus(KEY_F7);
    session.wait_for("Alt+F7 starts the move", |session| shows(session, MOVE_HINT));
    keys.tap(KEY_ESCAPE);
    session.wait_for("Escape ends the move", |session| !shows(session, MOVE_HINT));

    // Off, while the session runs: the click and the key do nothing, and the window and its titlebar stay.
    configure(
        &mut session,
        &format!("{NO_PINGS}window-menu false\n"),
        "window-menu",
        "disabled",
    );
    right_click_titlebar(&mut session, &mut pointer, "menu");
    stays_hidden(&session, MENU_ITEM, "no menu opens with window-menu off");
    keys.alt_plus(KEY_F7);
    stays_hidden(&session, MOVE_HINT, "Alt+F7 does nothing with window-menu off");
    keys.alt_plus(KEY_SPACE);
    stays_hidden(
        &session,
        MENU_ITEM,
        "Alt+space opens nothing with window-menu off: the compositor binds no key",
    );
    assert!(
        titlebar_of(&session, "menu").is_some(),
        "window-frames still draws the titlebar"
    );
    for row in plugin_rows(&session) {
        if row["name"] != "window-menu" {
            assert_eq!(row["state"], on_by_default(&row), "the other plugins run on: {row}");
        }
    }

    // On again: both are back.
    configure(
        &mut session,
        &format!("{NO_PINGS}window-menu true\n"),
        "window-menu",
        "running",
    );
    wait_focused(&mut session, "menu");
    right_click_titlebar(&mut session, &mut pointer, "menu");
    session.wait_for("the window menu opens again", |session| shows(session, MENU_ITEM));
    keys.tap(KEY_ESCAPE);
    session.wait_for("Escape closes the menu", |session| !shows(session, MENU_ITEM));
    wait_focused(&mut session, "menu");
    keys.alt_plus(KEY_F7);
    session.wait_for("Alt+F7 starts the move again", |session| shows(session, MOVE_HINT));
    keys.tap(KEY_ESCAPE);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_plugin_that_cannot_load_is_failed_in_plugin_list_and_every_bundled_plugin_runs() {
    let home_files = Home::new();
    let corrupt = home_files.write("plugins/libbroken.so", &"this is not a library\n".repeat(50));
    let config = format!(
        "broken {{\n    path \"{}\"\n}}\ngone {{\n    path \"/nonexistent/libgone.so\"\n}}\n{FOUR}",
        corrupt.display()
    );
    let (_prefix, mut session) = start(&config);

    let broken = wait_plugin_state(&mut session, "broken", "failed");
    let error = broken["error"].as_str().unwrap_or_default();
    assert!(error.contains("invalid ELF header"), "the loader's reason: {broken}");
    assert_eq!(broken["generation"], 0, "{broken}");
    let gone = wait_plugin_state(&mut session, "gone", "missing");
    assert!(
        gone["error"]
            .as_str()
            .is_some_and(|error| error.contains("/nonexistent/libgone.so")),
        "{gone}"
    );
    session.wait_log("the host says the others run", |line| {
        line.contains("the plugin broken did not start, the others run: ")
    });

    bundled_run(&session);
    // And they work: the workspaces are there and a window gets its titlebar.
    let mut panel = Panel::connect(&session.wayland());
    session.wait_for("workspaces 1 to 4 are listed", |_| {
        panel.workspaces() == ["1", "2", "3", "4"]
    });
    let _window = open(&mut session, "framed", (400, 300));
    session.wait_for("the window has a titlebar", |session| {
        titlebar_of(session, "framed").is_some()
    });
    drop(home_files);
}

/// Drags the window of `app` by `dx` with `Super` held and the left button, from its middle.
pub(super) fn super_drag(session: &mut Gnoblin, keys: &mut Typist, pointer: &mut Pointer, app: &str, dx: u32) {
    let (x, y, width, height) = rect_of(session, app).expect("the window");
    let (from_x, from_y) = ((x + width / 2.0) as u32, (y + height / 2.0) as u32);
    pointer.move_to(from_x, from_y);
    keys.hold_super();
    pointer.button(BUTTON_LEFT, true);
    for step in 1..=10 {
        pointer.move_to(from_x + dx * step / 10, from_y);
    }
    pointer.button(BUTTON_LEFT, false);
    keys.release_super();
}

#[test]
fn plugins_share_the_windows_and_workspaces_and_one_turned_off_takes_only_its_keys_drags_and_swipes() {
    let (_prefix, mut session) = start(FOUR);
    let mut panel = Panel::connect(&session.wayland());
    session.wait_for("workspaces 1 to 4 are listed", |_| {
        panel.workspaces() == ["1", "2", "3", "4"]
    });
    let _window = open(&mut session, "shared", (400, 300));
    wait_focused(&mut session, "shared");
    let window = window_of(&session, "shared").expect("the window").id;
    let mut keys = Typist::connect(&session.wayland());
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);

    // workspace-switcher's workspace holds the window, and pointer-drags moves it: Super+drag carries it 120 pixels right.
    let before = rect_of(&session, "shared").expect("the window");
    super_drag(&mut session, &mut keys, &mut pointer, "shared", 120);
    session.wait_for("Super+drag moves the window", |session| {
        rect_of(session, "shared").is_some_and(|rect| (rect.0 - (before.0 + 120.0)).abs() < 1.0)
    });
    keys.super_plus(KEY_2);
    session.wait_for("Super+2 shows workspace 2", |_| panel.active() == ["2"]);
    keys.super_plus(KEY_1);
    session.wait_for("Super+1 shows workspace 1 again", |_| panel.active() == ["1"]);

    // workspace-slide off: its three-finger swipe goes, and with it the one seat claim it stood on.
    let (_, released) = session.claims_applied();
    configure(
        &mut session,
        &format!("{FOUR}workspace-slide false\n"),
        "workspace-slide",
        "disabled",
    );
    session.wait_for("the swipe's claim is released", |session| {
        session.claims_applied().1 == released + 1
    });

    // pointer-drags off: Super+drag moves nothing, and the window, the workspaces and the switcher's keys stay.
    configure(
        &mut session,
        &format!("{FOUR}workspace-slide false\npointer-drags false\n"),
        "pointer-drags",
        "disabled",
    );
    let moved = rect_of(&session, "shared").expect("the window");
    super_drag(&mut session, &mut keys, &mut pointer, "shared", 120);
    std::thread::sleep(QUIET);
    assert_eq!(
        rect_of(&session, "shared"),
        Some(moved),
        "Super+drag moves nothing with pointer-drags off"
    );
    assert_eq!(window_of(&session, "shared").expect("the window stays").id, window);
    keys.super_plus(KEY_2);
    session.wait_for("Super+2 still shows workspace 2", |_| panel.active() == ["2"]);
    keys.super_plus(KEY_1);
    session.wait_for("Super+1 shows workspace 1 again", |_| panel.active() == ["1"]);

    // workspace-switcher off: its keys go, and the workspaces it made and the window on them stay.
    configure(
        &mut session,
        "workspace-slide false\npointer-drags false\nworkspace-switcher false\n",
        "workspace-switcher",
        "disabled",
    );
    keys.super_plus(KEY_3);
    std::thread::sleep(QUIET);
    assert_eq!(
        panel.active(),
        ["1"],
        "Super+3 does nothing with workspace-switcher off"
    );
    assert_eq!(panel.workspaces(), ["1", "2", "3", "4"], "the workspaces stay");
    assert_eq!(window_of(&session, "shared").expect("the window stays").id, window);
    for row in plugin_rows(&session) {
        let off =
            ["workspace-slide", "pointer-drags", "workspace-switcher"].contains(&row["name"].as_str().unwrap_or(""));
        assert_eq!(
            row["state"],
            if off { "disabled" } else { on_by_default(&row) },
            "{row}"
        );
    }
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn workspace_switcher_turned_off_and_on_again_adopts_the_workspaces_it_made_and_makes_none_twice() {
    let (_prefix, mut session) = start(FOUR);
    let mut panel = Panel::connect(&session.wayland());
    session.wait_for("workspaces 1 to 4 are listed", |_| {
        panel.workspaces() == ["1", "2", "3", "4"]
    });
    let _window = open(&mut session, "kept", (400, 300));
    wait_focused(&mut session, "kept");
    let window = window_of(&session, "kept").expect("the window").id;
    let mut keys = Typist::connect(&session.wayland());

    configure(
        &mut session,
        "workspace-switcher false\n",
        "workspace-switcher",
        "disabled",
    );
    assert_eq!(panel.workspaces(), ["1", "2", "3", "4"], "the workspaces stay");

    // On again: the workspaces 1 to 4 are there already, so it adopts them and makes none twice, and its keys work again.
    configure(&mut session, FOUR, "workspace-switcher", "running");
    let row = plugin_row(&session, "workspace-switcher").expect("the switcher's row");
    assert_eq!(row["error"], "", "{row}");
    assert_eq!(
        panel.workspaces(),
        ["1", "2", "3", "4"],
        "the switcher adopts the workspaces and makes none twice"
    );
    keys.super_plus(KEY_3);
    session.wait_for("Super+3 shows workspace 3 with the switcher on again", |_| {
        panel.active() == ["3"]
    });
    keys.super_plus(KEY_1);
    session.wait_for("Super+1 shows workspace 1 and its window", |_| panel.active() == ["1"]);
    assert_eq!(window_of(&session, "kept").expect("the window stays").id, window);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_layout_a_plugin_set_on_a_workspace_goes_with_the_plugin_and_the_workspace_falls_back_to_the_default() {
    // Example 6 makes the workspace `main` and lays it out in columns with a layout object of its own: the layout calls the
    // plugin's code.
    let home = Home::new();
    home.write(
        "config/gnoblin/config.kdl",
        &format!("columns {{\n    path \"{}\"\n}}\n", std_plugins().layout.display()),
    );
    let launch = Launch::guardian(&[]).with_env("LD_LIBRARY_PATH", &staged_library_path());
    let mut session = Gnoblin::launch(home, launch);
    session.wait_serving();
    wait_plugin_state(&mut session, "columns", "running");
    let mut panel = Panel::connect(&session.wayland());
    let (width, height) = screen_size(&session.ipc());
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("tiled", "Tiled");
    session.wait_for("the plugin's columns fill the work area with the window", |session| {
        rect_of(session, "tiled").is_some_and(|rect| {
            (rect.0 - 20.0).abs() <= 1.0
                && (rect.1 - 20.0).abs() <= 1.0
                && (rect.2 - (width - 40.0)).abs() <= 1.0
                && (rect.3 - (height - 40.0)).abs() <= 1.0
        })
    });

    // The plugin off: its workspace stays, and the next window is placed by the default floating layout at the size it asked for.
    // Had the workspace kept the plugin's layout, laying it out would call the retired plugin and fail.
    configure(&mut session, "columns false\n", "columns", "disabled");
    assert!(
        panel.workspaces().contains(&"main".to_owned()),
        "the plugin's workspace stays: {:?}",
        panel.workspaces()
    );
    mapper.map_window_sized("floating", "Floating", 400, 300);
    session.wait_for("the default layout places the next window at its own size", |session| {
        rect_of(session, "floating").is_some_and(|rect| rect.2 == 400.0 && rect.3 == 300.0)
    });
    std::thread::sleep(QUIET);
    let log = session.log_text();
    assert!(
        !log.contains("the layout's compute failed") && !log.contains("gnoblin-std: a layout's"),
        "no layout calls the retired plugin:\n{log}"
    );
    assert!(session.exited().is_none(), "{log}");
}

/// The state a plugin listed in `row` has with no section of its own: `running`, or `disabled` for an opt-in bundled one
/// (`gnoblin_kdl::OPT_IN`, the visual bell).
fn on_by_default(row: &serde_json::Value) -> &'static str {
    if gnoblin_kdl::OPT_IN.contains(&row["name"].as_str().unwrap_or("")) {
        "disabled"
    } else {
        "running"
    }
}

/// Every bundled plugin runs, but an opt-in one, which is off with no section.
#[track_caller]
fn bundled_run(session: &Gnoblin) {
    for name in gnoblin_kdl::BUNDLED {
        let row = plugin_row(session, name).unwrap_or_else(|| panic!("{name} is listed"));
        assert_eq!(row["state"], on_by_default(&row), "{row}");
    }
}

/// Has the fault fixture of `session` run three callbacks of 2.4 s, one after the other: three strikes against its 2 s budget.
fn three_slow_callbacks(session: &mut Gnoblin, round: &str) {
    let first = session.log().len();
    for strike in 1..=3 {
        session.command("slow", "2400");
        let wanted = format!("strike {strike} within 30 s");
        session.wait_for(&format!("{round}: strike {strike} is logged"), |session| {
            session.log()[first..].iter().any(|line| {
                line.text.contains("the plugin fault: the callback timer_add") && line.text.contains(&wanted)
            })
        });
    }
}

#[test]
fn a_plugin_whose_callbacks_overrun_is_degraded_and_restarts_by_itself_or_at_a_save_while_the_others_run_on() {
    let config = format!(
        "// every bundled plugin is on\nfault {{\n    path \"{}\"\n}}\n",
        plugins().fault.display()
    );
    let (_prefix, mut session) = start(&config);
    let before = wait_plugin_state(&mut session, "fault", "running")["generation"]
        .as_u64()
        .expect("a generation");
    bundled_run(&session);

    // Three strikes in 30 s: the plugin is degraded, its generation retired, and plugin list says when it comes back.
    three_slow_callbacks(&mut session, "first round");
    let degraded = wait_plugin_state(&mut session, "fault", "degraded");
    assert_eq!(degraded["generation"], 0, "its generation retired: {degraded}");
    let error = degraded["error"].as_str().unwrap_or_default();
    assert!(
        error.contains("ran past the 2s budget three times within 30 s") && error.contains("restarting in 1 s"),
        "{degraded}"
    );
    bundled_run(&session);

    // After its back-off it loads again by itself, in a new generation with no strikes.
    let again = wait_plugin_state(&mut session, "fault", "running");
    let second = again["generation"].as_u64().expect("a generation");
    assert!(second > before, "a new generation: {before} then {again}");
    session.wait_log("the restart says why", |line| {
        line.contains("the plugin fault loads again: its back-off has passed")
    });
    assert!(
        !again["status"].as_str().unwrap_or_default().contains("DEGRADED"),
        "{again}"
    );
    bundled_run(&session);

    // Degraded again within 30 s: the back-off is 2 s now, and a save of config.kdl before it ends loads the plugin at once.
    three_slow_callbacks(&mut session, "second round");
    let degraded = wait_plugin_state(&mut session, "fault", "degraded");
    assert!(
        degraded["error"]
            .as_str()
            .is_some_and(|error| error.contains("restarting in 2 s")),
        "{degraded}"
    );
    save_over(&config_of(&session), &format!("{config}// saved\n"));
    session.wait_log("the save loads it before its back-off ends", |line| {
        line.contains("the plugin fault loads again before its back-off ends: config.kdl was saved")
    });
    let third = wait_plugin_state(&mut session, "fault", "running")["generation"]
        .as_u64()
        .expect("a generation");
    assert!(third > second, "a new generation: {second} then {third}");
    bundled_run(&session);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// The `config.kdl` block of the fault fixture at `path`, as the plugin `name`.
fn fault_block(name: &str, path: &Path, enabled: bool) -> String {
    let enabled = if enabled { "" } else { "    enabled false\n" };
    format!("{name} {{\n    path \"{}\"\n{enabled}}}\n", path.display())
}

/// `gnoblinctl plugin call ARGS`: the exit code, standard output and standard error.
fn call(session: &Gnoblin, args: &[&str]) -> (u8, String, String) {
    let mut all = vec!["plugin", "call"];
    all.extend_from_slice(args);
    ctl(session, &all)
}

/// The generation and the status lines `plugin list` shows for the plugin `name`, once it runs.
#[track_caller]
fn running(session: &mut Gnoblin, name: &str) -> (u64, String) {
    let row = wait_plugin_state(session, name, "running");
    let generation = row["generation"].as_u64().expect("a generation");
    (generation, row["status"].as_str().unwrap_or_default().to_owned())
}

#[test]
fn gnoblinctl_plugin_call_reaches_an_export_and_prints_its_answer_and_a_call_shortcut_runs_it() {
    let config = format!(
        "{}shortcuts {{\n    echo {{\n        binding \"Super+Shift+x\"\n        call \"fault::echo\" \"from-key\" \"5\"\n    }}\n}}\n",
        fault_block("fault", &plugins().fault, true)
    );
    let (_prefix, mut session) = start(&config);
    session.wait_chords_held(&["Super+Shift+x".into()]);
    let (generation, status) = running(&mut session, "fault");
    assert!(status.lines().any(|line| line == "exports: fault::echo"), "{status}");

    // Each argument is read as a bare value is in config.kdl, and the answer is printed as the export gave it.
    let (code, out, err) = call(&session, &["fault::echo", "hi", "5", "2.5", "true"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert_eq!(
        out,
        format!("generation {generation}: text:hi int:5 double:2.5 bool:true\n")
    );
    assert_eq!(
        session.noted("echo").as_deref(),
        Some(format!("generation {generation}: text:hi int:5 double:2.5 bool:true").as_str()),
        "the export ran in the plugin"
    );
    let (code, out, err) = call(&session, &["fault::echo", "--json", "hi"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    let answer: serde_json::Value = serde_json::from_str(&out).expect("`plugin call --json` prints JSON");
    assert_eq!(
        answer,
        serde_json::json!({"name": "fault::echo", "answer": format!("generation {generation}: text:hi")})
    );

    // An export that fails, and a name no plugin exports: refused, with the reason and nothing on standard output.
    let (code, out, err) = call(&session, &["fault::echo", "fail"]);
    assert_ne!(code, 0, "{out}{err}");
    assert!(out.is_empty(), "{out}");
    assert!(
        err.contains("the export fault::echo of the plugin fault failed: told to fail"),
        "{err}"
    );
    let (code, out, err) = call(&session, &["nobody::here"]);
    assert_ne!(code, 0, "{out}{err}");
    assert!(err.contains("no plugin exports nobody::here"), "{err}");

    // The shortcut's call runs the export with the arguments config.kdl gave it.
    let mut keys = Typist::connect(&session.wayland());
    keys.super_shift_plus(KEY_X);
    let wanted = format!("generation {generation}: text:from-key int:5");
    session.wait_for("the shortcut runs the export", |session| {
        session.noted("echo").as_deref() == Some(wanted.as_str())
    });

    // `gnoblinctl log --plugin fault` keeps the session's records about the plugin fault and no other plugin's.
    let dir = session.home().root().join("state/gnoblin/log");
    let dir = dir.display().to_string();
    let mut shown = String::new();
    session.wait_for("the log file has the plugin's lines", |session| {
        let (code, out, err) = ctl(
            session,
            &["log", "--dir", &dir, "--plugin", "fault", "--limit", "10000"],
        );
        assert_eq!((code, err.as_str()), (0, ""), "{out}");
        shown = out;
        shown.contains("the plugin fault exports fault::echo")
            && shown.contains("the plugin fault runs from ")
            && shown.contains("fault::echo answers generation")
    });
    assert!(
        !shown.contains("the plugin media-keys runs from "),
        "another plugin's line passed the filter: {shown}"
    );
    assert!(
        shown.lines().all(|line| line.contains("plugin=\"fault\"")),
        "every line shown is about the plugin fault: {shown}"
    );
    bundled_run(&session);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn of_two_plugins_that_export_one_name_the_earlier_in_load_order_holds_it_and_it_moves_when_the_holder_is_disabled() {
    // A second copy of the fixture under another path is a second library, so the two plugins share no statics.
    let other = tempfile::tempdir().expect("a directory for the second copy");
    let copy = other.path().join("libfault_two.so");
    std::fs::copy(&plugins().fault, &copy).expect("the second copy of the fault fixture");
    let config = |fault_on: bool| {
        format!(
            "{}{}",
            fault_block("fault", &plugins().fault, fault_on),
            fault_block("fault-two", &copy, true)
        )
    };
    let (_prefix, mut session) = start(&config(true));
    let (first, status) = running(&mut session, "fault");
    assert!(status.lines().any(|line| line == "exports: fault::echo"), "{status}");
    let (second, status) = running(&mut session, "fault-two");
    assert!(
        status
            .lines()
            .any(|line| line == "exports: fault::echo (dormant: held by fault)"),
        "{status}"
    );
    session.wait_log("the dormant claim is logged", |line| {
        line.contains("the export fault::echo of the plugin fault-two is dormant: the plugin fault, earlier in load order, holds it")
    });
    let (code, out, err) = call(&session, &["fault::echo", "who"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert_eq!(
        out,
        format!("generation {first}: text:who\n"),
        "the earlier plugin answers"
    );

    // The holder disabled: the name passes to the next claim in load order.
    save_over(&config_of(&session), &config(false));
    wait_plugin_state(&mut session, "fault", "disabled");
    session.wait_log("the name passes on", |line| {
        line.contains("the export fault::echo passes from the plugin fault to the plugin fault-two, next in load order")
    });
    let (_, status) = running(&mut session, "fault-two");
    assert!(status.lines().any(|line| line == "exports: fault::echo"), "{status}");
    let (code, out, err) = call(&session, &["fault::echo", "who"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert_eq!(
        out,
        format!("generation {second}: text:who\n"),
        "the later plugin answers now"
    );

    // Enabled again, the earlier plugin holds the name again and the later claim is dormant.
    save_over(&config_of(&session), &config(true));
    let (again, _) = running(&mut session, "fault");
    session.wait_log("the name comes back", |line| {
        line.contains(
            "the plugin fault exports fault::echo, which it holds before the plugin fault-two, later in load order",
        )
    });
    let (code, out, err) = call(&session, &["fault::echo", "who"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert_eq!(
        out,
        format!("generation {again}: text:who\n"),
        "the earlier plugin answers again"
    );
    let (_, status) = running(&mut session, "fault-two");
    assert!(
        status
            .lines()
            .any(|line| line == "exports: fault::echo (dormant: held by fault)"),
        "{status}"
    );
    bundled_run(&session);
    assert!(session.exited().is_none(), "{}", session.log_text());
}
