//! Window frames as `config.kdl` controls them, in a real session of the bundled plugins.
//!
//! - With `window-frames false` nobody draws a frame: a client that asks for client-side and one that asks for server-side are both
//!   told server-side, so neither draws its own, the window's `decoration` is `none`, and no titlebar is in the tree.
//! - `window-frames true` saved while the session runs gives the server-side window its titlebar and tells the client-side one it may
//!   draw its own again; `window-frames false` takes both back.
//! - The room a titlebar took above a window goes with the plugin: once `window-frames` is off, a window dragged to the top of the
//!   screen reaches y = 0.
//! - A bar on the top layer that reserves 40 pixels (a layer-shell client, as waybar is) takes them out of the area the
//!   `safe-areas` plugin publishes and the window policy places in: a new, a maximised, a snapped and a dragged window each have
//!   their whole titlebar below the bar.

use std::time::Duration;

use crate::support::native_plugin::{Gnoblin, Pointer, Prefix, Typist, wait_plugin_state};
use crate::support::{Mapper, flag_of, snapshot};
use wayland_protocols::xdg::decoration::zv1::client::zxdg_toplevel_decoration_v1::Mode;

use super::bundled_plugins::{configure, start};
use super::desktop_windows::{SCREEN, is_under, label_prop, open, place_on_output, rect_of, titlebar_of, window_of};

/// The height of the test's bar, which it reserves as its exclusive zone.
const BAR: u32 = 40;

const BUTTON_LEFT: u32 = 0x110;

/// The `decoration` the tree publishes on the window of `app`; a value at its default (`client`) is not carried in a snapshot.
fn decoration_of(session: &Gnoblin, app: &str) -> String {
    snapshot(&session.ipc())
        .into_iter()
        .find(|node| node.class == "window" && node.app_id == app)
        .and_then(|node| node.props.into_iter().find(|prop| prop.key == "decoration"))
        .map_or_else(|| "client".to_owned(), |prop| prop.value_text)
}

/// Waits until `client`'s window `window` has been told `modes`, in order.
fn wait_modes(session: &mut Gnoblin, client: &mut Mapper, window: usize, modes: &[Mode], what: &str) {
    session.wait_for(what, |_| {
        client.roundtrip();
        client.decoration_modes(window) == modes
    });
}

