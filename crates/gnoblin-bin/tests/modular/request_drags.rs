//! The pointer of a client that asks to move or resize its window (`xdg_toplevel.move`, `xdg_toplevel.resize`) in a real
//! session: the shipped binary with every bundled plugin running, a client that asks with the serial of a real button
//! press, and a virtual pointer (`zwlr_virtual_pointer_v1`) that then drags.
//!
//! The bundled `window-state` answers the request with a drag that follows the pointer. The press that asked is then the
//! drag's, not the client's: the client is told `wl_pointer.leave` before the pointer moves, hears nothing while the drag
//! lasts, and is told `enter` once the button is released over its window. A client that keeps the pointer through its own
//! move takes the drag's motion as its own (a toolkit's press on a titlebar button) and never learns the drag ended.

use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use crate::client_dnd::{bundled_session, placed};
use crate::desktop_windows::window_of;
use crate::screen_of;
use crate::support::native_plugin::{BTN_LEFT, Gnoblin, Pointer};
use crate::support::{Mapper, PointerEvent, Window};

/// The client's window, which the request moves or resizes.
const APP: &str = "dragged";

/// How many steps the pointer takes on its way, as a hand drags.
const STEPS: u32 = 5;

/// A client with a window and the virtual pointer holding the left button down at `at`, a point of that window.
struct Pressed {
    client: Mapper,
    pointer: Pointer,
    before: Window,
    at: (f64, f64),
}

/// Maps a window and presses the left button at the point `inside` gives for it, once the client has been sent the press.
fn press(session: &mut Gnoblin, inside: impl FnOnce(&Window) -> (f64, f64)) -> Pressed {
    let (width, height) = screen_of(session);
    let mut client = Mapper::connect(&session.wayland());
    client.listen_pointer();
    client.map_window_sized(APP, "Dragged", 400, 300);
    let before = placed(session, APP);
    let at = inside(&before);
    let mut pointer = Pointer::connect(&session.wayland(), (width as u32, height as u32));
    pointer.move_to(at.0 as u32, at.1 as u32);
    pointer.button(BTN_LEFT, true);
    let log = client.pointer();
    session.wait_for("the client is sent the press", |_| {
        client.roundtrip();
        log.presses() > 0 && log.over()
    });
    Pressed {
        client,
        pointer,
        before,
        at,
    }
}

/// Moves the pointer from `from` by `by` in [`STEPS`] steps, the button still down.
fn drag(pointer: &mut Pointer, from: (f64, f64), by: (f64, f64)) {
    for step in 1..=STEPS {
        let share = f64::from(step) / f64::from(STEPS);
        pointer.move_to((from.0 + by.0 * share) as u32, (from.1 + by.1 * share) as u32);
    }
}

/// The client was told `leave` when it asked, before any motion of the drag, and nothing after it while the drag ran:
/// `heard` is what its pointer was told since the request.
fn assert_left_for_the_drag(heard: &[PointerEvent]) {
    assert_eq!(
        heard,
        [PointerEvent::Leave],
        "the client keeps the pointer through the drag its request started"
    );
}

/// Releases the button and waits for the client to be given the pointer back, then checks that `enter` is the first thing
/// it was told after the release: the release itself was the drag's.
fn release_and_assert_entered(session: &mut Gnoblin, pressed: &mut Pressed) {
    let log = pressed.client.pointer();
    let released = log.events().len();
    pressed.pointer.button(BTN_LEFT, false);
    let client = &mut pressed.client;
    session.wait_for("the client is given the pointer back after the release", |_| {
        client.roundtrip();
        log.over()
    });
    let heard = &log.events()[released..];
    assert_eq!(
        heard.first(),
        Some(&PointerEvent::Enter),
        "the first event after the release is enter: {heard:?}"
    );
}

/// A move request takes the pointer from the client for the drag and gives it back where the release leaves it.
#[test]
fn a_move_request_takes_the_pointer_until_the_release() {
    let (_prefix, mut session) = bundled_session();
    let mut pressed = press(&mut session, |window| (window.x + 40.0, window.y + 40.0));
    let log = pressed.client.pointer();
    let asked = log.events().len();
    pressed.client.request_move(0);
    let by = (100.0, 60.0);
    drag(&mut pressed.pointer, pressed.at, by);
    let wanted = (pressed.before.x + by.0, pressed.before.y + by.1);
    session.wait_for("the window follows the drag", |session| {
        window_of(session, APP)
            .is_some_and(|window| (window.x - wanted.0).abs() < 1.0 && (window.y - wanted.1).abs() < 1.0)
    });
    pressed.client.roundtrip();
    assert_left_for_the_drag(&log.events()[asked..]);
    release_and_assert_entered(&mut session, &mut pressed);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// A resize request does the same. The press is near the bottom-right corner, which the drag then holds, and the pointer
/// drags inwards, so it is still over the client's surface at the release: the client is configured smaller and draws
/// nothing new.
#[test]
fn a_resize_request_takes_the_pointer_until_the_release() {
    let (_prefix, mut session) = bundled_session();
    let mut pressed = press(&mut session, |window| {
        (window.x + window.width - 8.0, window.y + window.height - 8.0)
    });
    let log = pressed.client.pointer();
    let asked = log.events().len();
    pressed.client.request_resize(0, ResizeEdge::BottomRight);
    let by = (-60.0, -40.0);
    drag(&mut pressed.pointer, pressed.at, by);
    let client = &mut pressed.client;
    session.wait_for("the client is configured at the size the drag left", |_| {
        client.roundtrip();
        client
            .configured(0)
            .is_some_and(|(width, height)| width <= 345 && width > 0 && height <= 265 && height > 0)
    });
    assert_left_for_the_drag(&log.events()[asked..]);
    release_and_assert_entered(&mut session, &mut pressed);
    assert!(session.exited().is_none(), "{}", session.log_text());
}
