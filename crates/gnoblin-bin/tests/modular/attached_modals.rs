//! A modal dialog and the window it blocks move as one, in a real session: the shipped binary with every bundled plugin, a real
//! client with a parent window and a modal child (`xdg_dialog_v1.set_modal`), or X11 windows with `WM_TRANSIENT_FOR` and
//! `_NET_WM_STATE_MODAL`, and a virtual pointer and keyboard. Each test runs on the software renderer and on GLES.
//!
//! The user takes hold of the dialog (a move request the client makes when its header is dragged, a Super+drag, or the keyboard move
//! mode) and the window it is attached to goes by the same distance, so the pair stays as the client placed it. What is not
//! modal moves alone, and a parent that cannot be moved (maximised) holds its modal where it is.
//!
//! # Failure modes
//!
//! 1. **The parent stays behind.** Dragging a modal left the window it blocks where it was, so the dialog came off it. Covered by
//!    `a_move_request_of_a_modal_moves_its_parent_with_it`, `a_super_drag_of_a_modal_moves_its_parent_with_it`,
//!    `the_keyboard_move_of_a_modal_moves_its_parent_and_escape_puts_both_back` and `a_super_drag_of_an_x11_modal_moves_its_parent_with_it`.
//! 2. **A dialog that is not modal takes its parent.** Covered by `a_dialog_that_is_not_modal_moves_alone`.
//! 3. **A parent that cannot move is left behind anyway.** Covered by `a_modal_of_a_maximised_window_is_held_by_it`.

use std::time::Duration;

use crate::client_dnd::{bundled_session_with, placed, x11_session_with};
use crate::desktop_windows::{MOVE_HINT, shows, wait_focused, window_of};
use crate::screen_of;
use crate::support::native_plugin::{BTN_LEFT, Gnoblin, KEY_ENTER, KEY_ESC, KEY_RIGHT, Pointer, Prefix, Typist};
use crate::support::{Mapper, Window, snapshot};

use super::x11_decorations::Client;

/// `Alt+F7` starts the keyboard move.
const KEY_F7: u32 = 65;

/// How far a drag takes the dialog, in logical pixels.
const DRAG: (f64, f64) = (80.0, 50.0);

/// How long the pair must hold still to count as not moved.
const QUIET: Duration = Duration::from_millis(1000);

/// The session's `config.kdl` section that picks the renderer.
fn renderer_section(renderer: &str) -> String {
    format!("compositor {{\n    renderer \"{renderer}\"\n}}\n")
}

/// A session of the bundled plugins that draws with `renderer`.
fn session_on(renderer: &str) -> (Prefix, Gnoblin) {
    bundled_session_with(&renderer_section(renderer))
}

/// The window of `app`, which the test knows is mapped.
fn window(session: &Gnoblin, app: &str) -> Window {
    window_of(session, app).unwrap_or_else(|| panic!("a window of {app}"))
}

/// What the tree says of the window of `app`: its `kind` (`normal` is not carried in a snapshot) and the node it names as its parent.
fn kind_of(session: &Gnoblin, app: &str) -> Option<(String, u64)> {
    snapshot(&session.ipc())
        .into_iter()
        .find(|node| node.class == "window" && node.app_id == app)
        .map(|node| {
            let kind = node
                .props
                .iter()
                .find(|prop| prop.key == "kind")
                .map_or_else(|| "normal".to_owned(), |prop| prop.value_text.clone());
            let parent = node
                .props
                .iter()
                .find(|prop| prop.key == "parent_window")
                .map_or(0, |prop| prop.value_node);
            (kind, parent)
        })
}

/// Waits until the dialog `app` is a `kind` of the window `parent` and sits in the middle of it, and returns both.
fn wait_attached(session: &mut Gnoblin, app: &str, kind: &str, parent: &str) -> (Window, Window) {
    let parent_node = window(session, parent).id;
    session.wait_for(&format!("{app} is a `{kind}` of {parent}"), |session| {
        kind_of(session, app) == Some((kind.to_owned(), parent_node))
    });
    session.wait_for(&format!("{app} is in the middle of {parent}"), |session| {
        let (Some(inner), Some(outer)) = (window_of(session, app), window_of(session, parent)) else {
            return false;
        };
        (inner.x, inner.y)
            == (
                outer.x + ((outer.width - inner.width) / 2.0).floor(),
                outer.y + ((outer.height - inner.height) / 2.0).floor(),
            )
    });
    let (outer, inner) = (placed(session, parent), placed(session, app));
    (outer, inner)
}

/// Where a window is: its place, as the tree has it.
fn at(window: &Window) -> (f64, f64) {
    (window.x, window.y)
}

