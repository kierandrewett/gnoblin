//! Popups under the bundled plugins: the shipped binary with every bundled plugin running, a client with a window and its popups,
//! and a real pointer (`zwlr_virtual_pointer_v1`). The window is moved the way a client asks for it, `xdg_toplevel.move` with
//! the press of a button the pointer holds, which the `pointer-drags` plugin carries out.
//!
//! What is asserted is what the client is told: which of its surfaces the pointer entered, and where each popup was configured.

use crate::client_dnd::{bundled_session, placed};
use crate::desktop_windows::window_of;
use crate::screen_of;
use crate::support::native_plugin::{BTN_LEFT, Gnoblin, Pointer};
use crate::support::{Mapper, Window};
use wayland_protocols::xdg::shell::client::xdg_positioner::ConstraintAdjustment;

/// The size of the popups the tests open.
const POPUP: (i32, i32) = (60, 40);

/// Moves the client's only window so its top left corner is at `to`: the pointer presses inside it, the client asks to move it
/// with that press, and the pointer goes the distance in steps, still pressed, then lets go.
fn drag_window(session: &mut Gnoblin, client: &mut Mapper, pointer: &mut Pointer, app: &str, to: (f64, f64)) -> Window {
    let from = window_of(session, app).expect("the window");
    let grip = (from.x + 20.0, from.y + 20.0);
    pointer.move_to(grip.0 as u32, grip.1 as u32);
    let before = client.press_serial();
    pointer.button(BTN_LEFT, true);
    session.wait_for("the client hears the press", |_| {
        client.roundtrip();
        client.press_serial() != before
    });
    client.request_move(0);
    let (dx, dy) = (to.0 - from.x, to.1 - from.y);
    for step in 1..=4 {
        let part = f64::from(step) / 4.0;
        pointer.move_to((grip.0 + dx * part) as u32, (grip.1 + dy * part) as u32);
    }
    session.wait_for(&format!("{app} is moved to {to:?}"), |session| {
        window_of(session, app).is_some_and(|window| (window.x, window.y) == to)
    });
    pointer.button(BTN_LEFT, false);
    window_of(session, app).expect("the window")
}

/// A session with one window of the client's own frame (no titlebar of the plugins' over it), placed, and a pointer.
fn one_window(app: &str) -> (crate::support::native_plugin::Prefix, Gnoblin, Mapper, Pointer) {
    let (prefix, mut session) = bundled_session();
    let (width, height) = screen_of(&session);
    let mut client = Mapper::connect(&session.wayland()).requesting_client_side();
    client.listen_pointer();
    client.map_window_sized(app, app, 400, 300);
    placed(&mut session, app);
    let pointer = Pointer::connect(&session.wayland(), (width as u32, height as u32));
    (prefix, session, client, pointer)
}

/// gnoblin #727: a popup that hangs into the top left corner of the output, where no window is, takes the pointer. The root of the
/// plugins' tree had placeholder bounds of 100 by 100 there that took input, so the pointer went to the plugin and the popup was never
/// entered.
#[test]
fn a_popup_in_the_top_left_corner_takes_the_pointer() {
    let (_prefix, mut session, mut client, mut pointer) = one_window("corner");
    let window = drag_window(&mut session, &mut client, &mut pointer, "corner", (200.0, 200.0));
    // The popup covers (10, 10) to (70, 50), outside its window.
    let offset = (10 - window.x as i32, 10 - window.y as i32);
    let popup = client.map_popup(0, POPUP, offset, ConstraintAdjustment::None, false);
    let log = client.pointer();
    pointer.move_to(30, 30);
    let surface = client.popup_surface(popup);
    session.wait_for("the pointer enters the popup", |_| {
        client.roundtrip();
        log.surface() == surface
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}
