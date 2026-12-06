//! The bundled `window-switcher` and `overview` plugins in a real session, driven with a virtual keyboard and pointer and read
//! through the tree.
//!
//! - Alt+Tab opens the switcher with a `view` of each window over the plugin's panel; letting go of Alt focuses the window used
//!   before, a quick Alt+Tab switches back, and Escape closes it with the focus where it was. With `scope "all"` it reaches a
//!   window on another workspace and shows that workspace.
//! - A tap of Super and the hot corner open the overview, with a `view` of each window, a window of a workspace no output shows
//!   included; Escape closes it. A click on a workspace's card shows that workspace, a window dragged to another card moves to
//!   that workspace, and a click on a window focuses it.

use std::time::Duration;

use crate::support::native_plugin::{Gnoblin, Pointer, Prefix, Typist};
use crate::support::{flag_of, snapshot};
use gnoblin_proto::tree::snapshot_node::Properties;

use super::bundled_plugins::{FOUR, start};
use super::desktop_windows::{NO_PINGS, SCREEN, open, shows, wait_focused};

/// The evdev codes of the keys the tests press.
const KEY_ESCAPE: u32 = 1;
const KEY_2: u32 = 3;
const KEY_TAB: u32 = 15;
const KEY_LEFTMETA: u32 = 125;
/// The left pointer button.
const BUTTON_LEFT: u32 = 0x110;

/// How long a test waits to see that something does not happen.
const QUIET: Duration = Duration::from_millis(1000);

/// The label of the switcher's panel and of the overview's backdrop.
const SWITCHER: &str = "window switcher";
const OVERVIEW: &str = "overview";

/// The tree node of the window of `app`.
fn window_node(session: &Gnoblin, app: &str) -> Option<u64> {
    snapshot(&session.ipc())
        .into_iter()
        .find(|node| node.class == "window" && node.app_id == app)
        .map(|node| node.id)
}

/// The node a `view` draws, or 0.
fn source(node: &Properties) -> u64 {
    node.props
        .iter()
        .find(|prop| prop.key == "source")
        .map_or(0, |prop| prop.value_node)
}

/// A number of a node, or `default` when the snapshot leaves it out (it is at its default then).
fn number(node: &Properties, key: &str, default: f64) -> f64 {
    node.props
        .iter()
        .find(|prop| prop.key == key)
        .map_or(default, |prop| prop.value_double)
}

/// Whether the plugins draw a `view` of the window of `app`.
fn has_view(session: &Gnoblin, app: &str) -> bool {
    let Some(window) = window_node(session, app) else {
        return false;
    };
    snapshot(&session.ipc())
        .iter()
        .any(|node| node.class == "view" && source(node) == window)
}

/// Whether the tree holds no `view` at all.
fn no_views(session: &Gnoblin) -> bool {
    !snapshot(&session.ipc()).iter().any(|node| node.class == "view")
}

/// Where the overview draws the window of `app`: the place and scale of the node holding its `view`, and the view's size.
fn picture_of(session: &Gnoblin, app: &str) -> Option<(f64, f64, f64, f64)> {
    let window = window_node(session, app)?;
    let nodes = snapshot(&session.ipc());
    let view = nodes
        .iter()
        .find(|node| node.class == "view" && source(node) == window)?;
    let holder = nodes.iter().find(|node| node.id == view.parent)?;
    let scale = holder
        .props
        .iter()
        .find(|prop| prop.key == "scale")
        .and_then(|prop| prop.value_list.first().copied())
        .unwrap_or(1.0);
    Some((
        number(holder, "x", 0.0),
        number(holder, "y", 0.0),
        number(view, "width", 0.0) * scale,
        number(view, "height", 0.0) * scale,
    ))
}

/// Whether the window of `app` is hidden: its `visible` is false, which the snapshot carries since it is not the default.
fn hidden(session: &Gnoblin, app: &str) -> bool {
    snapshot(&session.ipc())
        .iter()
        .filter(|node| node.class == "window" && node.app_id == app)
        .any(|node| node.props.iter().any(|prop| prop.key == "visible" && !prop.value_bool))
}

