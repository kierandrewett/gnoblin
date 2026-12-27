//! The window management of the bundled plugins, driven the way a person drives it: real windows, a virtual pointer and keyboard, and
//! what the compositor's tree then holds (where each window is, which is on top, which has the keyboard). The tree is read rather than
//! a picture of the output: a capture of the headless output is not reliable after a partial redraw (gnoblin-kwcs).

use crate::support::native_plugin::{Gnoblin, Home, Launch, Pointer, Prefix, Typist};
use crate::support::{Mapper, Window, flag_of, scene, snapshot};
use gnoblin_proto::tree::snapshot_node::Properties;
use std::time::{Duration, Instant};

use super::bundled_plugins::FOUR;
use super::client_dnd::placed;
use super::request_drags::Gtk4Demo;

/// The evdev codes of the keys the tests press.
const KEY_ESCAPE: u32 = 1;
const KEY_1: u32 = 2;
const KEY_2: u32 = 3;
const KEY_3: u32 = 4;
const KEY_5: u32 = 6;
const KEY_Q: u32 = 16;
const KEY_ENTER: u32 = 28;
const KEY_H: u32 = 35;
const KEY_Z: u32 = 44;
const KEY_SPACE: u32 = 57;
const KEY_F7: u32 = 65;
const KEY_F8: u32 = 66;
const KEY_UP: u32 = 103;
const KEY_LEFT: u32 = 105;
const KEY_RIGHT: u32 = 106;
const KEY_DOWN: u32 = 108;

/// The left pointer button.
const BUTTON_LEFT: u32 = 0x110;
/// The right pointer button.
const BUTTON_RIGHT: u32 = 0x111;

/// The size of the headless output.
pub(super) const SCREEN: (u32, u32) = (1024, 768);

/// What a session's `config.kdl` holds for clients the test does not dispatch: the compositor does not ping. A test's window is a
/// client the test thread reads from only when it asks it something, so its pings go unanswered; once the session has run for the
/// check-alive timeout (5 s, which a loaded machine reaches in any of these tests) the window is marked unresponsive and the alerts
/// plugin opens its not-responding alert, which takes the keyboard from the menu or the keyboard mode under test.
pub(super) const NO_PINGS: &str = "window-management {\n    check-alive-timeout 0\n}\n";

/// Starts the session with the bundled plugins and the workspaces `1` to `4`, and waits until it serves. The prefix is the session's
/// install: keep it for the session's life, bound before the session so it is dropped after it.
fn start() -> (Prefix, Gnoblin) {
    start_with("")
}

/// [`start`], with `extra` appended to `config.kdl` (a `window-state` block, say). A bundled plugin that has a section loads after
/// the bundled plugins that have none, so the last plugins to run are `workspace-switcher` and `window-state`, not `media-keys`.
fn start_with(extra: &str) -> (Prefix, Gnoblin) {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    home.write("config/gnoblin/config.kdl", &format!("{NO_PINGS}{FOUR}{extra}"));
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    for plugin in ["media-keys", "window-state", "workspace-switcher"] {
        session.wait_log(&format!("the plugin {plugin} runs"), |line| {
            line.contains(&format!("the plugin {plugin} runs from "))
        });
    }
    (prefix, session)
}

/// The window of `app` as the compositor holds it.
pub(super) fn window_of(session: &Gnoblin, app: &str) -> Option<Window> {
    scene(&session.ipc()).into_iter().find(|window| window.app_id == app)
}

/// How long a framed window's rectangle holds before [`open`] takes it as placed.
const PLACED_HOLDS: Duration = Duration::from_millis(300);
/// How long it holds at 0,0, where the window policy puts the first window of a session and where every new window is before it is placed.
const PLACED_AT_ORIGIN_HOLDS: Duration = Duration::from_millis(1500);

/// Maps one window of `app` from a client of its own that asks for the desktop's titlebar, and waits until the tree holds it placed.
///
/// A new window is in the tree at 0,0 with the size it committed before the window policy places it, a turn or more later, and its
/// titlebar is drawn in a turn of its own: a test that read the window as soon as it had a size could aim at a titlebar that then moved
/// 200 pixels away. The window is placed once it has its titlebar and its rectangle has held for [`PLACED_HOLDS`], or for
/// [`PLACED_AT_ORIGIN_HOLDS`] at 0,0.
pub(super) fn open(session: &mut Gnoblin, app: &str, size: (i32, i32)) -> Mapper {
    let mut client = Mapper::connect(&session.wayland()).requesting_server_side();
    client.map_window_sized(app, app, size.0, size.1);
    let mut held: Option<(Rect4, Instant)> = None;
    session.wait_for(
        &format!("{app} is placed: framed, at a rectangle that holds"),
        |session| {
            let Some(window) = window_of(session, app).filter(|window| window.width > 0.0) else {
                held = None;
                return false;
            };
            let rect = (window.x, window.y, window.width, window.height);
            let since = match held {
                Some((before, since)) if before == rect => since,
                _ => Instant::now(),
            };
            held = Some((rect, since));
            let holds = if (window.x, window.y) == (0.0, 0.0) {
                PLACED_AT_ORIGIN_HOLDS
            } else {
                PLACED_HOLDS
            };
            since.elapsed() >= holds && titlebar_of(session, app).is_some()
        },
    );
    client
}

/// Waits until the window of `app` has the keyboard.
pub(super) fn wait_focused(session: &mut Gnoblin, app: &str) {
    session.wait_for(&format!("{app} has the keyboard"), |session| {
        flag_of(&session.ipc(), app, "focused")
    });
}

/// Each window's parent node and place among its siblings, by app id: the stacking order the tree holds, back to front within a parent.
fn stacking(session: &Gnoblin) -> Vec<(String, u64, i64)> {
    snapshot(&session.ipc())
        .into_iter()
        .filter(|node| node.class == "window")
        .map(|node| (node.app_id, node.parent, node.index))
        .collect()
}

/// The windows' app ids in the order the tree draws them, back to front: the windows that have a parent by their place among its
/// siblings, then the parentless windows, which the tree draws above everything under the root, in the order they were made.
pub(super) fn draw_order(session: &Gnoblin) -> Vec<String> {
    let mut windows: Vec<_> = snapshot(&session.ipc())
        .into_iter()
        .filter(|node| node.class == "window")
        .map(|node| {
            let place = if node.parent == 0 {
                (1, node.id as i64)
            } else {
                (0, node.index)
            };
            (place, node.app_id)
        })
        .collect();
    windows.sort();
    windows.into_iter().map(|(_, app)| app).collect()
}

