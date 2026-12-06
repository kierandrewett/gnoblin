//! The bundled plugins on two outputs side by side, driven the way a person drives them: real windows, a virtual pointer and keyboard,
//! and what the compositor's tree then holds.
//!
//! The session is nested, as the human-input sessions run (two windows of a host compositor): a second `gnoblin` on the headless
//! backend is the host, `compositor { nested-outputs 2 }` gives the session two outputs, each a window of the host, and `output` blocks
//! put `NESTED-1` at 0,0 and `NESTED-2` beside it.
//!
//! - With the three workspaces the configuration declares, each output shows one (`main` and `web`). Super+N shows the workspace it
//!   names on the output under the pointer; one another output shows stays there and the keyboard goes to it, and one the output under
//!   the pointer shows takes the keyboard back (gnoblin-klgc).
//! - The window menu's Move to workspace puts the window on the output that shows that workspace, at the same place on it, or hides
//!   it with a workspace no output shows (gnoblin-48h8).

use super::desktop_windows::{wait_focused, window_of};
use super::native_workspaces::Panel;
use crate::support::native_plugin::{Gnoblin, Home, Launch, Pointer, Prefix, Typist};
use crate::support::{Mapper, flag_of, snapshot};

/// The size of each output.
pub(super) const OUTPUT: (u32, u32) = (800, 600);

/// The layout's bounding box: the two outputs side by side.
pub(super) const LAYOUT: (u32, u32) = (OUTPUT.0 * 2, OUTPUT.1);

/// The evdev codes of the keys the tests press.
const KEY_1: u32 = 2;
const KEY_2: u32 = 3;
const KEY_3: u32 = 4;
const KEY_ENTER: u32 = 28;
const KEY_SPACE: u32 = 57;
const KEY_UP: u32 = 103;
const KEY_RIGHT: u32 = 106;

/// Three workspaces with names, as the human-input sessions declare them.
pub(super) const DECLARED: &str = r#"workspace-switcher {
    workspace "main" { name "Main" }
    workspace "web" { name "Web" }
    workspace "code" { name "Code" }
}
"#;

/// `config.kdl` for two nested outputs of [`OUTPUT`] side by side, and `extra`.
fn config(extra: &str) -> String {
    config_at(0, extra)
}

/// `config.kdl` for two nested outputs of [`OUTPUT`], `NESTED-2` right of `NESTED-1` and `y` down, and `extra`.
fn config_at(y: u32, extra: &str) -> String {
    format!(
        "compositor {{\n    nested-outputs 2\n    nested-width {w}\n    nested-height {h}\n}}\n\
         output \"NESTED-1\" {{\n    position x=0 y=0\n}}\n\
         output \"NESTED-2\" {{\n    position x={w} y={y}\n}}\n{extra}",
        w = OUTPUT.0,
        h = OUTPUT.1
    )
}

/// A session of the bundled plugins on two outputs, and its host. Dropped in field order: the session, then its host, then the
/// install the session runs from.
pub(super) struct TwoOutputs {
    pub session: Gnoblin,
    _host: Gnoblin,
    _prefix: Prefix,
}

/// Each output of the session as (connector, x, y, width, height), by connector.
pub(super) fn screens(session: &Gnoblin) -> Vec<(String, f64, f64, f64, f64)> {
    let mut screens: Vec<_> = snapshot(&session.ipc())
        .into_iter()
        .filter(|node| node.class == "screen")
        .map(|node| {
            let text = |key: &str| {
                node.props
                    .iter()
                    .find(|prop| prop.key == key)
                    .map(|prop| prop.value_text.clone())
                    .unwrap_or_default()
            };
            let number = |key: &str| {
                node.props
                    .iter()
                    .find(|prop| prop.key == key)
                    .map_or(0.0, |prop| prop.value_double)
            };
            (
                text("connector"),
                number("x"),
                number("y"),
                number("width"),
                number("height"),
            )
        })
        .collect();
    screens.sort_by(|a, b| a.0.cmp(&b.0));
    screens
}

