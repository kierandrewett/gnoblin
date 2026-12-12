//! A client's request to move its window (`xdg_toplevel.move`) in a real session: the shipped binary with every bundled plugin
//! installed, a client that asks to move its window with the serial of a real button press, and a virtual pointer
//! (`zwlr_virtual_pointer_v1`) that then drags.
//!
//! The compositor moves no window by itself: a move request becomes a request to the plugins, and `window-state` answers it with a
//! drag. With `config.kdl` turning every bundled plugin off, nothing answers it, so the window stays where it is and the client keeps
//! the pointer. The same steps with `window-state` on move the window, which shows the steps reach far enough to move one.

use std::time::Duration;

use crate::client_dnd::placed;
use crate::desktop_windows::{NO_PINGS, window_of};
use crate::screen_of;
use crate::support::native_plugin::{BTN_LEFT, Gnoblin, Home, Launch, Pointer, Prefix, plugin_rows, wait_plugin_state};
use crate::support::{Mapper, Window};

/// How far the pointer drags after the move request, in logical pixels. It stays inside the window, so a client that keeps the
/// pointer is told no `leave`.
const DRAG: (f64, f64) = (100.0, 60.0);

/// How long the window must hold still to count as not moved.
const QUIET: Duration = Duration::from_millis(1500);

/// A session with every bundled plugin installed and every one but `enabled` turned off in `config.kdl`, once the plugin host has
/// read that set.
fn session_with(enabled: &[&str]) -> (Prefix, Gnoblin) {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    let mut config = NO_PINGS.to_owned();
    for name in gnoblin_kdl::BUNDLED {
        config.push_str(&format!("{name} {}\n", enabled.contains(name)));
    }
    home.write("config/gnoblin/config.kdl", &config);
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    for name in gnoblin_kdl::BUNDLED {
        let state = if enabled.contains(name) { "running" } else { "disabled" };
        wait_plugin_state(&mut session, name, state);
    }
    (prefix, session)
}

/// What [`press_and_ask_to_move`] leaves: the client, the pointer still pressed, and the window as it was before the request.
struct Asked {
    client: Mapper,
    pointer: Pointer,
    before: Window,
}

/// Maps a window, presses the left button in it, asks to move the window with that press's serial and drags the pointer by
/// [`DRAG`], the button still down.
fn press_and_ask_to_move(session: &mut Gnoblin) -> Asked {
    let (width, height) = screen_of(session);
    let mut client = Mapper::connect(&session.wayland());
    client.listen_pointer();
    client.map_window_sized("mover", "Mover", 400, 300);
    let before = placed(session, "mover");
    let mut pointer = Pointer::connect(&session.wayland(), (width as u32, height as u32));
    let start = (before.x + 20.0, before.y + 20.0);
    pointer.move_to(start.0 as u32, start.1 as u32);
    pointer.button(BTN_LEFT, true);
    session.wait_for("the client is sent the press", |_| {
        client.roundtrip();
        client.press_serial().is_some() && client.pointer().over()
    });
    client.request_move(0);
    // In steps, as a hand drags.
    for step in 1..=5 {
        let at = (
            start.0 + DRAG.0 * f64::from(step) / 5.0,
            start.1 + DRAG.1 * f64::from(step) / 5.0,
        );
        pointer.move_to(at.0 as u32, at.1 as u32);
    }
    Asked {
        client,
        pointer,
        before,
    }
}

/// With no plugin to answer it, a move request moves nothing: the window holds its rectangle through the drag and after the
/// release, and the client keeps the pointer (no grab took it).
#[test]
fn with_every_plugin_off_a_move_request_moves_nothing() {
    let (_prefix, mut session) = session_with(&[]);
    let rows = plugin_rows(&session);
    assert!(
        rows.iter().all(|row| row["state"] == "disabled"),
        "every plugin is off: {rows:?}"
    );
    let Asked {
        mut client,
        mut pointer,
        before,
    } = press_and_ask_to_move(&mut session);
    std::thread::sleep(QUIET);
    let during = window_of(&session, "mover").expect("the window");
    assert_eq!(during, before, "the window moved under the drag");
    client.roundtrip();
    assert!(client.pointer().over(), "the client lost the pointer to a grab");
    pointer.button(BTN_LEFT, false);
    std::thread::sleep(QUIET);
    let after = window_of(&session, "mover").expect("the window");
    assert_eq!(after, before, "the window moved after the release");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// The same steps with `window-state` on move the window by the drag.
#[test]
fn with_window_state_on_a_move_request_moves_the_window() {
    let (_prefix, mut session) = session_with(&["window-state"]);
    let Asked {
        client: _client,
        mut pointer,
        before,
    } = press_and_ask_to_move(&mut session);
    let wanted = (before.x + DRAG.0, before.y + DRAG.1);
    session.wait_for("the window follows the drag", |session| {
        window_of(session, "mover")
            .is_some_and(|window| (window.x - wanted.0).abs() < 1.0 && (window.y - wanted.1).abs() < 1.0)
    });
    pointer.button(BTN_LEFT, false);
    assert!(session.exited().is_none(), "{}", session.log_text());
}