#[test]
fn new_windows_do_not_land_on_one_another() {
    // gnoblin-sn3p: ten terminals opened one after another all landed on one rectangle. A window is placed before its titlebar exists,
    // so its frame's corner sat a titlebar away from the corner of the one before, and the check for a taken corner never matched.
    let (_prefix, mut session) = start();
    let apps = ["one", "two", "three", "four", "five", "six"];
    let mut clients = Vec::new();
    for app in apps {
        clients.push(open(&mut session, app, (700, 500)));
    }
    let windows = scene(&session.ipc());
    for (at, first) in windows.iter().enumerate() {
        for second in &windows[at + 1..] {
            assert!(
                (first.x - second.x).abs() >= 16.0 || (first.y - second.y).abs() >= 16.0,
                "{} at ({}, {}) and {} at ({}, {}) are on one another: {windows:?}",
                first.app_id,
                first.x,
                first.y,
                second.app_id,
                second.x,
                second.y
            );
        }
    }
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_window_that_opens_focused_is_on_top() {
    // gnoblin-sn3p reported the first of ten windows drawn on top while the newest held the keyboard. The tree puts the window that
    // opens focused last under the root, above one a person clicked before; this keeps it so.
    let (_prefix, mut session) = start();
    let _first = open(&mut session, "first", (600, 450));
    let _second = open(&mut session, "second", (600, 450));
    wait_focused(&mut session, "second");
    // A click on the first window focuses and raises it.
    let first = window_of(&session, "first").expect("the first window");
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    pointer.move_to((first.x + 20.0) as u32, (first.y + 20.0) as u32);
    pointer.click(BUTTON_LEFT);
    wait_focused(&mut session, "first");

    let _third = open(&mut session, "third", (600, 450));
    wait_focused(&mut session, "third");
    session.wait_for("the window that opened focused is on top of the others", |session| {
        draw_order(session).last().map(String::as_str) == Some("third")
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_click_on_the_titlebar_of_a_window_under_another_focuses_and_raises_it() {
    // gnoblin-jk6h: a left click on another window's titlebar neither focused nor raised it; typing went on to the window before. The
    // titlebar is the window-frames plugin's, and the stock focus policy runs in another plugin's toolkit.
    let (_prefix, mut session) = start();
    let _under = open(&mut session, "under", (600, 450));
    let _top = open(&mut session, "top", (600, 450));
    wait_focused(&mut session, "top");
    let mut at = None;
    session.wait_for("the lower window has a titlebar", |session| {
        at = titlebar_of(session, "under");
        at.is_some()
    });
    let (x, y) = at.expect("the titlebar");
    let top = window_of(&session, "top").expect("the top window");
    assert!(
        !(x >= top.x - 8.0 && x <= top.x + top.width + 8.0 && y >= top.y - 40.0 && y <= top.y + top.height + 8.0),
        "the spot ({x}, {y}) on the lower window's titlebar is clear of the top window's frame: {top:?}"
    );
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    pointer.move_to(x as u32, y as u32);
    pointer.click(BUTTON_LEFT);
    wait_focused(&mut session, "under");
    session.wait_for("the window clicked by its titlebar is on top", |session| {
        let order = stacking(session);
        let place = |app: &str| {
            order
                .iter()
                .find(|(held, _, _)| held == app)
                .map(|(_, parent, index)| (*parent, *index))
        };
        matches!((place("under"), place("top")), (Some((a, under)), Some((b, top))) if a == b && under > top)
    });
    assert!(!flag_of(&session.ipc(), "top", "focused"));
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Opens `under` and then `top` over it, waits until `top` has the keyboard, and clicks the part of `under` that `top` leaves exposed.
/// Returns the two windows' clients and the pointer: a window closes when its client is dropped.
fn click_the_window_under_another(session: &mut Gnoblin) -> (Mapper, Mapper, Pointer) {
    let under_client = open(session, "under", (600, 450));
    let top_client = open(session, "top", (600, 450));
    wait_focused(session, "top");
    session.wait_for("the window that opened last is on top", |session| {
        draw_order(session).last().map(String::as_str) == Some("top")
    });
    let under = window_of(session, "under").expect("the lower window");
    let top = window_of(session, "top").expect("the top window");
    let (x, y) = (under.x + 20.0, under.y + 20.0);
    assert!(
        x < top.x - 8.0 || y < top.y - 40.0,
        "the spot ({x}, {y}) of the lower window is clear of the top window's frame: {top:?}"
    );
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    pointer.move_to(x as u32, y as u32);
    pointer.click(BUTTON_LEFT);
    (under_client, top_client, pointer)
}

#[test]
fn with_window_state_a_new_window_takes_the_keyboard_and_a_click_focuses_and_raises_under_raise_on_click() {
    // Click-to-focus and raise are window-state's focus policy, not the compositor's: the replacement of the wayland tests that set the
    // compositor's own `focus_new_windows` and `raise_on_click`.
    let (_prefix, mut session) =
        start_with("window-state {\n    focus-new-windows \"allow\"\n    raise-on-click true\n}\n");
    let _windows = click_the_window_under_another(&mut session);
    wait_focused(&mut session, "under");
    session.wait_for("the clicked window is raised", |session| {
        draw_order(session).last().map(String::as_str) == Some("under")
    });
    assert!(!flag_of(&session.ipc(), "top", "focused"));
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn with_raise_on_click_false_a_click_focuses_the_window_without_raising_it() {
    let (_prefix, mut session) = start_with("window-state {\n    raise-on-click false\n}\n");
    let _windows = click_the_window_under_another(&mut session);
    wait_focused(&mut session, "under");
    // A raise lands in the turn of the focus or the one after it.
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        draw_order(&session).last().map(String::as_str),
        Some("top"),
        "raise-on-click false, so the click did not raise the lower window"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn with_no_plugin_a_new_window_takes_no_keyboard_and_a_click_neither_focuses_nor_raises() {
    // Gnoblin has no built-in focus or raise: with no plugin (a prefix with none installed) windows sit at the origin, unfocused, and a
    // click is only the client's.
    let prefix = Prefix::new();
    let home = Home::new();
    home.write("config/gnoblin/config.kdl", NO_PINGS);
    let mut session = Gnoblin::launch(home, Launch::compositor(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    let mut big = Mapper::connect(&session.wayland());
    let big_keys = big.keyboard();
    big.map_window_sized("big", "big", 600, 450);
    let mut small = Mapper::connect(&session.wayland());
    let small_keys = small.keyboard();
    small.map_window_sized("small", "small", 200, 150);
    session.wait_for("both windows are mapped", |session| {
        ["big", "small"]
            .iter()
            .all(|app| window_of(session, app).is_some_and(|window| window.width > 0.0))
    });
    let before = draw_order(&session);
    // Both windows are at the origin: (500, 400) is on the big window only.
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    pointer.move_to(500, 400);
    pointer.click(BUTTON_LEFT);
    std::thread::sleep(Duration::from_millis(1500));
    big.roundtrip();
    small.roundtrip();
    for (app, keys) in [("big", &big_keys), ("small", &small_keys)] {
        assert!(!keys.holding(), "no plugin, so {app} was never given the keyboard");
        assert!(
            !flag_of(&session.ipc(), app, "focused"),
            "no plugin, so {app} is not focused"
        );
    }
    assert_eq!(draw_order(&session), before, "no plugin, so the click raised nothing");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn closing_the_focused_window_gives_the_keyboard_to_another_window_of_its_workspace() {
    // gnoblin-81rw: after the focused window closed, no window had the keyboard.
    let (_prefix, mut session) = start();
    let mut first_client = open(&mut session, "first", (500, 400));
    let mut second = open(&mut session, "second", (500, 400));
    wait_focused(&mut session, "second");
    second.close_window(0);
    session.wait_for("the closed window left the tree", |session| {
        window_of(session, "second").is_none()
    });
    wait_focused(&mut session, "first");

    // A window focused by a click, then closed, hands the keyboard on too.
    let _third = open(&mut session, "third", (500, 400));
    wait_focused(&mut session, "third");
    let first = window_of(&session, "first").expect("the first window");
    let third = window_of(&session, "third").expect("the third window");
    // A spot on the first window's content that the third does not cover.
    let spot = if first.x + 20.0 < third.x {
        (first.x + 10.0, first.y + first.height / 2.0)
    } else {
        (first.x + first.width / 2.0, first.y + first.height - 10.0)
    };
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    pointer.move_to(spot.0 as u32, spot.1 as u32);
    pointer.click(BUTTON_LEFT);
    wait_focused(&mut session, "first");
    first_client.close_window(0);
    session.wait_for("the first window left the tree", |session| {
        window_of(session, "first").is_none()
    });
    wait_focused(&mut session, "third");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn the_launcher_gives_the_keyboard_back_when_it_closes() {
    // gnoblin-x5wt: after Escape, or a launch, typing went nowhere until a click.
    let (_prefix, mut session) = start();
    let _window = open(&mut session, "typing", (600, 450));
    wait_focused(&mut session, "typing");
    let mut keys = Typist::connect(&session.wayland());

    // Escape closes the launcher, and the window that had the keyboard has it again.
    keys.super_plus(KEY_SPACE);
    session.wait_for("the launcher takes the keyboard", |session| {
        !flag_of(&session.ipc(), "typing", "focused")
    });
    keys.tap(KEY_ESCAPE);
    wait_focused(&mut session, "typing");

    // So does Return on a command that does not exist.
    keys.super_plus(KEY_SPACE);
    session.wait_for("the launcher takes the keyboard again", |session| {
        !flag_of(&session.ipc(), "typing", "focused")
    });
    keys.tap(KEY_Z);
    keys.tap(KEY_Q);
    keys.tap(KEY_ENTER);
    wait_focused(&mut session, "typing");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// The number property `key` of `node`, 0 when it does not carry it.
fn number(node: &Properties, key: &str) -> f64 {
    node.props
        .iter()
        .find(|prop| prop.key == key)
        .map_or(0.0, |prop| prop.value_double)
}

/// The `label` of a node: what a plugin's `buffer` shows, as text (a menu item, a button's icon name, a hint).
pub(super) fn label_prop(node: &Properties) -> String {
    node.props
        .iter()
        .find(|prop| prop.key == "label")
        .map(|prop| prop.value_text.clone())
        .unwrap_or_default()
}

/// Whether the plugin marked `node` as under the pointer: its `tags` hold `hover`.
pub(super) fn hovered(node: &Properties) -> bool {
    node.props
        .iter()
        .any(|prop| prop.key == "tags" && prop.value_texts.iter().any(|tag| tag == "hover"))
}

/// Whether `node` hangs, at any depth, from `ancestor`.
pub(super) fn is_under(nodes: &[Properties], node: &Properties, ancestor: u64) -> bool {
    let mut at = node.parent;
    for _ in 0..nodes.len() {
        if at == ancestor {
            return true;
        }
        match nodes.iter().find(|held| held.id == at) {
            Some(held) if held.parent != at => at = held.parent,
            _ => return false,
        }
    }
    false
}

/// Where the node `node` is on the output: each node's place is relative to its parent, so the places up to the root add up.
pub(super) fn place_on_output(nodes: &[Properties], node: &Properties) -> (f64, f64) {
    let (mut x, mut y) = (number(node, "x"), number(node, "y"));
    let mut at = node.parent;
    for _ in 0..nodes.len() {
        let Some(held) = nodes.iter().find(|held| held.id == at) else {
            break;
        };
        x += number(held, "x");
        y += number(held, "y");
        if held.parent == at {
            break;
        }
        at = held.parent;
    }
    (x, y)
}

/// The buffer under the window of `app` that shows the icon `icon` (a titlebar button: its `label` is the icon's name), and its
/// rectangle on the output.
pub(super) fn button_of(session: &Gnoblin, app: &str, icon: &str) -> Option<(Properties, (f64, f64, f64, f64))> {
    let window = window_of(session, app)?.id;
    let nodes = snapshot(&session.ipc());
    let canvas = nodes
        .iter()
        .find(|node| node.class == "buffer" && label_prop(node) == icon && is_under(&nodes, node, window))?
        .clone();
    let (x, y) = place_on_output(&nodes, &canvas);
    let rect = (x, y, number(&canvas, "width"), number(&canvas, "height"));
    Some((canvas, rect))
}

/// The middle of a rectangle, as pointer coordinates.
fn middle(rect: (f64, f64, f64, f64)) -> (u32, u32) {
    ((rect.0 + rect.2 / 2.0) as u32, (rect.1 + rect.3 / 2.0) as u32)
}

/// Whether the window of `app` fills the work area of the headless output.
fn fills(session: &Gnoblin, app: &str) -> bool {
    window_of(session, app)
        .is_some_and(|window| window.width >= f64::from(SCREEN.0) * 0.9 && window.height >= f64::from(SCREEN.1) * 0.8)
}

#[test]
fn the_maximise_button_fills_the_work_area_and_shows_where_the_pointer_is() {
    // The titlebar's maximise button wrote the flag alone: the window stayed its size. It now asks the window policy, as a client's
    // request does, and a button the pointer is over is drawn with a round fill behind its icon (the plugin tags it `hover`).
    let (_prefix, mut session) = start();
    let _window = open(&mut session, "big", (500, 400));
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    let mut maximise = None;
    session.wait_for("the titlebar has a maximise button", |session| {
        maximise = button_of(session, "big", "window-maximize-symbolic");
        maximise.is_some()
    });
    let (canvas, rect) = maximise.expect("the maximise button");
    assert!(!hovered(&canvas), "no fill before the pointer is over it");
    let (x, y) = middle(rect);
    pointer.move_to(x, y);
    session.wait_for("the button under the pointer is drawn with its hover fill", |session| {
        button_of(session, "big", "window-maximize-symbolic").is_some_and(|(canvas, _)| hovered(&canvas))
    });
    pointer.click(BUTTON_LEFT);
    session.wait_for("the maximised window fills the work area", |session| {
        flag_of(&session.ipc(), "big", "maximised") && fills(session, "big")
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Whether the window node of `app` is shown: its `visible` is not false (true is the default and is not carried).
fn shown(session: &Gnoblin, app: &str) -> bool {
    snapshot(&session.ipc())
        .iter()
        .filter(|node| node.class == "window" && node.app_id == app)
        .any(|node| node.props.iter().all(|prop| prop.key != "visible" || prop.value_bool))
}

#[test]
fn a_minimised_window_is_gone_until_super_shift_h_brings_it_back() {
    // Minimise left nothing to bring the window back with. A minimised window is not drawn and takes no press: a click where it was
    // lands on the window under it. Super+Shift+H brings it back with the keyboard.
    let (_prefix, mut session) = start();
    let _under = open(&mut session, "under", (700, 550));
    let _top = open(&mut session, "top", (500, 400));
    wait_focused(&mut session, "top");
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    let mut minimise = None;
    session.wait_for("the titlebar has a minimise button", |session| {
        minimise = button_of(session, "top", "window-minimize-symbolic");
        minimise.is_some()
    });
    let (x, y) = middle(minimise.expect("the minimise button").1);
    pointer.move_to(x, y);
    pointer.click(BUTTON_LEFT);
    session.wait_for("the minimise button minimises the window", |session| {
        flag_of(&session.ipc(), "top", "minimised")
    });
    session.wait_for("the minimised window is not drawn", |session| !shown(session, "top"));
    session.wait_for("the minimised window has let the keyboard go", |session| {
        !flag_of(&session.ipc(), "top", "focused")
    });

    // A press where the hidden window was goes to the one under it.
    let (top, under) = (
        window_of(&session, "top").expect("top"),
        window_of(&session, "under").expect("under"),
    );
    // The middle of where the two windows overlap: the hidden one was on top there.
    let (left, right) = (top.x.max(under.x), (top.x + top.width).min(under.x + under.width));
    let (upper, lower) = (top.y.max(under.y), (top.y + top.height).min(under.y + under.height));
    assert!(
        right - left > 20.0 && lower - upper > 20.0,
        "the hidden window lies over the other one: {top:?} {under:?}"
    );
    let spot = (((left + right) / 2.0) as u32, ((upper + lower) / 2.0) as u32);
    pointer.move_to(spot.0, spot.1);
    pointer.click(BUTTON_LEFT);
    wait_focused(&mut session, "under");
    assert!(
        flag_of(&session.ipc(), "top", "minimised"),
        "the press did not land on the hidden window"
    );

    // Super+Shift+H brings it back, with the keyboard.
    let mut keys = Typist::connect(&session.wayland());
    keys.super_shift_plus(KEY_H);
    session.wait_for("Super+Shift+H brings the window back", |session| {
        !flag_of(&session.ipc(), "top", "minimised") && shown(session, "top")
    });
    wait_focused(&mut session, "top");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// The theme cursor the plugin shows over the desktop: the seat's `cursor_shape`, empty for none.
pub(super) fn cursor_shape(session: &Gnoblin) -> String {
    snapshot(&session.ipc())
        .into_iter()
        .filter(|node| node.class == "seat")
        .flat_map(|node| node.props)
        .find(|prop| prop.key == "cursor_shape")
        .map(|prop| prop.value_text)
        .unwrap_or_default()
}

#[test]
fn a_window_is_resized_from_its_edges_and_corners_with_the_resize_cursor() {
    // The desktop made no resize handles, so a window's edges did nothing. Its right edge and bottom-right corner now resize it, and
    // the pointer over a handle shows the resize cursor of its side. The handles keep to the edges the window shows, which are the
    // size its client drew, so the client draws each size it is asked for (`answer_in_cells` with cells of one pixel), as every
    // client does: a client that never drew the new size would keep the handles at the old edges.
    let (_prefix, mut session) = start();
    let mut client = open(&mut session, "edges", (400, 300));
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    let before = window_of(&session, "edges").expect("the window");
    let right = (
        (before.x + before.width + 2.0) as u32,
        (before.y + before.height / 2.0) as u32,
    );
    pointer.move_to(right.0 - 30, right.1);
    pointer.move_to(right.0, right.1);
    session.wait_for("the right edge shows the resize cursor", |session| {
        cursor_shape(session) == "e-resize"
    });
    pointer.button(BUTTON_LEFT, true);
    for step in 1..=10 {
        pointer.move_to(right.0 + step * 10, right.1);
    }
    pointer.button(BUTTON_LEFT, false);
    // The whole drag, so the corner below is measured from where it ended: a wait for less let the window grow on after it.
    session.wait_for(
        "dragging the right edge widens the window by the 100 pixels the pointer went, and the client draws it",
        |session| {
            client.answer_in_cells(0, (1, 1));
            client
                .configured(0)
                .is_some_and(|(width, _)| f64::from(width) == before.width + 100.0)
                && window_of(session, "edges")
                    .is_some_and(|window| window.width == before.width + 100.0 && window.x == before.x)
        },
    );

    let before = window_of(&session, "edges").expect("the window");
    let corner = (
        (before.x + before.width + 2.0) as u32,
        (before.y + before.height + 2.0) as u32,
    );
    pointer.move_to(corner.0 - 30, corner.1 - 30);
    pointer.move_to(corner.0, corner.1);
    session.wait_for("the corner shows the diagonal resize cursor", |session| {
        cursor_shape(session) == "se-resize"
    });
    pointer.button(BUTTON_LEFT, true);
    for step in 1..=5 {
        pointer.move_to(corner.0 + step * 10, corner.1 + step * 10);
    }
    pointer.button(BUTTON_LEFT, false);
    session.wait_for("dragging the corner grows the window both ways", |session| {
        client.answer_in_cells(0, (1, 1));
        window_of(session, "edges")
            .is_some_and(|window| window.width >= before.width + 40.0 && window.height >= before.height + 40.0)
    });

    // Off the window, the cursor is the client's again.
    pointer.move_to(SCREEN.0 - 5, 5);
    session.wait_for("leaving the handle gives the cursor back", |session| {
        cursor_shape(session).is_empty()
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// The rectangle of the window of `app`: x, y, width, height.
pub(super) fn rect_of(session: &Gnoblin, app: &str) -> Option<(f64, f64, f64, f64)> {
    window_of(session, app).map(|window| (window.x, window.y, window.width, window.height))
}

#[test]
fn a_resize_handle_outside_the_window_takes_the_pointer_and_one_drag_resizes_it_by_exactly_that_much() {
    // The right handle reaches 20 pixels past the window's right side, outside its geometry, over the desktop. The pointer there is
    // the handle's: the client never hears the press, and a single 20-pixel move to the right widens the window by exactly 20 with
    // its left side held. A press past the handle's reach is not the handle's and resizes nothing. Over another window the handle
    // gives way (`window_frames::a_resize_handle_over_the_window_beside_it_gives_way_and_over_the_desktop_still_resizes`).
    let (_prefix, mut session) = start();
    let mut client = open(&mut session, "handles", (400, 300));
    wait_focused(&mut session, "handles");
    let heard = client.pointer();
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    let (x, y, width, height) = rect_of(&session, "handles").expect("the window");
    assert!(
        x + width + 60.0 <= f64::from(SCREEN.0),
        "the window leaves room on its right: {:?}",
        (x, y, width, height)
    );
    let on_handle = ((x + width + 3.0) as u32, (y + height / 2.0) as u32);
    pointer.move_to(on_handle.0 + 40, on_handle.1);
    pointer.move_to(on_handle.0, on_handle.1);
    session.wait_for("the right handle has the pointer", |session| {
        cursor_shape(session) == "e-resize"
    });
    let presses = heard.presses();
    pointer.button(BUTTON_LEFT, true);
    pointer.move_to(on_handle.0 + 20, on_handle.1);
    let grown = (x, y, width + 20.0, height);
    session.wait_for("one 20-pixel move widens the window by 20 to the right", |session| {
        rect_of(session, "handles") == Some(grown)
    });
    pointer.button(BUTTON_LEFT, false);
    let size = (grown.2 as i32, grown.3 as i32);
    session.wait_for("the client is configured to the new size", |_| {
        client.roundtrip();
        client.configured(0) == Some(size)
    });
    assert_eq!(
        heard.presses(),
        presses,
        "the handle took the press: the client never heard it"
    );
    assert!(!heard.over(), "the pointer never entered the client's surface");
    assert_eq!(
        rect_of(&session, "handles"),
        Some(grown),
        "the window stays where the drag left it, its left side held"
    );

    // Twenty-six pixels past the new right side is past the handle's twenty: the desktop has the pointer, and a press resizes nothing.
    let beyond = ((grown.0 + grown.2 + 26.0) as u32, on_handle.1);
    pointer.move_to(beyond.0, beyond.1);
    session.wait_for("past the handle the cursor is no handle's", |session| {
        cursor_shape(session).is_empty()
    });
    pointer.click(BUTTON_LEFT);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        rect_of(&session, "handles"),
        Some(grown),
        "a press past the handle resizes nothing"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Whether a buffer of a plugin shows `text`.
pub(super) fn shows(session: &Gnoblin, text: &str) -> bool {
    snapshot(&session.ipc())
        .iter()
        .any(|node| node.class == "buffer" && label_prop(node).contains(text))
}

/// What the keyboard mode shows while it moves, and while it resizes.
pub(super) const MOVE_HINT: &str = "Move: arrow keys";
const RESIZE_HINT: &str = "Resize: arrow keys";

/// Presses `key`, waits until the window of `app` changes, and checks that it has `expected`.
fn step_to(session: &mut Gnoblin, keys: &mut Typist, key: u32, app: &str, expected: (f64, f64, f64, f64)) {
    let before = rect_of(session, app);
    keys.tap(key);
    session.wait_for(&format!("{app} moves from {before:?}"), |session| {
        rect_of(session, app) != before
    });
    assert_eq!(rect_of(session, app), Some(expected), "{app} after the key");
}

#[test]
fn alt_f7_and_alt_f8_move_and_resize_a_window_with_the_keys_return_keeps_it_and_escape_puts_it_back() {
    // Alt+F7 moves the focused window with the arrow keys and Alt+F8 resizes it, 16 pixels a key. Return keeps the change, Escape puts
    // the window back where the mode found it, and either way the window has the keyboard again.
    let (_prefix, mut session) = start();
    let _window = open(&mut session, "keys", (400, 300));
    wait_focused(&mut session, "keys");
    let (x, _, width, height) = rect_of(&session, "keys").expect("the window");
    let mut keys = Typist::connect(&session.wayland());

    keys.alt_plus(KEY_F7);
    session.wait_for("Alt+F7 starts the move", |session| shows(session, MOVE_HINT));
    // The first key may also bring the titlebar onto the work area, so the steps after it are measured from where it left the window.
    let start = rect_of(&session, "keys");
    keys.tap(KEY_DOWN);
    session.wait_for("Down moves the window", |session| rect_of(session, "keys") != start);
    let (_, y, _, _) = rect_of(&session, "keys").expect("the window");
    assert_eq!(
        rect_of(&session, "keys"),
        Some((x, y, width, height)),
        "Down moves the window down only"
    );
    step_to(&mut session, &mut keys, KEY_RIGHT, "keys", (x + 16.0, y, width, height));
    step_to(
        &mut session,
        &mut keys,
        KEY_DOWN,
        "keys",
        (x + 16.0, y + 16.0, width, height),
    );
    keys.tap(KEY_ENTER);
    session.wait_for("Return ends the move", |session| !shows(session, MOVE_HINT));
    assert_eq!(
        rect_of(&session, "keys"),
        Some((x + 16.0, y + 16.0, width, height)),
        "Return keeps the place"
    );
    wait_focused(&mut session, "keys");

    let (x, y) = (x + 16.0, y + 16.0);
    keys.alt_plus(KEY_F8);
    session.wait_for("Alt+F8 starts the resize", |session| shows(session, RESIZE_HINT));
    step_to(&mut session, &mut keys, KEY_DOWN, "keys", (x, y, width, height + 16.0));
    step_to(
        &mut session,
        &mut keys,
        KEY_LEFT,
        "keys",
        (x, y, width - 16.0, height + 16.0),
    );
    step_to(&mut session, &mut keys, KEY_UP, "keys", (x, y, width - 16.0, height));
    keys.tap(KEY_ESCAPE);
    session.wait_for("Escape ends the resize and puts the size back", |session| {
        !shows(session, RESIZE_HINT) && rect_of(session, "keys") == Some((x, y, width, height))
    });
    wait_focused(&mut session, "keys");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Where to take the titlebar of the window of `app`: its title area, left of the buttons, at the height of the maximise (or restore)
/// button's middle.
pub(super) fn titlebar_of(session: &Gnoblin, app: &str) -> Option<(f64, f64)> {
    let window = window_of(session, app)?;
    let (_, rect) = button_of(session, app, "window-maximize-symbolic")
        .or_else(|| button_of(session, app, "window-restore-symbolic"))?;
    Some((window.x + 40.0, rect.1 + rect.3 / 2.0))
}

/// Whether the titlebar of the window of `app` is under the point `at` of the output.
fn titlebar_under(session: &Gnoblin, app: &str, at: (u32, u32)) -> bool {
    let Some(window) = window_of(session, app) else {
        return false;
    };
    let Some((_, bar)) = button_of(session, app, "window-maximize-symbolic")
        .or_else(|| button_of(session, app, "window-restore-symbolic"))
    else {
        return false;
    };
    let (x, y) = (f64::from(at.0), f64::from(at.1));
    (window.x..=window.x + window.width).contains(&x) && (bar.1..=bar.1 + bar.3).contains(&y)
}

/// Drags the titlebar of the window of `app` with the left button from where it is to `to`, in ten steps. Returns the origin the
/// window ends at if it follows the pointer all the way (a drop on a screen edge tiles it instead). The plugin applies the ten
/// moves one after another, after this returns: a test that reads the window's place waits until it is there.
///
/// A new window is drawn where it mapped before the window policy places it, and the window and its titlebar's buttons are read in
/// two snapshots, so the place is taken only from a read whose maximise (or restore) button lies across the window's width, above
/// it and on the output: a read across the placement would press where the window no longer is.
pub(super) fn drag_titlebar(session: &mut Gnoblin, pointer: &mut Pointer, app: &str, to: (u32, u32)) -> (f64, f64) {
    let mut from = None;
    let mut origin = (0.0, 0.0);
    session.wait_for(&format!("{app} has a titlebar on the output"), |session| {
        let Some(window) = window_of(session, app) else {
            return false;
        };
        let Some((_, button)) = button_of(session, app, "window-maximize-symbolic")
            .or_else(|| button_of(session, app, "window-restore-symbolic"))
        else {
            return false;
        };
        let (x, y) = (window.x + 40.0, button.1 + button.3 / 2.0);
        from = Some((x, y));
        origin = (window.x, window.y);
        button.0 >= window.x && button.0 + button.2 <= window.x + window.width && y < window.y && y >= 4.0
    });
    let (x, y) = from.expect("the titlebar");
    let (x, y) = (x as u32, y as u32);
    pointer.move_to(x, y);
    pointer.button(BUTTON_LEFT, true);
    for step in 1..=10_i64 {
        let along = |a: u32, b: u32| (i64::from(a) + (i64::from(b) - i64::from(a)) * step / 10) as u32;
        pointer.move_to(along(x, to.0), along(y, to.1));
    }
    pointer.button(BUTTON_LEFT, false);
    (
        origin.0 + f64::from(to.0) - f64::from(x),
        origin.1 + f64::from(to.1) - f64::from(y),
    )
}

#[test]
fn a_titlebar_dropped_on_a_screen_edge_tiles_the_window_and_a_drag_off_a_tiled_or_maximised_window_gives_its_size_back()
{
    // Edge snap is on by default: a titlebar drag is the window policy's move drag, so a drop on the left edge tiles the window to the
    // left half. Taken by its titlebar again, the tiled window goes back to the size it floated at, and so does a maximised one.
    let (_prefix, mut session) = start();
    // The first window is placed in the corner with its titlebar above the output; the second is placed clear of it.
    let _first = open(&mut session, "first", (200, 150));
    let _window = open(&mut session, "snap", (400, 300));
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    let floating = window_of(&session, "snap").expect("the window");

    drag_titlebar(&mut session, &mut pointer, "snap", (1, 300));
    session.wait_for("a drop on the left edge tiles the window to the left half", |session| {
        window_of(session, "snap").is_some_and(|window| {
            window.x <= 8.0
                && window.width > floating.width
                && window.width <= f64::from(SCREEN.0) / 2.0
                && window.height >= f64::from(SCREEN.1) * 0.8
        })
    });

    drag_titlebar(&mut session, &mut pointer, "snap", (500, 300));
    // The window follows the drag a step or two behind the pointer, so a window at its floating size may still be on its way: the drop
    // is done once its titlebar is under the point it was dropped at. Only then is the maximise button where the click goes.
    session.wait_for(
        "taken off the edge, the window has its floating size again, its titlebar where it was dropped",
        |session| {
            window_of(session, "snap").is_some_and(|window| {
                window.width == floating.width && window.height == floating.height && window.x > 8.0
            }) && titlebar_under(session, "snap", (500, 300))
        },
    );

    let mut maximise = None;
    session.wait_for("the titlebar has a maximise button", |session| {
        maximise = button_of(session, "snap", "window-maximize-symbolic");
        maximise.is_some()
    });
    let (x, y) = middle(maximise.expect("the maximise button").1);
    pointer.move_to(x, y);
    pointer.click(BUTTON_LEFT);
    session.wait_for("the window is maximised", |session| {
        flag_of(&session.ipc(), "snap", "maximised") && fills(session, "snap")
    });

    drag_titlebar(&mut session, &mut pointer, "snap", (600, 400));
    session.wait_for(
        "dragged off, the maximised window has its floating size again",
        |session| {
            !flag_of(&session.ipc(), "snap", "maximised")
                && window_of(session, "snap")
                    .is_some_and(|window| window.width == floating.width && window.height == floating.height)
        },
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// A rectangle: x, y, width, height.
type Rect4 = (f64, f64, f64, f64);

/// The rectangle on the output of the buffer that shows the text `label` and nothing else: an entry of an open menu.
fn label_of(session: &Gnoblin, label: &str) -> Option<Rect4> {
    let nodes = snapshot(&session.ipc());
    let canvas = nodes
        .iter()
        .find(|node| node.class == "buffer" && label_prop(node) == label)?;
    let (x, y) = place_on_output(&nodes, canvas);
    Some((x, y, number(canvas, "width"), number(canvas, "height")))
}

/// Whether the window menu is open: its Always on top entry is drawn.
fn menu_open(session: &Gnoblin) -> bool {
    label_of(session, "Always on top").is_some()
}

/// The rectangle on the output of the open window menu's card.
fn menu_card(session: &Gnoblin) -> Option<Rect4> {
    let nodes = snapshot(&session.ipc());
    let card = nodes.iter().find(|node| {
        node.class == "buffer"
            && node
                .props
                .iter()
                .any(|prop| prop.key == "name" && prop.value_text == "menu-card")
    })?;
    let (x, y) = place_on_output(&nodes, card);
    Some((x, y, number(card, "width"), number(card, "height")))
}

/// Right-clicks the titlebar of the window of `app` and waits for its menu.
pub(super) fn open_menu(session: &mut Gnoblin, pointer: &mut Pointer, app: &str, why: &str) {
    let mut at = None;
    session.wait_for(&format!("{app} has a titlebar"), |session| {
        at = titlebar_of(session, app);
        at.is_some()
    });
    let (x, y) = at.expect("the titlebar");
    pointer.move_to(x as u32, y as u32);
    pointer.click(BUTTON_RIGHT);
    session.wait_for(why, menu_open);
}

/// Clicks the entry `label` of the open menu, and waits until the menu has closed.
pub(super) fn choose(session: &mut Gnoblin, pointer: &mut Pointer, label: &str) {
    let mut rect = None;
    session.wait_for(&format!("the menu shows {label}"), |session| {
        rect = label_of(session, label);
        rect.is_some()
    });
    let (x, y) = middle(rect.expect("the entry"));
    pointer.move_to(x, y);
    pointer.click(BUTTON_LEFT);
    session.wait_for(&format!("{label} closes the menu"), |session| !menu_open(session));
}

/// Whether a transition is playing: the library holds a `tween` node while the compositor plays the tracks of a transition (a
/// workspace slide is one), and drops it once the compositor says they have all ended.
fn transition_playing(session: &Gnoblin) -> bool {
    snapshot(&session.ipc()).iter().any(|node| node.class == "tween")
}

/// Shows the workspace at `key`'s position with Super, and waits until the window of `app` is hidden, or (`back_at`) shown where it was
/// and the slide that brings it there is over. The tree holds a sliding window at rest from the start, while the compositor still
/// carries it across the output: a press during the slide lands where the window is passing.
fn switch(session: &mut Gnoblin, keys: &mut Typist, key: u32, app: &str, back_at: Option<Rect4>) {
    keys.super_plus(key);
    match back_at {
        Some(rest) => {
            session.wait_for(
                &format!("{app} is back at {rest:?} after Super+{}", key - 1),
                |session| shown(session, app) && rect_of(session, app) == Some(rest),
            );
            session.wait_for(&format!("the slide of Super+{} is over", key - 1), |session| {
                !transition_playing(session)
            });
        }
        None => session.wait_for(&format!("{app} is hidden after Super+{}", key - 1), |session| {
            !shown(session, app)
        }),
    }
}

#[test]
fn the_window_menu_opens_after_use_restores_opens_its_submenu_on_hover_and_moves_and_resizes_with_the_keys() {
    // The e2e run's row C7: after Always on top on and off, the menu's Minimise and Super+2/3/5/1, no window's menu opened. Row C8: a
    // maximised window's menu said Maximise and did nothing, the workspace list opened only with the Right key, Move and Resize were
    // always disabled.
    let (_prefix, mut session) = start();
    let _other = open(&mut session, "other", (300, 200));
    let _window = open(&mut session, "menu", (400, 300));
    wait_focused(&mut session, "menu");
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    let mut keys = Typist::connect(&session.wayland());

    open_menu(
        &mut session,
        &mut pointer,
        "menu",
        "a right click on the titlebar opens the menu",
    );
    choose(&mut session, &mut pointer, "Always on top");
    open_menu(&mut session, &mut pointer, "menu", "the menu opens after Always on top");
    choose(&mut session, &mut pointer, "Always on top");
    open_menu(
        &mut session,
        &mut pointer,
        "menu",
        "the menu opens after Always on top is off again",
    );
    choose(&mut session, &mut pointer, "Minimise");
    session.wait_for("Minimise hides the window", |session| {
        flag_of(&session.ipc(), "menu", "minimised") && !shown(session, "menu")
    });
    let other = rect_of(&session, "other").expect("the other window");
    switch(&mut session, &mut keys, KEY_2, "other", None);
    keys.super_plus(KEY_3);
    keys.super_plus(KEY_5);
    switch(&mut session, &mut keys, KEY_1, "other", Some(other));
    open_menu(
        &mut session,
        &mut pointer,
        "other",
        "another window's menu opens after the switches",
    );
    keys.tap(KEY_ESCAPE);
    session.wait_for("Escape closes the menu", |session| !menu_open(session));
    keys.super_shift_plus(KEY_H);
    session.wait_for("Super+Shift+H brings the window back", |session| {
        !flag_of(&session.ipc(), "menu", "minimised") && shown(session, "menu")
    });
    wait_focused(&mut session, "menu");
    let floating = rect_of(&session, "menu").expect("the window");

    open_menu(
        &mut session,
        &mut pointer,
        "menu",
        "the menu of the window it minimised opens",
    );
    choose(&mut session, &mut pointer, "Maximise");
    session.wait_for("Maximise fills the work area", |session| {
        flag_of(&session.ipc(), "menu", "maximised") && fills(session, "menu")
    });
    // A maximised window's menu has Restore, which gives the window its rectangle back.
    open_menu(
        &mut session,
        &mut pointer,
        "menu",
        "the menu opens on the maximised window",
    );
    choose(&mut session, &mut pointer, "Restore");
    session.wait_for("Restore gives the window its rectangle back", |session| {
        !flag_of(&session.ipc(), "menu", "maximised") && rect_of(session, "menu") == Some(floating)
    });

    // The pointer on Move to workspace opens its list without a press; Escape closes the list, then the menu.
    open_menu(&mut session, &mut pointer, "menu", "the menu opens a third time");
    let mut submenu = None;
    session.wait_for("the menu shows Move to workspace", |session| {
        submenu = label_of(session, "Move to workspace");
        submenu.is_some()
    });
    let entry = submenu.expect("the entry");
    let (x, y) = middle(entry);
    pointer.move_to(x, y);
    session.wait_for(
        "the pointer on Move to workspace opens the list of workspaces",
        |session| label_of(session, "Workspace 4").is_some(),
    );
    keys.tap(KEY_ESCAPE);
    session.wait_for("Escape closes the list", |session| {
        menu_open(session) && label_of(session, "Workspace 4").is_none()
    });
    // The pointer moving on along the same row (towards its check column) does not open the list the keyboard closed: the next
    // Escape closes the menu.
    pointer.move_to((entry.0 + 4.0) as u32, y);
    keys.tap(KEY_ESCAPE);
    session.wait_for("a second Escape closes the menu", |session| !menu_open(session));

    // Move and Resize start the keyboard modes: Return keeps the change, Escape puts it back.
    let (x, y, width, height) = floating;
    open_menu(&mut session, &mut pointer, "menu", "the menu opens for Move");
    choose(&mut session, &mut pointer, "Move");
    session.wait_for("Move starts the keyboard move", |session| shows(session, MOVE_HINT));
    session.wait_for("the keyboard move holds the keyboard", |session| {
        !flag_of(&session.ipc(), "menu", "focused")
    });
    step_to(&mut session, &mut keys, KEY_RIGHT, "menu", (x + 16.0, y, width, height));
    keys.tap(KEY_ENTER);
    session.wait_for("Return ends the move", |session| !shows(session, MOVE_HINT));
    assert_eq!(
        rect_of(&session, "menu"),
        Some((x + 16.0, y, width, height)),
        "Return keeps the place"
    );
    wait_focused(&mut session, "menu");

    open_menu(&mut session, &mut pointer, "menu", "the menu opens for Resize");
    choose(&mut session, &mut pointer, "Resize");
    session.wait_for("Resize starts the keyboard resize", |session| {
        shows(session, RESIZE_HINT)
    });
    session.wait_for("the keyboard resize holds the keyboard", |session| {
        !flag_of(&session.ipc(), "menu", "focused")
    });
    step_to(
        &mut session,
        &mut keys,
        KEY_DOWN,
        "menu",
        (x + 16.0, y, width, height + 16.0),
    );
    keys.tap(KEY_ESCAPE);
    session.wait_for("Escape ends the resize and puts the size back", |session| {
        !shows(session, RESIZE_HINT) && rect_of(session, "menu") == Some((x + 16.0, y, width, height))
    });
    wait_focused(&mut session, "menu");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// GTK 4 draws its own header bar. On the session's bus, as a person runs it, it hands a right click on the bar to the compositor
/// (`gtk_surface1.titlebar_gesture`): the window menu opens with its corner at the pointer. It opened none: std answered the gesture
/// with a `menu` request that only std's own listeners heard, not the plugin that draws the menu.
#[test]
fn a_right_click_on_a_gtk4_header_bar_opens_the_window_menu_at_the_pointer() {
    if !Gtk4Demo::installed() {
        return;
    }
    let (_prefix, mut session) = start();
    let demo = Gtk4Demo::start_on_the_bus(&session).expect("gtk4-demo starts");
    placed(&mut session, Gtk4Demo::APP_ON_THE_BUS);
    demo.assert_uses_gtk_shell();
    right_click_the_header_bar(&mut session, Gtk4Demo::APP_ON_THE_BUS);
}

/// With no bus, GTK 4 asks for the window menu itself when its header bar is right-clicked (`xdg_toplevel.show_window_menu`, with the
/// serial of the press): the menu opens at the pointer too.
#[test]
fn a_gtk4_header_bar_right_clicked_with_no_bus_asks_for_the_window_menu_at_the_pointer() {
    if !Gtk4Demo::installed() {
        return;
    }
    let (_prefix, mut session) = start();
    let _demo = Gtk4Demo::start(&session).expect("gtk4-demo starts");
    right_click_the_header_bar(&mut session, Gtk4Demo::APP);
}

/// Right-clicks the middle of the header bar of the GTK 4 window of `app`, checks that the window menu opens at the pointer, and closes
/// it with Escape.
fn right_click_the_header_bar(session: &mut Gnoblin, app: &str) {
    let window = placed(session, app);
    wait_focused(session, app);
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    // The middle of the header bar, away from its buttons, reached from its left as a hand comes to it.
    let at = ((window.x + window.width / 2.0) as u32, (window.y + 20.0) as u32);
    pointer.move_to(at.0 - 30, at.1);
    pointer.move_to(at.0, at.1);
    pointer.click(BUTTON_RIGHT);
    session.wait_for(
        &format!("the right click on the header bar of {app} opens the window menu"),
        menu_open,
    );
    let card = menu_card(session).expect("the menu's card");
    assert!(
        (card.0 - f64::from(at.0)).abs() <= 1.0 && (card.1 - f64::from(at.1)).abs() <= 1.0,
        "the menu of {app} opens at the pointer {at:?}: {card:?}"
    );
    let mut keys = Typist::connect(&session.wayland());
    keys.tap(KEY_ESCAPE);
    session.wait_for("Escape closes the menu", |session| !menu_open(session));
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// A menu opened from the keyboard has its first item chosen, so Alt+Space then Return runs it: the window is maximised.
#[test]
fn alt_space_then_return_runs_the_first_item_of_the_window_menu() {
    let (_prefix, mut session) = start();
    let _window = open(&mut session, "keys", (400, 300));
    wait_focused(&mut session, "keys");
    let mut keys = Typist::connect(&session.wayland());
    keys.alt_plus(KEY_SPACE);
    session.wait_for("Alt+Space opens the window menu", menu_open);
    keys.tap(KEY_ENTER);
    session.wait_for("Return runs Maximise, the first item, and closes the menu", |session| {
        !menu_open(session) && flag_of(&session.ipc(), "keys", "maximised") && fills(session, "keys")
    });
    wait_focused(&mut session, "keys");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn super_right_drag_holds_the_far_corner_whatever_size_the_client_draws_and_super_drag_unmaximises() {
    // gnoblin-06sn: a Super+right-drag from the top left resized the window from that corner, and a terminal that drew a size of whole
    // character cells kept the corner the drag wrote, so the bottom and right edges moved by what it took off (4 to 12 pixels). A
    // Super+drag on a maximised window did nothing.
    let (_prefix, mut session) = start();
    let _filler = open(&mut session, "filler", (300, 200));
    let mut client = open(&mut session, "cells", (400, 300));
    wait_focused(&mut session, "cells");
    // The window is placed under its titlebar a turn after it maps, clear of the first one.
    session.wait_for("cells is placed under its titlebar", |session| {
        titlebar_of(session, "cells").is_some() && rect_of(session, "cells").is_some_and(|rect| rect.1 > 0.0)
    });
    let (x, y, width, height) = rect_of(&session, "cells").expect("the window");
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    let mut keys = Typist::connect(&session.wayland());

    // From the top-left quarter: the top-left corner moves 44 to the right and 22 down.
    let press = ((x + 30.0) as u32, (y + 30.0) as u32);
    pointer.move_to(press.0, press.1);
    keys.hold_super();
    pointer.button(BUTTON_RIGHT, true);
    for step in 1..=11 {
        pointer.move_to(press.0 + 4 * step, press.1 + 2 * step);
    }
    let given = (x + 44.0, y + 22.0, width - 44.0, height - 22.0);
    session.wait_for("the drag moves the top-left corner", |session| {
        rect_of(session, "cells") == Some(given)
    });
    pointer.button(BUTTON_RIGHT, false);
    keys.release_super();
    session.wait_for("the client is configured to the size the drag gave it", |_| {
        client.roundtrip();
        client.configured(0) == Some((given.2 as i32, given.3 as i32))
    });
    // The client draws whole cells of 12 by 17, as a terminal does: 348 by 272 for 356 by 278.
    let drawn = (given.2 as i32 / 12 * 12, given.3 as i32 / 17 * 17);
    assert_eq!(drawn, (348, 272), "the cells round the size down");
    client.commit_geometry(0, (0, 0, drawn.0, drawn.1));
    let held = (
        x + width - f64::from(drawn.0),
        y + height - f64::from(drawn.1),
        f64::from(drawn.0),
        f64::from(drawn.1),
    );
    session.wait_for(
        "the window has the client's size, its bottom-right corner where it was",
        |session| rect_of(session, "cells") == Some(held),
    );

    // Maximised by the client, the window is taken by a Super+drag: it goes back to the size it floated at, held at the press at the
    // same share of its width and height, and moves with the pointer.
    client.maximize(0);
    session.wait_for("the window is maximised", |session| {
        flag_of(&session.ipc(), "cells", "maximised") && fills(session, "cells")
    });
    let filled = rect_of(&session, "cells").expect("the window");
    let press = (500_u32, 400_u32);
    pointer.move_to(press.0, press.1);
    keys.hold_super();
    pointer.button(BUTTON_LEFT, true);
    for step in 1..=10 {
        pointer.move_to(press.0 - 10 * step, press.1 - 5 * step);
    }
    let (across, down) = (
        (f64::from(press.0) - filled.0) / filled.2,
        (f64::from(press.1) - filled.1) / filled.3,
    );
    let moved = (
        f64::from(press.0) - across * held.2 - 100.0,
        f64::from(press.1) - down * held.3 - 50.0,
        held.2,
        held.3,
    );
    // The window goes back at whole pixels, so its place is the share's place rounded: within a pixel of it.
    session.wait_for(
        "the Super+drag takes the window out of maximised and moves it",
        |session| {
            !flag_of(&session.ipc(), "cells", "maximised")
                && rect_of(session, "cells").is_some_and(|rect| {
                    rect.0.fract() == 0.0
                        && rect.1.fract() == 0.0
                        && (rect.0 - moved.0).abs() <= 1.0
                        && (rect.1 - moved.1).abs() <= 1.0
                        && (rect.2, rect.3) == (moved.2, moved.3)
                })
        },
    );
    pointer.button(BUTTON_LEFT, false);
    keys.release_super();
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_window_one_plugin_maximised_is_restored_by_another_to_the_size_it_had() {
    // gnoblin-rse1: each plugin's policy kept its own copy of the rectangle a window goes back to from maximised, so a window one
    // plugin maximised was restored by another to whatever that one had kept. The rectangle is the library's record of the window, which
    // every plugin shares. The window menu is plugin `window-menu`, Super+drag is plugin `pointer-drags` and a client's maximise is
    // answered by plugin `window-state`.
    let (_prefix, mut session) = start();
    let _other = open(&mut session, "other", (300, 200));
    let mut client = open(&mut session, "rest", (400, 300));
    wait_focused(&mut session, "rest");
    session.wait_for("rest is placed under its titlebar", |session| {
        titlebar_of(session, "rest").is_some() && rect_of(session, "rest").is_some_and(|rect| rect.1 > 0.0)
    });
    let floating = rect_of(&session, "rest").expect("the window");
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    let mut keys = Typist::connect(&session.wayland());

    // The window menu maximises it, and a Super+drag takes it out of maximised at the size it had.
    open_menu(&mut session, &mut pointer, "rest", "the window's menu opens");
    choose(&mut session, &mut pointer, "Maximise");
    session.wait_for("the menu's Maximise fills the work area", |session| {
        flag_of(&session.ipc(), "rest", "maximised") && fills(session, "rest")
    });
    let filled = rect_of(&session, "rest").expect("the window");
    let press = (500_u32, 400_u32);
    pointer.move_to(press.0, press.1);
    keys.hold_super();
    pointer.button(BUTTON_LEFT, true);
    for step in 1..=10 {
        pointer.move_to(press.0 - 10 * step, press.1 - 5 * step);
    }
    // Where the drag ends: the window goes back to its size held at the press at the share of the maximised window's width and
    // height the press was at, then follows the pointer 100 and 50 pixels. The ten moves are applied one after another, so the
    // rectangle the window floats at is read only once it is there (the size alone is the same from the first move on).
    let (across, down) = (
        (f64::from(press.0) - filled.0) / filled.2,
        (f64::from(press.1) - filled.1) / filled.3,
    );
    let moved = (
        f64::from(press.0) - across * floating.2 - 100.0,
        f64::from(press.1) - down * floating.3 - 50.0,
    );
    session.wait_for(
        "the Super+drag takes the window out of maximised at the size it had before the menu maximised it, and moves it",
        |session| {
            !flag_of(&session.ipc(), "rest", "maximised")
                && rect_of(session, "rest").is_some_and(|rect| {
                    (rect.2, rect.3) == (floating.2, floating.3)
                        && (rect.0 - moved.0).abs() <= 1.0
                        && (rect.1 - moved.1).abs() <= 1.0
                })
        },
    );
    pointer.button(BUTTON_LEFT, false);
    keys.release_super();

    // The client maximises it, and the window menu's Restore gives it back the rectangle it had.
    let floated = rect_of(&session, "rest").expect("the window");
    client.maximize(0);
    session.wait_for("the client's maximise fills the work area", |session| {
        flag_of(&session.ipc(), "rest", "maximised") && fills(session, "rest")
    });
    open_menu(
        &mut session,
        &mut pointer,
        "rest",
        "the menu opens on the maximised window",
    );
    choose(&mut session, &mut pointer, "Restore");
    session.wait_for("the menu's Restore gives the window its rectangle back", |session| {
        !flag_of(&session.ipc(), "rest", "maximised") && rect_of(session, "rest") == Some(floated)
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}