/// Starts the host, then the session of the bundled plugins nested in it with `extra` in its `config.kdl`, and waits until every
/// bundled plugin runs and the two outputs are side by side.
pub(super) fn start(extra: &str) -> TwoOutputs {
    let mut host = Gnoblin::launch(Home::new(), Launch::compositor(&[]));
    host.wait_serving();
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    home.write("config/gnoblin/config.kdl", &config(extra));
    let display = host.wayland();
    let launch = Launch::guardian(&[])
        .with_binary(prefix.binary())
        .with_env("GNOBLIN_BACKEND", "nested")
        .with_env("WAYLAND_DISPLAY", display.to_str().expect("a UTF-8 socket path"));
    let mut session = Gnoblin::launch(home, launch);
    session.wait_serving();
    // A bundled plugin with a section loads after the ones without: with its block, `workspace-switcher` runs after `media-keys`.
    for plugin in ["media-keys", "workspace-switcher"] {
        session.wait_log(&format!("the plugin {plugin} runs"), |line| {
            line.contains(&format!("the plugin {plugin} runs from "))
        });
    }
    let (w, h) = (f64::from(OUTPUT.0), f64::from(OUTPUT.1));
    session.wait_for("the two outputs are side by side", |session| {
        screens(session)
            == [
                ("NESTED-1".to_owned(), 0.0, 0.0, w, h),
                ("NESTED-2".to_owned(), w, 0.0, w, h),
            ]
    });
    TwoOutputs {
        session,
        _host: host,
        _prefix: prefix,
    }
}

/// Opens a window of `app` with the pointer over the middle of the output at `left` (its left edge), so it joins the workspace that
/// output shows, and waits until it has the keyboard and has been placed on that output ([`place_on`]).
pub(super) fn open_on(session: &mut Gnoblin, pointer: &mut Pointer, left: u32, app: &str) -> Mapper {
    let client = place_on(session, pointer, left, app);
    wait_focused(session, app);
    client
}