/// Waits until the parent and its dialog are at `parent` and `dialog`.
fn wait_pair(session: &mut Gnoblin, parent: (f64, f64), dialog: (f64, f64)) {
    session.wait_for(
        &format!("the parent is at {parent:?} and its dialog at {dialog:?}"),
        |session| {
            window_of(session, "parent").map(|window| at(&window)) == Some(parent)
                && window_of(session, "dialog").map(|window| at(&window)) == Some(dialog)
        },
    );
}

/// Checks that neither window moves for [`QUIET`].
fn assert_held(session: &Gnoblin, parent: (f64, f64), dialog: (f64, f64)) {
    std::thread::sleep(QUIET);
    assert_eq!(at(&window(session, "parent")), parent, "the parent moved");
    assert_eq!(at(&window(session, "dialog")), dialog, "the dialog moved");
}

/// The place `from` is taken to by [`DRAG`].
fn dragged(from: (f64, f64)) -> (f64, f64) {
    (from.0 + DRAG.0, from.1 + DRAG.1)
}

/// A client with a parent window and a dialog that is `modal` or not, placed, and where the two are.
fn pair(session: &mut Gnoblin, modal: bool) -> (Mapper, Window, Window) {
    let mut client = Mapper::connect(&session.wayland()).requesting_client_side();
    client.listen_pointer();
    client.map_window_sized("parent", "parent", 400, 300);
    placed(session, "parent");
    client.map_dialog("dialog", "dialog", 200, 100, 0);
    let kind = if modal {
        client.modal(1);
        "modal"
    } else {
        client.dialog(1);
        "dialog"
    };
    let (parent, dialog) = wait_attached(session, "dialog", kind, "parent");
    (client, parent, dialog)
}

/// A virtual pointer over the session's output.
fn pointer_of(session: &Gnoblin) -> Pointer {
    let (width, height) = screen_of(session);
    Pointer::connect(&session.wayland(), (width as u32, height as u32))
}

/// Presses on the dialog and has its client ask to move it, as a toolkit does when its header is dragged, then drags the pointer by
/// [`DRAG`] in steps, the button still down. The pointer is returned pressed.
fn drag_with_a_request(session: &mut Gnoblin, client: &mut Mapper, pointer: &mut Pointer, dialog: &Window) {
    let grip = (dialog.x + 20.0, dialog.y + 20.0);
    pointer.move_to(grip.0 as u32, grip.1 as u32);
    let before = client.press_serial();
    pointer.button(BTN_LEFT, true);
    session.wait_for("the client hears the press", |_| {
        client.roundtrip();
        client.press_serial() != before
    });
    client.request_move(1);
    for step in 1..=4 {
        let part = f64::from(step) / 4.0;
        pointer.move_to((grip.0 + DRAG.0 * part) as u32, (grip.1 + DRAG.1 * part) as u32);
    }
}

fn a_move_request_of_a_modal_moves_its_parent_with_it(renderer: &str) {
    let (_prefix, mut session) = session_on(renderer);
    let (mut client, parent, dialog) = pair(&mut session, true);
    let mut pointer = pointer_of(&session);
    drag_with_a_request(&mut session, &mut client, &mut pointer, &dialog);
    wait_pair(&mut session, dragged(at(&parent)), dragged(at(&dialog)));
    pointer.button(BTN_LEFT, false);
    assert_held(&session, dragged(at(&parent)), dragged(at(&dialog)));
    assert!(session.exited().is_none(), "{}", session.log_text());
}

fn a_super_drag_of_a_modal_moves_its_parent_with_it(renderer: &str) {
    let (_prefix, mut session) = session_on(renderer);
    let (_client, parent, dialog) = pair(&mut session, true);
    let mut pointer = pointer_of(&session);
    let mut keys = Typist::connect(&session.wayland());
    let grip = (dialog.x + 20.0, dialog.y + 20.0);
    pointer.move_to(grip.0 as u32, grip.1 as u32);
    keys.hold_super();
    pointer.button(BTN_LEFT, true);
    for step in 1..=4 {
        let part = f64::from(step) / 4.0;
        pointer.move_to((grip.0 + DRAG.0 * part) as u32, (grip.1 + DRAG.1 * part) as u32);
    }
    wait_pair(&mut session, dragged(at(&parent)), dragged(at(&dialog)));
    pointer.button(BTN_LEFT, false);
    keys.release_super();
    assert_held(&session, dragged(at(&parent)), dragged(at(&dialog)));
    assert!(session.exited().is_none(), "{}", session.log_text());
}