/// The middle of the card of the `index`th of four workspaces on the test's screen, as `plugins/overview/src/layout.rs` lays the
/// cards out: a two by two grid of screen-shaped cards, 48 pixels from the edges, 32 apart, each with a 30 pixel name under it.
fn card_centre(index: usize) -> (u32, u32) {
    let (screen_width, screen_height) = (f64::from(SCREEN.0), f64::from(SCREEN.1));
    let aspect = screen_width / screen_height;
    let across = (screen_width - 96.0 - 32.0) / 2.0;
    let down = (screen_height - 96.0 - 2.0 * 30.0 - 32.0) / 2.0;
    let width = across.min(down * aspect).floor();
    let height = (width / aspect).floor();
    let left = ((screen_width - (2.0 * width + 32.0)) / 2.0).round();
    let top = ((screen_height - (2.0 * (height + 30.0) + 32.0)) / 2.0).round();
    let (row, column) = (index / 2, index % 2);
    let x = left + column as f64 * (width + 32.0) + width / 2.0;
    let y = top + row as f64 * (height + 30.0 + 32.0) + height / 2.0;
    (x as u32, y as u32)
}

/// Taps Super on its own, and waits until the overview shows the window of `app`.
fn open_overview(session: &mut Gnoblin, keys: &mut Typist, app: &str) {
    keys.tap(KEY_LEFTMETA);
    session.wait_for(&format!("the overview opens with {app} in it"), |session| {
        shows(session, OVERVIEW) && has_view(session, app)
    });
}

/// Waits until the overview has gone with every node it made.
fn wait_overview_gone(session: &mut Gnoblin, why: &str) {
    session.wait_for(why, |session| !shows(session, OVERVIEW) && no_views(session));
}

/// Starts a session of the bundled plugins with the workspaces `1` to `4` and `extra` in `config.kdl`, and waits until the plugins
/// that have a block run: they load after those without one, so after `media-keys`, which `start` waits for.
fn begin(extra: &str) -> (Prefix, Gnoblin) {
    let (prefix, mut session) = start(&format!("{NO_PINGS}{FOUR}{extra}"));
    let mut blocks = vec!["workspace-switcher"];
    if extra.contains("window-switcher scope") {
        blocks.push("window-switcher");
    }
    for plugin in blocks {
        session.wait_log(&format!("the plugin {plugin} runs"), |line| {
            line.contains(&format!("the plugin {plugin} runs from "))
        });
    }
    (prefix, session)
}

