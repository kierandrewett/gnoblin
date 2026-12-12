//! A window its client unmaps (it commits no buffer) and maps again, under the bundled plugins: the shipped binary with every
//! bundled plugin running and a real client. What is asserted is what the client is told (its configures, the keyboard's enter and
//! leave) and what the compositor's tree holds.

use crate::client_dnd::{bundled_session, bundled_session_with, placed};
use crate::desktop_windows::window_of;
use crate::popups::drag_window;
use crate::screen_of;
use crate::support::native_plugin::{Gnoblin, Pointer};
use crate::support::{Mapper, STATE_ACTIVATED, Window, scene};
use crate::two_outputs::{self, DECLARED, OUTPUT, open_on, screens};

/// The window geometry the client sets, inside a buffer with a shadow round it, as a toolkit that draws its own shadow does.
const GEOMETRY: (i32, i32, i32, i32) = (12, 5, 183, 97);
/// The client's buffer: the window geometry and the shadow.
const BUFFER: (i32, i32) = (215, 108);

/// gnoblin #726: a window that maps again is sized from what it committed, as at its first map. The compositor's record of what it
/// had published to the window's old node outlived the node, so the new node never had its size and std sized it 800 by 600, its size
/// for a window that committed none.
#[test]
fn a_window_that_maps_again_keeps_its_size() {
    let (_prefix, mut session) = bundled_session();
    let mut client = Mapper::connect(&session.wayland())
        .requesting_client_side()
        .with_window_geometry(GEOMETRY);
    client.map_window_sized("remap", "remap", BUFFER.0, BUFFER.1);
    let first = placed(&mut session, "remap");
    assert_eq!((first.width, first.height), (183.0, 97.0), "the first map");
    client.unmap_window(0);
    // The node fades out before it goes; a window that maps again while it fades keeps it.
    session.wait_for("the window's node goes", |session| scene(&session.ipc()).is_empty());
    let configured = client.configure_log(0).len();
    client.remap_window(0, "remap", "remap", BUFFER.0, BUFFER.1);
    session.wait_for("the window maps again with a size", |session| {
        window_of(session, "remap").is_some_and(|window| window.width > 0.0 && window.height > 0.0)
    });
    let again = window_of(&session, "remap").expect("the window");
    assert_eq!(
        (again.width, again.height),
        (183.0, 97.0),
        "the window's node after it mapped again"
    );
    placed(&mut session, "remap");
    client.roundtrip();
    assert!(
        client.configure_log(0)[configured..]
            .iter()
            .all(|(width, height, _)| (*width, *height) == (0, 0) || (*width, *height) == (183, 97)),
        "the window was configured to a size it never committed: {:?}",
        &client.configure_log(0)[configured..]
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// gnoblin #726: a window that unmaps loses the keyboard, so no key goes to a window nobody can see, and has it again when it maps:
/// at once while its node still fades out, and as a new window the focus policy answers once the node went.
#[test]
fn a_window_that_unmaps_loses_the_keyboard_and_has_it_again_when_it_maps() {
    let (_prefix, mut session) = bundled_session();
    let mut client = Mapper::connect(&session.wayland())
        .requesting_client_side()
        .with_window_geometry(GEOMETRY);
    let keys = client.keyboard();
    client.map_window_sized("remap", "remap", BUFFER.0, BUFFER.1);
    placed(&mut session, "remap");
    session.wait_for("the window has the keyboard", |_| {
        client.roundtrip();
        keys.holding() && client.states(0).contains(&STATE_ACTIVATED)
    });
    client.unmap_window(0);
    session.wait_for("the keyboard leaves the unmapped window", |_| {
        client.roundtrip();
        !keys.holding()
    });
    client.remap_window(0, "remap", "remap", BUFFER.0, BUFFER.1);
    session.wait_for(
        "the window that mapped again as it faded is activated and has the keyboard",
        |_| {
            client.roundtrip();
            keys.holding() && client.states(0).contains(&STATE_ACTIVATED)
        },
    );
    client.unmap_window(0);
    session.wait_for("the keyboard leaves the window unmapped again", |_| {
        client.roundtrip();
        !keys.holding()
    });
    session.wait_for("the window's node goes", |session| scene(&session.ipc()).is_empty());
    client.remap_window(0, "remap", "remap", BUFFER.0, BUFFER.1);
    session.wait_for(
        "the window that mapped again on a new node is activated and has the keyboard",
        |_| {
            client.roundtrip();
            keys.holding() && client.states(0).contains(&STATE_ACTIVATED)
        },
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// A pointer over the session's one output.
fn pointer_of(session: &Gnoblin) -> Pointer {
    let (width, height) = screen_of(session);
    Pointer::connect(&session.wayland(), (width as u32, height as u32))
}

/// Unmaps window number `window` of `client`, the window of `app`, and waits until its node has left the tree: it faded out and
/// went. The node is followed by its id: the unmap resets the toplevel's app id, so the fading node no longer carries it.
fn unmap_until_gone(session: &mut Gnoblin, client: &mut Mapper, window: usize, app: &str) {
    let node = window_of(session, app).expect("the mapped window").id;
    client.unmap_window(window);
    session.wait_for(&format!("the node of {app} goes"), |session| {
        scene(&session.ipc()).iter().all(|window| window.id != node)
    });
}

/// Waits until the window of `app` is at `at`, as (x, y, width, height), and returns it.
fn wait_at(session: &mut Gnoblin, app: &str, at: (f64, f64, f64, f64)) -> Window {
    session.wait_for(&format!("{app} is at {at:?}"), |session| {
        window_of(session, app).is_some_and(|window| (window.x, window.y, window.width, window.height) == at)
    });
    window_of(session, app).expect("the window")
}

/// A floating window its client unmaps and maps again goes back where the user left it, with the size it commits, and takes the
/// keyboard as a new window does. It was placed as a new window: at the top left of the work area, the first free spot.
#[test]
fn a_floating_window_that_maps_again_goes_back_where_it_was() {
    let (_prefix, mut session) = bundled_session();
    let mut pointer = pointer_of(&session);
    let mut client = Mapper::connect(&session.wayland())
        .requesting_client_side()
        .with_window_geometry(GEOMETRY);
    client.listen_pointer();
    let keys = client.keyboard();
    client.map_window_sized("back", "back", BUFFER.0, BUFFER.1);
    placed(&mut session, "back");
    drag_window(&mut session, &mut client, &mut pointer, "back", (300.0, 250.0));
    unmap_until_gone(&mut session, &mut client, 0, "back");
    client.remap_window(0, "back", "back", BUFFER.0, BUFFER.1);
    wait_at(&mut session, "back", (300.0, 250.0, 183.0, 97.0));
    session.wait_for("the window that went back has the keyboard and is activated", |_| {
        client.roundtrip();
        keys.holding() && client.states(0).contains(&STATE_ACTIVATED)
    });
    // It stays there: nothing places it again a turn later.
    placed(&mut session, "back");
    wait_at(&mut session, "back", (300.0, 250.0, 183.0, 97.0));
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// A window whose remembered place is on no output's work area any more (its output moved away) is placed as a new window.
#[test]
fn a_window_whose_place_is_on_no_output_any_more_is_placed_as_new() {
    let mut two = two_outputs::start(DECLARED);
    let session = &mut two.session;
    let mut pointer = Pointer::connect(&session.wayland(), two_outputs::LAYOUT);
    let mut client = open_on(session, &mut pointer, OUTPUT.0, "away");
    let before = window_of(session, "away").expect("the window");
    assert!(before.x >= f64::from(OUTPUT.0), "the window is on NESTED-2: {before:?}");
    unmap_until_gone(session, &mut client, 0, "away");
    // NESTED-2 goes under NESTED-1: no output's work area holds the place right of NESTED-1 the window had.
    let (w, h) = (OUTPUT.0, OUTPUT.1);
    session.home().write(
        "config/gnoblin/config.kdl",
        &format!(
            "compositor {{\n    nested-outputs 2\n    nested-width {w}\n    nested-height {h}\n}}\n\
             output \"NESTED-1\" {{\n    position x=0 y=0\n}}\n\
             output \"NESTED-2\" {{\n    position x=0 y={h}\n}}\n{DECLARED}"
        ),
    );
    session.wait_for("NESTED-2 is under NESTED-1", |session| {
        screens(session)
            .iter()
            .any(|screen| screen.0 == "NESTED-2" && (screen.1, screen.2) == (0.0, f64::from(h)))
    });
    client.remap_window(0, "away", "away", 300, 200);
    let mut last = None;
    session.wait_for("the window is placed inside an output", |session| {
        let Some(window) = window_of(session, "away").filter(|window| window.width > 0.0) else {
            return false;
        };
        let inside = screens(session).iter().any(|screen| {
            window.x >= screen.1
                && window.y >= screen.2
                && window.x + window.width <= screen.1 + screen.3
                && window.y + window.height <= screen.2 + screen.4
        });
        let settled = inside && last.as_ref() == Some(&window);
        last = Some(window);
        settled
    });
    let after = window_of(session, "away").expect("the window");
    assert_ne!(
        (after.x, after.y),
        (before.x, before.y),
        "the window went back to a place no output shows"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// A dialog that maps again is centred in its parent again, wherever the parent went while the dialog was gone: a dialog keeps no
/// place of its own.
#[test]
fn a_dialog_that_maps_again_is_centred_in_its_parent() {
    let (_prefix, mut session) = bundled_session();
    let mut pointer = pointer_of(&session);
    let mut client = Mapper::connect(&session.wayland()).requesting_client_side();
    client.listen_pointer();
    client.map_window_sized("parent", "parent", 400, 300);
    placed(&mut session, "parent");
    client.map_dialog("dialog", "dialog", 200, 100, 0);
    let centred = |session: &Gnoblin| {
        let (Some(parent), Some(dialog)) = (window_of(session, "parent"), window_of(session, "dialog")) else {
            return false;
        };
        (dialog.x, dialog.y, dialog.width)
            == (
                parent.x + ((parent.width - 200.0) / 2.0).floor(),
                parent.y + ((parent.height - 100.0) / 2.0).floor(),
                200.0,
            )
    };
    session.wait_for("the dialog is centred in its parent", |session| centred(session));
    unmap_until_gone(&mut session, &mut client, 1, "dialog");
    drag_window(&mut session, &mut client, &mut pointer, "parent", (350.0, 200.0));
    client.remap_dialog(1, "dialog", "dialog", 200, 100, 0);
    session.wait_for(
        "the dialog that mapped again is centred in its moved parent",
        |session| centred(session),
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// A `window-rules` rule that places a window when it opens places it again when it maps again: the rule wins over the place the
/// window had.
#[test]
fn a_rule_that_places_a_window_wins_over_its_remembered_place() {
    let (_prefix, mut session) = bundled_session_with(
        "window-rules {\n    rule \"ruled\" {\n        match app-id=\"ruled\"\n        position 120 140\n    }\n}\n",
    );
    session.wait_log("the plugin window-rules runs", |line| {
        line.contains("the plugin window-rules runs from ")
    });
    let mut pointer = pointer_of(&session);
    let mut client = Mapper::connect(&session.wayland()).requesting_client_side();
    client.listen_pointer();
    client.map_window_sized("ruled", "ruled", 300, 200);
    wait_at(&mut session, "ruled", (120.0, 140.0, 300.0, 200.0));
    drag_window(&mut session, &mut client, &mut pointer, "ruled", (400.0, 300.0));
    unmap_until_gone(&mut session, &mut client, 0, "ruled");
    client.remap_window(0, "ruled", "ruled", 300, 200);
    wait_at(&mut session, "ruled", (120.0, 140.0, 300.0, 200.0));
    placed(&mut session, "ruled");
    wait_at(&mut session, "ruled", (120.0, 140.0, 300.0, 200.0));
    assert!(session.exited().is_none(), "{}", session.log_text());
}