fn the_keyboard_move_of_a_modal_moves_its_parent_and_escape_puts_both_back(renderer: &str) {
    let (_prefix, mut session) = session_on(renderer);
    let (_client, parent, dialog) = pair(&mut session, true);
    wait_focused(&mut session, "dialog");
    let mut keys = Typist::connect(&session.wayland());

    // Escape puts both windows back where the mode found them.
    keys.alt_plus(KEY_F7);
    session.wait_for("Alt+F7 starts the move", |session| shows(session, MOVE_HINT));
    for _ in 0..3 {
        keys.tap(KEY_RIGHT);
    }
    wait_pair(&mut session, (parent.x + 48.0, parent.y), (dialog.x + 48.0, dialog.y));
    keys.tap(KEY_ESC);
    session.wait_for("Escape ends the move", |session| !shows(session, MOVE_HINT));
    wait_pair(&mut session, at(&parent), at(&dialog));

    // Return keeps them where the keys took them.
    wait_focused(&mut session, "dialog");
    keys.alt_plus(KEY_F7);
    session.wait_for("Alt+F7 starts the move again", |session| shows(session, MOVE_HINT));
    for _ in 0..2 {
        keys.tap(KEY_RIGHT);
    }
    keys.tap(KEY_ENTER);
    session.wait_for("Return ends the move", |session| !shows(session, MOVE_HINT));
    wait_pair(&mut session, (parent.x + 32.0, parent.y), (dialog.x + 32.0, dialog.y));
    assert_held(&session, (parent.x + 32.0, parent.y), (dialog.x + 32.0, dialog.y));
    assert!(session.exited().is_none(), "{}", session.log_text());
}

fn a_dialog_that_is_not_modal_moves_alone(renderer: &str) {
    let (_prefix, mut session) = session_on(renderer);
    let (mut client, parent, dialog) = pair(&mut session, false);
    let mut pointer = pointer_of(&session);
    drag_with_a_request(&mut session, &mut client, &mut pointer, &dialog);
    wait_pair(&mut session, at(&parent), dragged(at(&dialog)));
    pointer.button(BTN_LEFT, false);
    assert_held(&session, at(&parent), dragged(at(&dialog)));
    assert!(session.exited().is_none(), "{}", session.log_text());
}

fn a_modal_of_a_maximised_window_is_held_by_it(renderer: &str) {
    let (_prefix, mut session) = session_on(renderer);
    let (mut client, _parent, _dialog) = pair(&mut session, true);
    client.maximize(0);
    let (width, _) = screen_of(&session);
    session.wait_for("the parent is maximised", |session| {
        window_of(session, "parent").is_some_and(|window| window.width >= width as f64 - 2.0)
    });
    // The dialog follows its parent to the new place; it then holds there.
    let (parent, dialog) = (placed(&mut session, "parent"), placed(&mut session, "dialog"));
    let mut pointer = pointer_of(&session);
    drag_with_a_request(&mut session, &mut client, &mut pointer, &dialog);
    pointer.button(BTN_LEFT, false);
    assert_held(&session, at(&parent), at(&dialog));
    assert!(session.exited().is_none(), "{}", session.log_text());
}

fn a_super_drag_of_an_x11_modal_moves_its_parent_with_it(renderer: &str) {
    let Some((_prefix, mut session, display)) = x11_session_with(&renderer_section(renderer)) else {
        return;
    };
    let main = Client::map(&display, "parent", None);
    placed(&mut session, "parent");
    let _dialog = Client::map_dialog(&display, "dialog", &main, true);
    let (parent, dialog) = wait_attached(&mut session, "dialog", "modal", "parent");
    let mut pointer = pointer_of(&session);
    let mut keys = Typist::connect(&session.wayland());
    // The middle of the dialog: it covers the parent there.
    let grip = (dialog.x + dialog.width / 2.0, dialog.y + dialog.height / 2.0);
    pointer.move_to(grip.0 as u32, grip.1 as u32);
    keys.hold_super();
    pointer.button(BTN_LEFT, true);
    for step in 1..=4 {
        let part = f64::from(step) / 4.0;
        pointer.move_to((grip.0 + DRAG.0 * part) as u32, (grip.1 + DRAG.1 * part) as u32);
    }
    wait_pair(&mut session, dragged(at(&parent)), dragged(at(&dialog)));
    pointer.button(BTN_LEFT, false);
    keys.release_super();
    assert_held(&session, dragged(at(&parent)), dragged(at(&dialog)));
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Runs each test on both renderers: `software::name` and `gles::name`.
macro_rules! on_both_renderers {
    ($($name:ident),+ $(,)?) => {
        mod software {
            $(#[test]
            fn $name() {
                super::$name("software");
            })+
        }
        mod gles {
            $(#[test]
            fn $name() {
                super::$name("gles");
            })+
        }
    };
}

on_both_renderers!(
    a_move_request_of_a_modal_moves_its_parent_with_it,
    a_super_drag_of_a_modal_moves_its_parent_with_it,
    the_keyboard_move_of_a_modal_moves_its_parent_and_escape_puts_both_back,
    a_dialog_that_is_not_modal_moves_alone,
    a_modal_of_a_maximised_window_is_held_by_it,
    a_super_drag_of_an_x11_modal_moves_its_parent_with_it,
);