#[test]
fn alt_tab_shows_each_window_and_letting_go_of_alt_switches_to_the_one_used_before() {
    let (_prefix, mut session) = begin("");
    let _one = open(&mut session, "one", (400, 300));
    wait_focused(&mut session, "one");
    let _two = open(&mut session, "two", (300, 200));
    wait_focused(&mut session, "two");
    let mut keys = Typist::connect(&session.wayland_privileged());

    // Held: the panel and a live thumbnail of each window.
    keys.hold_alt();
    keys.tap(KEY_TAB);
    session.wait_for("Alt+Tab opens the switcher with both windows", |session| {
        shows(session, SWITCHER) && has_view(session, "one") && has_view(session, "two")
    });
    keys.release_alt();
    wait_focused(&mut session, "one");
    session.wait_for("letting go of Alt closes the switcher", |session| {
        !shows(session, SWITCHER) && no_views(session)
    });

    // A quick Alt+Tab goes back to the window used before.
    keys.alt_plus(KEY_TAB);
    wait_focused(&mut session, "two");

    // Escape closes it and changes nothing.
    keys.hold_alt();
    keys.tap(KEY_TAB);
    session.wait_for("the switcher opens again", |session| shows(session, SWITCHER));
    keys.tap(KEY_ESCAPE);
    session.wait_for("Escape closes the switcher", |session| !shows(session, SWITCHER));
    keys.release_alt();
    std::thread::sleep(QUIET);
    assert!(
        flag_of(&session.ipc(), "two", "focused"),
        "the focus stays where it was\n{}",
        session.log_text()
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn with_scope_all_alt_tab_reaches_a_window_on_another_workspace_and_shows_it() {
    let (_prefix, mut session) = begin("window-switcher scope=\"all\"\n");
    let _one = open(&mut session, "one", (400, 300));
    wait_focused(&mut session, "one");
    let mut keys = Typist::connect(&session.wayland_privileged());
    keys.super_plus(KEY_2);
    session.wait_for("workspace 2 shows, and one is hidden", |session| hidden(session, "one"));
    let _two = open(&mut session, "two", (300, 200));
    wait_focused(&mut session, "two");

    keys.hold_alt();
    keys.tap(KEY_TAB);
    session.wait_for("the switcher draws the hidden window too", |session| {
        shows(session, SWITCHER) && has_view(session, "one")
    });
    keys.release_alt();
    wait_focused(&mut session, "one");
    session.wait_for("workspace 1 shows again", |session| {
        !hidden(session, "one") && hidden(session, "two")
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_tap_of_super_or_the_hot_corner_opens_the_overview_and_its_cards_and_windows_take_clicks_and_drags() {
    let (_prefix, mut session) = begin("");
    let _one = open(&mut session, "one", (400, 300));
    wait_focused(&mut session, "one");
    let mut keys = Typist::connect(&session.wayland_privileged());
    let mut pointer = Pointer::connect(&session.wayland_privileged(), SCREEN);

    // A tap of Super opens it; Escape closes it.
    open_overview(&mut session, &mut keys, "one");
    keys.tap(KEY_ESCAPE);
    wait_overview_gone(&mut session, "Escape closes the overview");

    // The hot corner opens it too. The pointer starts in that corner, which is no arrival: it comes in from the middle.
    pointer.move_to(SCREEN.0 / 2, SCREEN.1 / 2);
    pointer.move_to(0, 0);
    session.wait_for("resting in the top-left corner opens the overview", |session| {
        shows(session, OVERVIEW)
    });
    keys.tap(KEY_ESCAPE);
    wait_overview_gone(&mut session, "Escape closes it again");
    pointer.move_to(SCREEN.0 / 2, SCREEN.1 / 2);

    // A click on the second workspace's card shows it.
    open_overview(&mut session, &mut keys, "one");
    let (x, y) = card_centre(1);
    pointer.move_to(x, y);
    pointer.click(BUTTON_LEFT);
    wait_overview_gone(&mut session, "a click on a card closes the overview");
    session.wait_for("the second workspace shows, so one is hidden", |session| {
        hidden(session, "one")
    });

    // The window of the first workspace is drawn on its card though it is hidden; dragged to the second card, it moves there.
    open_overview(&mut session, &mut keys, "one");
    let (left, top, width, height) = picture_of(&session, "one").expect("the overview draws one");
    let from = ((left + width / 2.0) as u32, (top + height / 2.0) as u32);
    let to = card_centre(1);
    pointer.move_to(from.0, from.1);
    pointer.button(BUTTON_LEFT, true);
    for step in 1..=8 {
        let at = |a: u32, b: u32| (f64::from(a) + (f64::from(b) - f64::from(a)) * f64::from(step) / 8.0) as u32;
        pointer.move_to(at(from.0, to.0), at(from.1, to.1));
    }
    pointer.button(BUTTON_LEFT, false);
    session.wait_for("one moves to the shown workspace", |session| !hidden(session, "one"));

    // A click on its picture focuses it and closes the overview.
    // Let the picture settle in its place on the card first.
    std::thread::sleep(Duration::from_millis(400));
    let (left, top, width, height) = picture_of(&session, "one").expect("the overview still draws one");
    pointer.move_to((left + width / 2.0) as u32, (top + height / 2.0) as u32);
    pointer.click(BUTTON_LEFT);
    wait_overview_gone(&mut session, "a click on a window closes the overview");
    wait_focused(&mut session, "one");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn with_both_plugins_off_alt_tab_and_a_tap_of_super_do_nothing() {
    let (_prefix, mut session) = begin("window-switcher false\noverview false\n");
    let _one = open(&mut session, "one", (400, 300));
    wait_focused(&mut session, "one");
    let mut keys = Typist::connect(&session.wayland_privileged());
    keys.alt_plus(KEY_TAB);
    keys.tap(KEY_LEFTMETA);
    std::thread::sleep(QUIET);
    assert!(!shows(&session, SWITCHER) && !shows(&session, OVERVIEW));
    assert!(no_views(&session));
    assert!(session.exited().is_none(), "{}", session.log_text());
}
