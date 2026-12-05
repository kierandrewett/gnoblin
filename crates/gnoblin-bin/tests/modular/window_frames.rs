//! Window frames as `config.kdl` controls them, in a real session of the bundled plugins.
//!
//! - With `window-frames false` nobody draws a frame: a client that asks for client-side and one that asks for server-side are both
//!   told server-side, so neither draws its own, the window's `decoration` is `none`, and no titlebar is in the tree.
//! - `window-frames true` saved while the session runs gives the server-side window its titlebar and tells the client-side one it may
//!   draw its own again; `window-frames false` takes both back.
//! - The room a titlebar took above a window goes with the plugin: once `window-frames` is off, a window dragged to the top of the
//!   screen reaches y = 0.

use crate::support::native_plugin::{Gnoblin, Pointer, Typist, wait_plugin_state};
use crate::support::{Mapper, snapshot};
use wayland_protocols::xdg::decoration::zv1::client::zxdg_toplevel_decoration_v1::Mode;

use super::bundled_plugins::{configure, start};
use super::desktop_windows::{SCREEN, open, rect_of, titlebar_of, window_of};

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

    // Super and a left drag from the window's middle carries it far past the top of the screen.
    let mut keys = Typist::connect(&session.wayland_privileged());
    let mut pointer = Pointer::connect(&session.wayland_privileged(), SCREEN);
    let (x, y, width, height) = rect_of(&session, "framed").expect("the window");
    let (from_x, from_y) = ((x + width / 2.0) as u32, (y + height / 2.0) as u32);
    pointer.move_to(from_x, from_y);
    keys.hold_super();
    pointer.button(BUTTON_LEFT, true);
    for step in 1..=10 {
        pointer.move_to(from_x, from_y - from_y * step / 10);
    }
    pointer.button(BUTTON_LEFT, false);
    keys.release_super();
    session.wait_for("the window's content reaches y = 0", |session| {
        window_of(session, "framed").is_some_and(|window| window.y <= 0.5)
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}