#[test]
fn with_window_frames_off_every_window_is_told_server_side_and_nobody_draws_a_frame() {
    let (_prefix, mut session) = start("window-frames false\n");
    wait_plugin_state(&mut session, "window-frames", "disabled");

    let mut foot = Mapper::connect(&session.wayland()).requesting_client_side();
    foot.map_window("foot", "foot");
    let mut gtk = Mapper::connect(&session.wayland()).requesting_server_side();
    gtk.map_window("gtk", "gtk");
    wait_modes(
        &mut session,
        &mut foot,
        0,
        &[Mode::ServerSide],
        "foot is told server-side",
    );
    wait_modes(
        &mut session,
        &mut gtk,
        0,
        &[Mode::ServerSide],
        "gtk is told server-side",
    );
    for app in ["foot", "gtk"] {
        session.wait_for(&format!("{app}'s decoration is none"), |session| {
            decoration_of(session, app) == "none"
        });
    }
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert!(
        titlebar_of(&session, "foot").is_none() && titlebar_of(&session, "gtk").is_none(),
        "nobody draws a frame"
    );

    // On while the session runs: the server-side window gets its titlebar, the client-side one draws its own again.
    configure(&mut session, "window-frames true\n", "window-frames", "running");
    wait_modes(
        &mut session,
        &mut foot,
        0,
        &[Mode::ServerSide, Mode::ClientSide],
        "foot may draw its own frame again",
    );
    session.wait_for("gtk has the plugin's titlebar", |session| {
        titlebar_of(session, "gtk").is_some() && decoration_of(session, "gtk") == "server"
    });
    assert_eq!(decoration_of(&session, "foot"), "client");

    // And off again: both are without a frame.
    configure(&mut session, "window-frames false\n", "window-frames", "disabled");
    wait_modes(
        &mut session,
        &mut foot,
        0,
        &[Mode::ServerSide, Mode::ClientSide, Mode::ServerSide],
        "foot is told server-side again",
    );
    session.wait_for("gtk's titlebar is gone", |session| {
        titlebar_of(session, "gtk").is_none() && decoration_of(session, "gtk") == "none"
    });
    assert_eq!(
        gtk.decoration_modes(0),
        [Mode::ServerSide],
        "gtk's answer never changed"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_window_reaches_the_top_of_the_screen_once_window_frames_is_turned_off() {
    let (_prefix, mut session) = start("// every bundled plugin is on\n");
    let _window = open(&mut session, "framed", (400, 300));
    configure(&mut session, "window-frames false\n", "window-frames", "disabled");
    session.wait_for("the titlebar is gone", |session| {
        titlebar_of(session, "framed").is_none() && decoration_of(session, "framed") == "none"
    });

    super_drag(&session, "framed", |(from_x, _)| (from_x, 0));
    session.wait_for("the window's content reaches y = 0", |session| {
        window_of(session, "framed").is_some_and(|window| window.y <= 0.5)
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Holds Super and drags the window of `app` with the left button from its middle to the point `to` gives for that middle, in ten
/// steps, then lets go.
fn super_drag(session: &Gnoblin, app: &str, to: impl Fn((u32, u32)) -> (u32, u32)) {
    let mut keys = Typist::connect(&session.wayland());
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    let (x, y, width, height) = rect_of(session, app).expect("the window");
    let from = ((x + width / 2.0) as u32, (y + height / 2.0) as u32);
    let (to_x, to_y) = to(from);
    let along = |start: u32, end: u32, step: u32| {
        u32::try_from(i64::from(start) + (i64::from(end) - i64::from(start)) * i64::from(step) / 10).unwrap_or(0)
    };
    pointer.move_to(from.0, from.1);
    keys.hold_super();
    pointer.button(BUTTON_LEFT, true);
    for step in 1..=10 {
        pointer.move_to(along(from.0, to_x, step), along(from.1, to_y, step));
    }
    pointer.button(BUTTON_LEFT, false);
    keys.release_super();
}

/// A session of every bundled plugin, with `safe-areas` on (only that plugin keeps windows off bars), and a [`BAR`] pixel bar on the
/// top layer that reserves its height, and the bar's client, which keeps it mapped. It returns once the tree holds the bar's
/// exclusive zone.
fn barred() -> (Prefix, Gnoblin, Mapper) {
    let (prefix, mut session) =
        start("// every bundled plugin is on, and windows are kept off the bar\nsafe-areas true\n");
    let mut bar = Mapper::connect(&session.wayland());
    bar.map_bar("test-bar", BAR);
    session.wait_for("the tree holds the bar's exclusive zone", |session| {
        snapshot(&session.ipc()).iter().any(|node| {
            node.props
                .iter()
                .any(|prop| prop.key == "exclusive_zone" && prop.value_double == f64::from(BAR))
        })
    });
    (prefix, session, bar)
}

/// Where the top of the titlebar of the window of `app` is on the output: the top of the highest buffer under the window that shows
/// its title (the bar's fill, whose `label` is the title; `open` titles a window with its app id).
fn titlebar_top(session: &Gnoblin, app: &str) -> Option<f64> {
    let window = window_of(session, app)?.id;
    let nodes = snapshot(&session.ipc());
    nodes
        .iter()
        .filter(|node| node.class == "buffer" && label_prop(node) == app && is_under(&nodes, node, window))
        .map(|node| place_on_output(&nodes, node).1)
        .reduce(f64::min)
}

/// Asserts that the whole titlebar of the window of `app` is below the bar, and its content inside the output.
fn assert_titlebar_below_the_bar(session: &mut Gnoblin, app: &str, what: &str) {
    let top = titlebar_top(session, app).unwrap_or_else(|| panic!("{what}: the window of {app} has no titlebar"));
    let window = window_of(session, app).expect("the window");
    assert!(
        top >= f64::from(BAR),
        "{what}: the titlebar's top is at y = {top} and the content at y = {} (height {}), under the {BAR} pixel bar",
        window.y,
        window.height,
    );
    assert!(
        window.y + window.height <= f64::from(SCREEN.1) + 0.5,
        "{what}: the content runs to y = {} past the bottom of the {} pixel output",
        window.y + window.height,
        SCREEN.1,
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_new_window_opens_with_its_titlebar_below_a_top_bar() {
    let (_prefix, mut session, _bar) = barred();
    let _window = open(&mut session, "placed", (400, 300));
    assert_titlebar_below_the_bar(&mut session, "placed", "a new window");
}

#[test]
fn a_maximised_window_has_its_titlebar_below_a_top_bar() {
    let (_prefix, mut session, _bar) = barred();
    let mut window = open(&mut session, "maxed", (400, 300));
    window.maximize(0);
    session.wait_for("the window is maximised and fills the output's width", |session| {
        flag_of(&session.ipc(), "maxed", "maximised")
            && window_of(session, "maxed").is_some_and(|window| window.width >= f64::from(SCREEN.0) - 0.5)
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_titlebar_below_the_bar(&mut session, "maxed", "a maximised window");
}

#[test]
fn a_window_snapped_to_the_left_edge_has_its_titlebar_below_a_top_bar() {
    let (_prefix, mut session, _bar) = barred();
    let _window = open(&mut session, "snapped", (400, 300));
    super_drag(&session, "snapped", |(_, from_y)| (1, from_y + 100));
    session.wait_for("the window tiles to the left half", |session| {
        window_of(session, "snapped")
            .is_some_and(|window| window.x <= 0.5 && (window.width - f64::from(SCREEN.0) / 2.0).abs() <= 0.5)
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_titlebar_below_the_bar(&mut session, "snapped", "a window snapped to the left half");
}

#[test]
fn a_window_dragged_past_the_top_keeps_its_titlebar_below_a_top_bar() {
    let (_prefix, mut session, _bar) = barred();
    let _window = open(&mut session, "dragged", (400, 300));
    // 100 pixels up from a window already at the top of the work area, let go well below the bar so the drop snaps to no edge.
    super_drag(&session, "dragged", |(from_x, from_y)| {
        (from_x + 200, from_y.saturating_sub(100))
    });
    session.wait_for("the window followed the drag to the right at its own size", |session| {
        window_of(session, "dragged").is_some_and(|window| window.x >= 150.0 && window.height == 300.0)
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_titlebar_below_the_bar(&mut session, "dragged", "a window dragged past the top");
}