/// Opens a window of `app` with the pointer over the middle of the output at `left`, and waits until it has been placed on that
/// output: inside it, and at a place that holds for half a second (a new window is first in the tree at 0,0, before its workspace's
/// layout places it).
fn place_on(session: &mut Gnoblin, pointer: &mut Pointer, left: u32, app: &str) -> Mapper {
    pointer.move_to(left + OUTPUT.0 / 2, OUTPUT.1 / 2);
    let mut client = Mapper::connect(&session.wayland()).requesting_server_side();
    client.map_window_sized(app, app, 300, 200);
    let (from, to) = (f64::from(left), f64::from(left + OUTPUT.0));
    let mut last = None;
    session.wait_for(&format!("{app} is placed on the output at x {left}"), |session| {
        let placed = window_of(session, app)
            .filter(|window| window.width > 0.0 && window.x >= from && window.x + window.width <= to)
            .map(|window| (window.x, window.y, window.width, window.height));
        let settled = placed.is_some() && placed == last;
        last = placed;
        if !settled {
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        settled
    });
    client
}

/// Whether the window node of `app` is shown: its `visible` is not false (true is the default and is not carried).
fn shown(session: &Gnoblin, app: &str) -> bool {
    snapshot(&session.ipc())
        .iter()
        .filter(|node| node.class == "window" && node.app_id == app)
        .any(|node| node.props.iter().all(|prop| prop.key != "visible" || prop.value_bool))
}

/// Waits until the manager's active workspace is `expected`: `ext-workspace-v1` serves one group for every output, and the workspace
/// active in it is the one the primary output (`NESTED-1`) shows (the seat's `active_workspace`). What `NESTED-2` shows is read from
/// its windows. A failure says what is active.
#[track_caller]
fn wait_active(session: &mut Gnoblin, panel: &mut Panel, what: &str, expected: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let seen = panel.active();
        if seen == [expected] {
            return;
        }
        assert!(
            session.exited().is_none(),
            "gnoblin ended before: {what}\n{}",
            session.log_text()
        );
        assert!(
            std::time::Instant::now() < deadline,
            "never reached: {what}: the active workspaces are {seen:?}, not [{expected:?}]; the outputs are {:?}\n{}",
            screens(session),
            session.log_text()
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Asserts which of the windows `left` (of `main`), `coded` (of `code`) and `right` (of `web`, on NESTED-2) are shown.
#[track_caller]
fn assert_shown(session: &Gnoblin, expected: [(&str, bool); 3]) {
    for (app, wanted) in expected {
        assert_eq!(shown(session, app), wanted, "{app} is shown: {wanted}");
    }
}

#[test]
fn on_two_outputs_super_n_shows_a_workspace_under_the_pointer_or_gives_the_keyboard_to_the_output_that_shows_it() {
    // gnoblin-klgc: on two outputs Super+2 and Super+1 seemed to do nothing. The configuration's workspaces are the desktop's, and each
    // output shows one from the start: `main` on NESTED-1 and `web` on NESTED-2. Super+N shows the workspace it names on the output
    // under the pointer; one another output shows stays there and that output takes the keyboard (as sway does); and the one the output
    // under the pointer shows takes the keyboard back from the other output.
    let mut two = start(DECLARED);
    let session = &mut two.session;
    let mut panel = Panel::connect(&session.wayland_privileged());
    session.wait_for("the configuration's workspaces are listed", |_| {
        panel.workspaces() == ["main", "web", "code"]
    });
    wait_active(session, &mut panel, "NESTED-1 shows main", "main");

    // A window opened over each output is placed on it: NESTED-2 shows a workspace of its own. The keyboard is with `right`.
    let mut pointer = Pointer::connect(&session.wayland_privileged(), LAYOUT);
    let _left = open_on(session, &mut pointer, 0, "left");
    let _right = open_on(session, &mut pointer, OUTPUT.0, "right");

    // The pointer over NESTED-1: Super+3 shows `code` there, which no output showed; the window of `main` goes with `main`, and
    // NESTED-2 keeps its workspace. A window opened now is `code`'s.
    pointer.move_to(OUTPUT.0 / 2, 40);
    let mut keys = Typist::connect(&session.wayland());
    keys.super_plus(KEY_3);
    wait_active(session, &mut panel, "Super+3 shows code on NESTED-1", "code");
    session.wait_for("the window of main is hidden", |session| !shown(session, "left"));
    assert!(shown(session, "right"), "NESTED-2 still shows its workspace");
    let _coded = open_on(session, &mut pointer, 0, "coded");
    assert_shown(session, [("left", false), ("coded", true), ("right", true)]);

    // Super+1 brings `main` back to NESTED-1, and `code`'s window goes with `code`.
    pointer.move_to(OUTPUT.0 / 2, 40);
    keys.super_plus(KEY_1);
    wait_active(session, &mut panel, "Super+1 shows main on NESTED-1 again", "main");
    session.wait_for("the window of code is hidden", |session| !shown(session, "coded"));
    assert_shown(session, [("left", true), ("coded", false), ("right", true)]);

    // `web` is on NESTED-2: Super+2 leaves both outputs as they are and gives the keyboard to its window.
    keys.super_plus(KEY_2);
    wait_focused(session, "right");
    wait_active(session, &mut panel, "Super+2 swapped no workspace", "main");
    assert_shown(session, [("left", true), ("coded", false), ("right", true)]);

    // The keyboard is on NESTED-2 and the pointer over NESTED-1, which shows `main`: Super+1 takes the keyboard back to `main`'s window
    // and changes no output.
    keys.super_plus(KEY_1);
    wait_focused(session, "left");
    wait_active(session, &mut panel, "Super+1 changed no output", "main");
    assert_shown(session, [("left", true), ("coded", false), ("right", true)]);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn an_idle_session_on_two_outputs_sends_no_stale_transaction() {
    // gnoblin-fuum: with nobody touching it, the session logged "transaction N stale at op 0: dropped after 3 resends" for the
    // workspace-switcher many times a minute from start-up. A plugin whose writes keep meeting a node changed under them has a write
    // that never lands; an idle desktop has nothing to fight over. The session has a window on each output, as the live one had its
    // autostart terminal.
    let mut two = start(DECLARED);
    let session = &mut two.session;
    let mut panel = Panel::connect(&session.wayland_privileged());
    session.wait_for("the configuration's workspaces are listed", |_| {
        panel.workspaces() == ["main", "web", "code"]
    });
    wait_active(session, &mut panel, "NESTED-1 shows main", "main");
    let mut pointer = Pointer::connect(&session.wayland_privileged(), LAYOUT);
    let _left = open_on(session, &mut pointer, 0, "left");
    let _right = open_on(session, &mut pointer, OUTPUT.0, "right");
    std::thread::sleep(std::time::Duration::from_secs(10));
    assert!(session.exited().is_none(), "{}", session.log_text());
    let stale: Vec<String> = session
        .log()
        .into_iter()
        .map(|line| line.text)
        .filter(|text| text.contains(" stale at op ") || text.contains(" stale with no op named"))
        .collect();
    assert!(
        stale.is_empty(),
        "{} stale transactions in an idle session:\n{}\n\nthe log:\n{}",
        stale.len(),
        stale.join("\n"),
        session.log_text()
    );
}

#[test]
fn a_pointer_moving_over_a_window_edge_sends_no_stale_transaction() {
    // gnoblin-fuum: the pointer moving makes the compositor publish the seat's `pointer_x` and `pointer_y` every frame, and the desktop's
    // writes on the seat (the resize cursor over a frame handle, the focus) were refused stale until dropped after 3 resends.
    let mut two = start(DECLARED);
    let session = &mut two.session;
    let mut pointer = Pointer::connect(&session.wayland_privileged(), LAYOUT);
    let _left = open_on(session, &mut pointer, 0, "left");
    let _right = open_on(session, &mut pointer, OUTPUT.0, "right");
    let window = window_of(session, "left").expect("left");
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let (edge, middle) = (
        (window.x + window.width) as u32,
        (window.y + window.height / 2.0) as u32,
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    let mut step = 0_u32;
    while std::time::Instant::now() < deadline {
        step += 1;
        let x = edge - 30 + (step % 60);
        pointer.move_to(x, middle);
        std::thread::sleep(std::time::Duration::from_millis(8));
    }
    std::thread::sleep(std::time::Duration::from_secs(2));
    let stale: Vec<String> = session
        .log()
        .into_iter()
        .map(|line| line.text)
        .filter(|text| text.contains(" stale at op ") || text.contains(" stale with no op named"))
        .collect();
    assert!(
        stale.is_empty(),
        "{} stale transactions while the pointer moved:\n{}",
        stale.len(),
        stale.join("\n")
    );
}

/// Runs `gnoblinctl --json ARGUMENTS` against the session through the real entry point and reads the one JSON document it prints.
fn ctl_json(session: &Gnoblin, arguments: &[&str]) -> serde_json::Value {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = gnoblinctl::run(
        std::iter::once("--json")
            .chain(arguments.iter().copied())
            .map(std::ffi::OsString::from),
        gnoblinctl::SocketConnection::at(session.ipc()),
        &mut out,
        &mut err,
    );
    assert_eq!(
        code,
        0,
        "gnoblinctl {arguments:?} failed: {}",
        String::from_utf8_lossy(&err)
    );
    serde_json::from_slice(&out).expect("gnoblinctl --json prints one JSON document")
}

/// The workspaces `gnoblinctl workspace list` shows, in its order: each one's `desktop_id`, `name`, `output` and `active`.
fn listed_workspaces(session: &Gnoblin) -> Vec<(String, String, String, bool)> {
    let document = ctl_json(session, &["workspace", "list"]);
    let text = |properties: &serde_json::Value, key: &str| properties[key].as_str().unwrap_or_default().to_owned();
    document["objects"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|object| {
            let properties = &object["properties"];
            (
                text(properties, "desktop_id"),
                text(properties, "name"),
                text(properties, "output"),
                properties["active"].as_bool().unwrap_or(false),
            )
        })
        .collect()
}

/// The id of the object `gnoblinctl TYPE list` shows whose `key` is `value`.
fn object_id(session: &Gnoblin, kind: &str, key: &str, value: &str) -> u64 {
    let document = ctl_json(session, &[kind, "list"]);
    document["objects"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|object| object["properties"][key] == value)
        .and_then(|object| object["id"].as_u64())
        .unwrap_or_else(|| panic!("no {kind} with {key} {value}: {document}"))
}

#[test]
fn workspace_list_shows_the_desktops_workspaces_with_the_output_each_is_on_and_set_workspace_moves_a_window_there() {
    // gnoblin-2761: `gnoblinctl workspace list` showed one workspace with an `id` and nothing else, whatever the desktop had, and
    // `window set_workspace` took only that one. It lists the desktop's workspaces, each with its name, the output that shows it and
    // whether it is the active one, and `set_workspace` with one of them moves the window as the window menu's "Move to workspace" does.
    let mut two = start(DECLARED);
    let session = &mut two.session;
    let mut panel = Panel::connect(&session.wayland_privileged());
    session.wait_for("the configuration's workspaces are listed", |_| {
        panel.workspaces() == ["main", "web", "code"]
    });
    wait_active(session, &mut panel, "NESTED-1 shows main", "main");
    let row =
        |id: &str, name: &str, output: &str, active: bool| (id.to_owned(), name.to_owned(), output.to_owned(), active);
    let mut last = Vec::new();
    session.wait_for(
        "workspace list shows main on NESTED-1, active, and web on NESTED-2",
        |session| {
            last = listed_workspaces(session);
            last == [
                row("main", "Main", "NESTED-1", true),
                row("web", "Web", "NESTED-2", false),
                row("code", "Code", "", false),
            ]
        },
    );

    // `set_workspace` with `web`, which NESTED-2 shows: the window goes to NESTED-2, at the place it had on NESTED-1, and the keyboard
    // stays on NESTED-1 with the window that is still there.
    let mut pointer = Pointer::connect(&session.wayland_privileged(), LAYOUT);
    let _stays = open_on(session, &mut pointer, 0, "stays");
    let _mover = open_on(session, &mut pointer, 0, "mover");
    let before = window_of(session, "mover").expect("the window");
    let window = object_id(session, "window", "app_id", "mover").to_string();
    let web = format!("workspace={}", object_id(session, "workspace", "desktop_id", "web"));
    ctl_json(session, &["window", "call", &window, "set_workspace", &web]);
    session.wait_for(
        "the window is on NESTED-2, at the place it had on NESTED-1",
        |session| {
            window_of(session, "mover").is_some_and(|window| {
                (window.x - (before.x + f64::from(OUTPUT.0))).abs() < 0.5
                    && (window.y - before.y).abs() < 0.5
                    && (window.width, window.height) == (before.width, before.height)
            })
        },
    );
    wait_focused(session, "stays");

    // `set_workspace` with `code`, which no output shows, hides the window.
    let code = format!("workspace={}", object_id(session, "workspace", "desktop_id", "code"));
    ctl_json(session, &["window", "call", &window, "set_workspace", &code]);
    session.wait_for("the window is hidden with code", |session| !shown(session, "mover"));

    // Super+3 with the pointer over NESTED-1 shows `code` there: the list follows.
    pointer.move_to(OUTPUT.0 / 2, 40);
    let mut keys = Typist::connect(&session.wayland());
    keys.super_plus(KEY_3);
    wait_active(session, &mut panel, "Super+3 shows code on NESTED-1", "code");
    session.wait_for(
        "workspace list shows code on NESTED-1, active, and main on none",
        |session| {
            last = listed_workspaces(session);
            last == [
                row("main", "Main", "", false),
                row("web", "Web", "NESTED-2", false),
                row("code", "Code", "NESTED-1", true),
            ]
        },
    );
    assert!(shown(session, "mover"), "the window went with code to NESTED-1");
    assert!(
        session.exited().is_none(),
        "{}\nlast list: {last:?}",
        session.log_text()
    );
}

#[test]
fn move_to_workspace_puts_the_window_on_the_output_that_shows_the_workspace_or_hides_it() {
    // gnoblin-48h8: Move to workspace > Web left the window where it was, on NESTED-1, while NESTED-2 showed Web.
    let mut two = start(DECLARED);
    let session = &mut two.session;
    let mut pointer = Pointer::connect(&session.wayland_privileged(), LAYOUT);
    let _stays = open_on(session, &mut pointer, 0, "stays");
    let _mover = open_on(session, &mut pointer, 0, "mover");
    let before = window_of(session, "mover").expect("the window");
    assert!(
        before.x + before.width <= f64::from(OUTPUT.0),
        "the window is on NESTED-1: {before:?}"
    );

    // Alt+Space opens the focused window's menu; Up from nothing is Close, Up again Move to workspace, Right opens its list on the
    // first workspace the window is not on (Web), Return moves it there.
    let mut keys = Typist::connect(&session.wayland());
    keys.alt_plus(KEY_SPACE);
    for key in [KEY_UP, KEY_UP, KEY_RIGHT, KEY_ENTER] {
        std::thread::sleep(std::time::Duration::from_millis(150));
        keys.tap(key);
    }
    session.wait_for(
        "the window is on NESTED-2, at the place it had on NESTED-1",
        |session| {
            window_of(session, "mover").is_some_and(|window| {
                (window.x - (before.x + f64::from(OUTPUT.0))).abs() < 0.5
                    && (window.y - before.y).abs() < 0.5
                    && (window.width, window.height) == (before.width, before.height)
            })
        },
    );
    assert!(shown(session, "mover"), "NESTED-2 shows web");
    // The keyboard stays on NESTED-1, with the window that is still there.
    wait_focused(session, "stays");
    assert!(!flag_of(&session.ipc(), "mover", "focused"));
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// The left pointer button.
const BUTTON_LEFT: u32 = 0x110;

/// Drags the window of `app` from its middle to `to` with `Super` held and the left button, in ten steps.
fn super_drag(session: &Gnoblin, keys: &mut Typist, pointer: &mut Pointer, app: &str, to: (u32, u32)) {
    let window = window_of(session, app).expect("the window");
    let (x, y) = (
        (window.x + window.width / 2.0) as u32,
        (window.y + window.height / 2.0) as u32,
    );
    pointer.move_to(x, y);
    keys.hold_super();
    pointer.button(BUTTON_LEFT, true);
    for step in 1..=10_i64 {
        let along = |a: u32, b: u32| (i64::from(a) + (i64::from(b) - i64::from(a)) * step / 10) as u32;
        pointer.move_to(along(x, to.0), along(y, to.1));
    }
    pointer.button(BUTTON_LEFT, false);
    keys.release_super();
}

#[test]
fn a_window_dragged_to_the_other_output_moves_there_and_only_the_outer_edges_tile() {
    // gnoblin-lxk5: a titlebar drag or a Super+drag from NESTED-1 to NESTED-2 tiled the window to NESTED-1's right half. The drag kept the
    // window inside the output it started on, and the edge NESTED-1 shares with NESTED-2 tiled as a screen edge.
    let mut two = start(DECLARED);
    let session = &mut two.session;
    let mut pointer = Pointer::connect(&session.wayland_privileged(), LAYOUT);
    let _traveller = open_on(session, &mut pointer, 0, "traveller");
    let floating = window_of(session, "traveller").expect("the window");

    // By its titlebar, to the middle of NESTED-2: the window is there, at its own size.
    super::desktop_windows::drag_titlebar(session, &mut pointer, "traveller", (OUTPUT.0 + 400, 300));
    session.wait_for("the window is on NESTED-2 at its floating size", |session| {
        window_of(session, "traveller").is_some_and(|window| {
            window.x >= f64::from(OUTPUT.0)
                && window.x + window.width <= f64::from(LAYOUT.0)
                && (window.width, window.height) == (floating.width, floating.height)
        })
    });
    // It joined the workspace NESTED-2 shows: NESTED-1 showing another workspace leaves it shown.
    pointer.move_to(OUTPUT.0 / 2, OUTPUT.1 / 2);
    let mut keys = Typist::connect(&session.wayland());
    keys.super_plus(KEY_3);
    let mut panel = Panel::connect(&session.wayland_privileged());
    wait_active(session, &mut panel, "Super+3 shows code on NESTED-1", "code");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(shown(session, "traveller"), "the window went with web, on NESTED-2");
    keys.super_plus(KEY_1);
    wait_active(session, &mut panel, "Super+1 shows main again", "main");

    // With Super, back across the shared edge to the middle of NESTED-1.
    super_drag(session, &mut keys, &mut pointer, "traveller", (OUTPUT.0 / 2, 300));
    session.wait_for("the window is back on NESTED-1 at its floating size", |session| {
        window_of(session, "traveller").is_some_and(|window| {
            window.x + window.width <= f64::from(OUTPUT.0)
                && (window.width, window.height) == (floating.width, floating.height)
        })
    });

    // A drop on the right edge of NESTED-2, an outer edge of the layout, tiles the window to NESTED-2's right half.
    super::desktop_windows::drag_titlebar(session, &mut pointer, "traveller", (LAYOUT.0 - 1, 300));
    session.wait_for(
        "a drop on the outer right edge tiles to NESTED-2's right half",
        |session| {
            window_of(session, "traveller").is_some_and(|window| {
                window.x >= f64::from(OUTPUT.0 + OUTPUT.0 / 2) - 8.0
                    && window.x + window.width <= f64::from(LAYOUT.0) + 0.5
                    && window.width > floating.width
                    && window.height >= f64::from(OUTPUT.1) * 0.8
            })
        },
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Where on the layout the buffer that shows the text `text` (its `label`) is: each node's place is relative to its parent, so the
/// places up to the root add up.
fn painted_at(session: &Gnoblin, text: &str) -> Option<(f64, f64)> {
    let nodes = snapshot(&session.ipc());
    let number = |node: &gnoblin_proto::tree::snapshot_node::Properties, key: &str| {
        node.props
            .iter()
            .find(|prop| prop.key == key)
            .map_or(0.0, |prop| prop.value_double)
    };
    let canvas = nodes.iter().find(|node| {
        node.class == "buffer"
            && node
                .props
                .iter()
                .any(|prop| prop.key == "label" && prop.value_text == text)
    })?;
    let (mut x, mut y) = (number(canvas, "x"), number(canvas, "y"));
    let mut at = canvas.parent;
    for _ in 0..nodes.len() {
        let Some(node) = nodes.iter().find(|held| held.id == at) else {
            break;
        };
        x += number(node, "x");
        y += number(node, "y");
        if node.parent == at {
            break;
        }
        at = node.parent;
    }
    Some((x, y))
}

#[test]
fn the_alert_of_a_window_that_stopped_answering_opens_on_the_output_the_window_is_on() {
    // gnoblin-wtvf: the alert for a stopped window on NESTED-2 opened on NESTED-1.
    let mut two = start(&format!(
        "{DECLARED}window-management {{\n    check-alive-timeout 800\n}}\n"
    ));
    let session = &mut two.session;
    let mut pointer = Pointer::connect(&session.wayland_privileged(), LAYOUT);
    // The client reads none of its events once its window is up, so it answers no ping. The alert may take the keyboard as soon as
    // the window is placed, so the window is not waited on to have it.
    let _stuck = place_on(session, &mut pointer, OUTPUT.0, "Stuck");
    let window = window_of(session, "Stuck").expect("the window");
    assert!(window.x >= f64::from(OUTPUT.0), "the window is on NESTED-2: {window:?}");
    let mut at = None;
    session.wait_for("the alert opened", |session| {
        at = painted_at(session, "Stuck is not responding");
        at.is_some()
    });
    let (x, _) = at.expect("the alert");
    assert!(
        x >= f64::from(OUTPUT.0) && x < f64::from(LAYOUT.0),
        "the alert is on NESTED-2, with its window: it is at x {x}"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn the_windows_of_an_output_that_moves_and_moves_back_come_back_to_their_place() {
    // gnoblin-fqof: NESTED-2 moved to y=200 took its windows down; moved back to y=0 it left them 200 px down.
    let mut two = start(DECLARED);
    let session = &mut two.session;
    let mut pointer = Pointer::connect(&session.wayland_privileged(), LAYOUT);
    let _mover = open_on(session, &mut pointer, OUTPUT.0, "rider");
    let before = window_of(session, "rider").expect("the window");
    assert!(before.x >= f64::from(OUTPUT.0), "the window is on NESTED-2: {before:?}");
    let (w, h) = (f64::from(OUTPUT.0), f64::from(OUTPUT.1));

    session
        .home()
        .write("config/gnoblin/config.kdl", &config_at(200, DECLARED));
    session.wait_for("NESTED-2 is 200 px down", |session| {
        screens(session)
            == [
                ("NESTED-1".to_owned(), 0.0, 0.0, w, h),
                ("NESTED-2".to_owned(), w, 200.0, w, h),
            ]
    });
    session.wait_for(
        "the window went down with NESTED-2, at the same place on it",
        |session| {
            window_of(session, "rider").is_some_and(|window| {
                (window.x - before.x).abs() < 0.5
                    && (window.y - (before.y + 200.0)).abs() < 0.5
                    && (window.width, window.height) == (before.width, before.height)
            })
        },
    );

    session.home().write("config/gnoblin/config.kdl", &config(DECLARED));
    session.wait_for("NESTED-2 is back at y 0", |session| {
        screens(session)
            == [
                ("NESTED-1".to_owned(), 0.0, 0.0, w, h),
                ("NESTED-2".to_owned(), w, 0.0, w, h),
            ]
    });
    session.wait_for("the window is back at the place it had", |session| {
        window_of(session, "rider").is_some_and(|window| {
            (window.x - before.x).abs() < 0.5
                && (window.y - before.y).abs() < 0.5
                && (window.width, window.height) == (before.width, before.height)
        })
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}
