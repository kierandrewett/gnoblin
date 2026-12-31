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
//! - The resize handles reach 20 pixels outside a window's edges unless the `window-frames` block's `resize-reach` says otherwise:
//!   a press 15 pixels right of the window starts a resize; saved at 6, the same press resizes nothing, and one 3 pixels out does.
//! - The handles give way to windows: where the top window's left handle reaches over the window placed beside it, the
//!   neighbour's content keeps the cursor and the press and its close button keeps the pointer; in the gap and over the
//!   desktop the handles still resize.
//! - A Super-drag moves a window by exactly as far as the pointer went, on the right half of the screen too.
//! - The handles do not give way to a shadow: where a window's shadow outside its input region lies over the right handle of a
//!   window below, the handle has the cursor and a drag from there resizes that window.

use std::time::Duration;

use crate::support::native_plugin::{Gnoblin, Pointer, Prefix, Typist, wait_plugin_state};
use crate::support::{Mapper, flag_of, snapshot};
use wayland_protocols::xdg::decoration::zv1::client::zxdg_toplevel_decoration_v1::Mode;

use super::bundled_plugins::{configure, start};
use super::desktop_windows::{
    SCREEN, button_of, cursor_shape, hovered, is_under, label_prop, open, place_on_output, rect_of, titlebar_of,
    wait_focused, window_of,
};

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

/// Puts the pointer `out` pixels right of the window of `app`, halfway down, coming from inside the window, and waits until the
/// seat shows `cursor` there (empty: the client's cursor, no handle). The pointer moves again on each look, so a handle that has
/// just moved under it or away from it is found.
fn right_of(session: &mut Gnoblin, pointer: &mut Pointer, app: &str, out: f64, cursor: &str) -> (u32, u32) {
    let (x, y, width, height) = rect_of(session, app).expect("the window");
    let at = ((x + width + out) as u32, (y + height / 2.0) as u32);
    session.wait_for(
        &format!("{out} pixels right of {app} the cursor is {cursor:?}"),
        |session| {
            pointer.move_to(at.0 - 30, at.1);
            pointer.move_to(at.0, at.1);
            std::thread::sleep(Duration::from_millis(50));
            cursor_shape(session) == cursor
        },
    );
    at
}

/// Presses at `at` and drags `by` pixels to the right in five steps, then lets go.
fn drag_right(pointer: &mut Pointer, at: (u32, u32), by: u32) {
    pointer.button(BUTTON_LEFT, true);
    for step in 1..=5 {
        pointer.move_to(at.0 + by * step / 5, at.1);
    }
    pointer.button(BUTTON_LEFT, false);
}

