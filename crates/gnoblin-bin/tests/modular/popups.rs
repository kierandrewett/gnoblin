//! Popups under the bundled plugins: the shipped binary with every bundled plugin running, a client with a window and its popups,
//! and a real pointer (`zwlr_virtual_pointer_v1`). The window is moved the way a client asks for it, `xdg_toplevel.move` with
//! the press of a button the pointer holds, which the `pointer-drags` plugin carries out.
//!
//! What is asserted is what the client is told: which of its surfaces the pointer entered, and where each popup was configured.

use crate::client_dnd::{bundled_session, placed};
use crate::desktop_windows::{drag_titlebar, open, titlebar_of, window_of};
use crate::screen_of;
use crate::support::native_plugin::{BTN_LEFT, Gnoblin, Pointer};
use crate::support::{Mapper, Window};
use wayland_protocols::xdg::shell::client::xdg_positioner::ConstraintAdjustment;

/// The size of the popups the tests open.
const POPUP: (i32, i32) = (60, 40);

/// Moves the client's only window so its top left corner is at `to`: the pointer presses inside it, the client asks to move it
/// with that press, and the pointer goes the distance in steps, still pressed, then lets go.
pub(super) fn drag_window(
    session: &mut Gnoblin,
    client: &mut Mapper,
    pointer: &mut Pointer,
    app: &str,
    to: (f64, f64),
) -> Window {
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

/// gnoblin #729: a reactive popup is placed again when the plugins move its window, and its client is told where it went. The popup
/// hangs up and left of its window and slides to stay on the output, so a window moved near the output's top left corner pushes it.
#[test]
fn a_reactive_popup_is_placed_again_when_its_window_is_moved() {
    let (_prefix, mut session, mut client, mut pointer) = one_window("reactive");
    drag_window(&mut session, &mut client, &mut pointer, "reactive", (300.0, 300.0));
    let slide = ConstraintAdjustment::SlideX | ConstraintAdjustment::SlideY;
    let popup = client.map_popup(0, POPUP, (-POPUP.0, -POPUP.1), slide, true);
    assert_eq!(
        client.popup_configures(popup),
        [(-POPUP.0, -POPUP.1, POPUP.0, POPUP.1)],
        "the popup is first placed up and left of its window"
    );
    let window = drag_window(&mut session, &mut client, &mut pointer, "reactive", (20.0, 30.0));
    // Slid onto the output, the popup's top left corner is the output's.
    let expected = (-(window.x as i32), -(window.y as i32), POPUP.0, POPUP.1);
    session.wait_for("the client is told where the popup went", |_| {
        client.roundtrip();
        client.popup_configures(popup).last() == Some(&expected)
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// gnoblin #727: a popup drawn above a node of the plugins' takes the pointer there. The popup of the window on top hangs over the
/// titlebar of a window beneath it, a node the window-frames plugin draws: the titlebar took the pointer, though the popup is drawn
/// over it, because the scene's pick passes through popups and found the titlebar.
#[test]
fn a_popup_over_the_titlebar_of_a_window_beneath_takes_the_pointer() {
    let (_prefix, mut session) = bundled_session();
    let (width, height) = screen_of(&session);
    let mut pointer = Pointer::connect(&session.wayland(), (width as u32, height as u32));
    let _below = open(&mut session, "below", (400, 200));
    drag_titlebar(&mut session, &mut pointer, "below", (150, 450));
    let mut above = open(&mut session, "above", (300, 200));
    // The window dragged last is raised: it is drawn above the other and its titlebar.
    drag_titlebar(&mut session, &mut pointer, "above", (650, 150));
    let (bar_x, bar_y) = titlebar_of(&session, "below").expect("the lower window's titlebar");
    let window = window_of(&session, "above").expect("the upper window");
    // The popup covers the point of the titlebar, 20 pixels in from its left and 10 down from its top.
    let offset = ((bar_x - 20.0 - window.x) as i32, (bar_y - 10.0 - window.y) as i32);
    let popup = above.map_popup(0, POPUP, offset, ConstraintAdjustment::None, false);
    let log = above.pointer();
    pointer.move_to(bar_x as u32, bar_y as u32);
    let surface = above.popup_surface(popup);
    session.wait_for("the pointer enters the popup over the titlebar", |_| {
        above.roundtrip();
        log.surface() == surface
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}