#[test]
fn the_resize_handles_reach_20_pixels_out_and_resize_reach_moves_them_on_a_save() {
    // The handles keep to the edges the window shows, which are the size its client drew: the client draws each size it is asked
    // for (`answer_in_cells` with cells of one pixel), as every client does.
    let (_prefix, mut session) = start("// every bundled plugin is on\n");
    let mut window = open(&mut session, "reach", (400, 300));
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);

    // The default reach: 15 pixels out is on the right handle, and a drag from there widens the window.
    let before = rect_of(&session, "reach").expect("the window");
    let at = right_of(&mut session, &mut pointer, "reach", 15.0, "e-resize");
    drag_right(&mut pointer, at, 50);
    session.wait_for(
        "a drag from 15 pixels out widens the window by 50, and the client draws it",
        |session| {
            window.answer_in_cells(0, (1, 1));
            window
                .configured(0)
                .is_some_and(|(width, _)| f64::from(width) == before.2 + 50.0)
                && rect_of(session, "reach").is_some_and(|now| now.2 == before.2 + 50.0 && now.0 == before.0)
        },
    );

    // Saved at 6: the same press is nobody's handle and resizes nothing.
    configure(
        &mut session,
        "window-frames {\n    resize-reach 6\n}\n",
        "window-frames",
        "running",
    );
    let before = rect_of(&session, "reach").expect("the window");
    let at = right_of(&mut session, &mut pointer, "reach", 15.0, "");
    drag_right(&mut pointer, at, 50);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        rect_of(&session, "reach"),
        Some(before),
        "a press 15 pixels out, past a 6 pixel reach, resizes nothing"
    );

    // Inside the new reach, a press still starts a resize.
    let at = right_of(&mut session, &mut pointer, "reach", 3.0, "e-resize");
    drag_right(&mut pointer, at, 50);
    session.wait_for(
        "a drag from 3 pixels out widens the window by 50, and the client draws it",
        |session| {
            window.answer_in_cells(0, (1, 1));
            window
                .configured(0)
                .is_some_and(|(width, _)| f64::from(width) == before.2 + 50.0)
                && rect_of(session, "reach").is_some_and(|now| now.2 == before.2 + 50.0 && now.0 == before.0)
        },
    );
    assert!(
        !session.log_text().contains("resize-reach"),
        "the key is read without a problem: {}",
        session.log_text()
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Puts the pointer at `at`, coming from 30 pixels to its left, and waits until the seat shows `cursor` there (empty: the client's
/// cursor, no handle).
fn hover(session: &mut Gnoblin, pointer: &mut Pointer, at: (u32, u32), cursor: &str, what: &str) {
    session.wait_for(what, |session| {
        pointer.move_to(at.0 - 30, at.1);
        pointer.move_to(at.0, at.1);
        std::thread::sleep(Duration::from_millis(50));
        cursor_shape(session) == cursor
    });
}

#[test]
fn a_resize_handle_over_the_window_beside_it_gives_way_and_over_the_desktop_still_resizes() {
    let (_prefix, mut session) = start("// every bundled plugin is on\n");
    let mut below = open(&mut session, "beside", (300, 200));
    let heard_below = below.pointer();
    let _top = open(&mut session, "top", (300, 200));
    wait_focused(&mut session, "top");
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    let near = rect_of(&session, "beside").expect("the window beside");
    let top = rect_of(&session, "top").expect("the top window");
    let gap = top.0 - (near.0 + near.2);
    assert!(
        (0.0..10.0).contains(&gap) && top.1 < near.1 + near.3 && near.1 < top.1 + top.3,
        "the top window is placed just right of the other, inside its 20 pixel reach: {near:?} and {top:?}"
    );
    let inside_edge = (near.0 + near.2 - 10.0) as u32;
    let raise_top = |session: &mut Gnoblin, pointer: &mut Pointer| {
        pointer.move_to((top.0 + top.2 / 2.0) as u32, (top.1 + top.3 / 2.0) as u32);
        pointer.click(BUTTON_LEFT);
        wait_focused(session, "top");
    };

    // 10 pixels inside the neighbour's content, under the top window's left handle: its client has the pointer and hears the press.
    let on_content = (inside_edge, (near.1 + near.3 / 2.0) as u32);
    hover(
        &mut session,
        &mut pointer,
        on_content,
        "",
        "the neighbour's content keeps the cursor",
    );
    session.wait_for("the neighbour's client has the pointer", |_| {
        below.roundtrip();
        heard_below.over()
    });
    let presses = heard_below.presses();
    pointer.click(BUTTON_LEFT);
    session.wait_for("the neighbour's client hears the press", |_| {
        below.roundtrip();
        heard_below.presses() > presses
    });
    wait_focused(&mut session, "beside");
    assert_eq!(
        rect_of(&session, "top"),
        Some(top),
        "the press on the content resizes nothing"
    );
    raise_top(&mut session, &mut pointer);

    // 10 pixels inside the neighbour's titlebar, on its close button: the button has the pointer, not the handle.
    let (_, close) = button_of(&session, "beside", "window-close-symbolic").expect("the close button");
    let on_titlebar = (inside_edge, (close.1 + close.3 / 2.0) as u32);
    assert!(
        (close.0..close.0 + close.2).contains(&f64::from(on_titlebar.0)),
        "10 pixels inside the edge is on the close button: {close:?}"
    );
    hover(
        &mut session,
        &mut pointer,
        on_titlebar,
        "",
        "the neighbour's titlebar keeps the cursor",
    );
    session.wait_for("the neighbour's close button is under the pointer", |session| {
        button_of(session, "beside", "window-close-symbolic").is_some_and(|(button, _)| hovered(&button))
    });

    // In the gap between them, and 15 pixels right of the top window over the desktop, the handles are the top window's.
    let in_gap = ((top.0 - gap / 2.0) as u32, (top.1 + top.3 / 2.0) as u32);
    hover(
        &mut session,
        &mut pointer,
        in_gap,
        "w-resize",
        "the gap shows the left handle's cursor",
    );
    let at = right_of(&mut session, &mut pointer, "top", 15.0, "e-resize");
    drag_right(&mut pointer, at, 50);
    session.wait_for(
        "a drag from 15 pixels right of the top window widens it by 50",
        |session| rect_of(session, "top").is_some_and(|now| now.2 == top.2 + 50.0 && now.0 == top.0),
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_super_drag_of_60_pixels_moves_a_window_exactly_60() {
    let (_prefix, mut session) = start("// every bundled plugin is on\n");
    let _first = open(&mut session, "first", (300, 200));
    let _dragged = open(&mut session, "dragged", (300, 200));
    let placed = rect_of(&session, "dragged").expect("the window");
    let from = ((placed.0 + placed.2 / 2.0) as u32, (placed.1 + placed.3 / 2.0) as u32);
    assert_eq!(from.0, 454, "the window's middle is at x 454: {placed:?}");
    // From 454 to 514: past the screen's middle, where an absolute move once landed a pixel short.
    super_drag(&session, "dragged", |(x, y)| (x + 60, y));
    session.wait_for("the window moves 60 pixels right", |session| {
        rect_of(session, "dragged").is_some_and(|now| now.0 == placed.0 + 60.0)
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        rect_of(&session, "dragged"),
        Some((placed.0 + 60.0, placed.1, placed.2, placed.3)),
        "the window moved exactly 60 pixels and stayed"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// The shadowed window's geometry inside its buffer: an 80 pixel shadow round it, which its input region leaves out.
const SHADOWED: (i32, i32, i32, i32) = (80, 80, 300, 200);

#[test]
fn a_resize_handle_under_the_shadow_of_a_window_above_still_resizes() {
    let (_prefix, mut session) = start("// every bundled plugin is on\n");
    let _below = open(&mut session, "below", (300, 200));
    let mut shadowed = Mapper::connect(&session.wayland())
        .requesting_client_side()
        .with_window_geometry(SHADOWED);
    shadowed.map_window_sized("shadowed", "shadowed", SHADOWED.2 + 160, SHADOWED.3 + 160);
    shadowed.input_region(0, &[SHADOWED]);
    wait_focused(&mut session, "shadowed");
    // Move the window below 60 pixels left, so the shadow of the window beside it, and not that window's own left handle, lies
    // over its right handle; then raise the shadowed window again.
    let placed = rect_of(&session, "below").expect("the window below");
    super_drag(&session, "below", |(x, y)| (x - 60, y));
    session.wait_for("the window below moves 60 pixels left", |session| {
        rect_of(session, "below").is_some_and(|now| now.0 <= placed.0 - 50.0)
    });
    let above = rect_of(&session, "shadowed").expect("the shadowed window");
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    pointer.move_to((above.0 + above.2 / 2.0) as u32, (above.1 + above.3 / 2.0) as u32);
    pointer.click(BUTTON_LEFT);
    wait_focused(&mut session, "shadowed");
    let below = rect_of(&session, "below").expect("the window below");
    let on_handle = ((below.0 + below.2 + 5.0) as u32, (below.1 + below.3 / 2.0) as u32);
    let x = f64::from(on_handle.0);
    assert!(
        above.0 - 80.0 < x && x < above.0 - 25.0 && above.1 - 80.0 < f64::from(on_handle.1),
        "5 pixels right of the window below lies under the shadow, clear of the shadowed window's own handle: {below:?}, {above:?}"
    );

    hover(
        &mut session,
        &mut pointer,
        on_handle,
        "e-resize",
        "the right handle of the window below has the cursor under the shadow",
    );
    drag_right(&mut pointer, on_handle, 20);
    session.wait_for(
        "a drag from under the shadow widens the window below by 20",
        |session| rect_of(session, "below").is_some_and(|now| now.2 == below.2 + 20.0 && now.0 == below.0),
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}
