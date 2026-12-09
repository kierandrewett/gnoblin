//! The bundled `safe-areas` plugin, driven through `config.kdl` the way a user drives it: a real layer-shell bar, real toplevels and
//! real pointer and keyboard input. Without the plugin nothing is taken off the output and nothing holds a window inside it; with
//! it, each key of the block changes one behaviour.

use std::time::Duration;

use crate::support::native_plugin::{Pointer, Prefix, Typist};
use crate::support::{Mapper, snapshot};

use super::bundled_plugins::start;
use super::desktop_windows::{MOVE_HINT, NO_PINGS, SCREEN, open, rect_of, shows, titlebar_of, wait_focused};

use crate::support::native_plugin::{Gnoblin, KEY_ENTER, KEY_RIGHT};

/// The left pointer button.
const BUTTON_LEFT: u32 = 0x110;
/// `Alt+F7` starts the keyboard move.
const KEY_F7: u32 = 65;
/// The height of the test bar.
const BAR: u32 = 30;
/// The width of the screen, as a number.
const WIDTH: f64 = SCREEN.0 as f64;

/// A session whose `config.kdl` has `keys` as its `safe-areas` block, or no such block for `None`.
fn session_with(keys: Option<&str>) -> (Prefix, Gnoblin) {
    let section = keys.map_or(String::new(), |keys| format!("safe-areas {{\n{keys}}}\n"));
    start(&format!("{NO_PINGS}{section}"))
}

/// The connector name of the session's output.
fn connector_of(session: &Gnoblin) -> String {
    snapshot(&session.ipc())
        .into_iter()
        .filter(|node| node.class == "screen")
        .flat_map(|node| node.props)
        .find(|prop| prop.key == "connector")
        .map(|prop| prop.value_text)
        .expect("the output's connector")
}

/// Maps a window and maximises it as its client asks, and waits until it fills the width of the output.
fn maximised(session: &mut Gnoblin, app: &str) -> Mapper {
    let mut client = open(session, app, (400, 300));
    client.maximize(0);
    session.wait_for(&format!("{app} is maximised and fills the width"), |session| {
        rect_of(session, app).is_some_and(|(_, _, width, _)| width >= WIDTH - 2.0)
    });
    client
}

/// Drags the window of `app` by its titlebar to the right edge of the output, and returns where its right side is when it rests.
fn dragged_to_the_right_edge(session: &mut Gnoblin, pointer: &mut Pointer, app: &str) -> f64 {
    let mut at = None;
    session.wait_for(&format!("{app} has a titlebar"), |session| {
        at = titlebar_of(session, app);
        at.is_some()
    });
    let (x, y) = at.expect("the titlebar");
    pointer.move_to(x as u32, y as u32);
    pointer.button(BUTTON_LEFT, true);
    let mut here = x as u32;
    while here < SCREEN.0 - 24 {
        here = (here + 60).min(SCREEN.0 - 24);
        pointer.move_to(here, y as u32);
        std::thread::sleep(Duration::from_millis(30));
    }
    pointer.button(BUTTON_LEFT, false);
    std::thread::sleep(Duration::from_millis(400));
    let (left, _, width, _) = rect_of(session, app).expect("the window");
    left + width
}

/// Moves the window of `app` to the right with the keyboard move mode until it has gone `steps` times 16 pixels, and returns where its
/// right side is.
fn moved_right_with_keys(session: &mut Gnoblin, app: &str, steps: usize) -> f64 {
    let mut keys = Typist::connect(&session.wayland());
    wait_focused(session, app);
    keys.alt_plus(KEY_F7);
    session.wait_for("Alt+F7 starts the move", |session| shows(session, MOVE_HINT));
    for _ in 0..steps {
        keys.tap(KEY_RIGHT);
    }
    keys.tap(KEY_ENTER);
    session.wait_for("Return ends the move", |session| !shows(session, MOVE_HINT));
    let (left, _, width, _) = rect_of(session, app).expect("the window");
    left + width
}

#[test]
fn without_the_plugin_a_bar_takes_nothing_off_and_a_window_goes_past_the_edge() {
    let (_prefix, mut session) = session_with(None);
    let mut bar = Mapper::connect(&session.wayland());
    bar.map_bar("test-bar", BAR);
    let _window = maximised(&mut session, "big");
    let (_, y, _, _) = rect_of(&session, "big").expect("the window");
    assert!(
        y < f64::from(BAR),
        "the maximised window starts above the bar's edge, under it: {y}"
    );

    let _small = open(&mut session, "small", (400, 300));
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    let right = dragged_to_the_right_edge(&mut session, &mut pointer, "small");
    assert!(right > WIDTH, "the window rests past the edge: right side at {right}");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn with_the_plugin_a_maximised_window_is_below_the_bar_and_a_drag_is_held_inside() {
    let (_prefix, mut session) = session_with(Some(""));
    let _window = maximised(&mut session, "big");
    let (_, before, _, _) = rect_of(&session, "big").expect("the window");
    assert!(
        before < f64::from(BAR),
        "with no bar the window starts at the top: {before}"
    );

    // A bar appears: the maximised window follows the area it publishes.
    let mut bar = Mapper::connect(&session.wayland());
    bar.map_bar("test-bar", BAR);
    session.wait_for("the maximised window is refitted below the bar", |session| {
        rect_of(session, "big").is_some_and(|(_, y, _, _)| y >= f64::from(BAR))
    });

    let _small = open(&mut session, "small", (400, 300));
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    let right = dragged_to_the_right_edge(&mut session, &mut pointer, "small");
    assert!(right <= WIDTH, "the window is held inside: right side at {right}");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn layer_shell_false_ignores_the_bar() {
    let (_prefix, mut session) = session_with(Some("    layer-shell false\n"));
    let mut bar = Mapper::connect(&session.wayland());
    bar.map_bar("test-bar", BAR);
    let _window = maximised(&mut session, "big");
    std::thread::sleep(Duration::from_millis(500));
    let (_, y, _, _) = rect_of(&session, "big").expect("the window");
    assert!(
        y < f64::from(BAR),
        "a bar that does not count leaves the window under it: {y}"
    );
}

#[test]
fn a_margin_is_kept_free_and_an_output_block_overrides_it() {
    let (_prefix, mut session) = session_with(Some("    margin top=60\n"));
    let _window = maximised(&mut session, "margin");
    session.wait_for("the margin keeps the maximised window 60 pixels down", |session| {
        rect_of(session, "margin").is_some_and(|(_, y, _, _)| y >= 60.0)
    });
    drop(session);

    let connector = {
        let (_probe_prefix, probe) = session_with(None);
        connector_of(&probe)
    };
    let (_prefix, mut session) = session_with(Some(&format!(
        "    margin top=60\n    output \"{connector}\" {{\n        margin top=120\n    }}\n"
    )));
    let _window = maximised(&mut session, "override");
    session.wait_for("the output's own margin wins", |session| {
        rect_of(session, "override").is_some_and(|(_, y, _, _)| y >= 120.0)
    });
}

#[test]
fn the_keyboard_key_holds_the_keyboard_move_inside_and_off_lets_it_go() {
    for (keys, held) in [
        ("", true),
        ("    keep-inside {\n        keyboard false\n    }\n", false),
    ] {
        let (_prefix, mut session) = session_with(Some(keys));
        let _window = open(&mut session, "keys", (400, 300));
        let right = moved_right_with_keys(&mut session, "keys", 70);
        assert_eq!(right <= WIDTH, held, "keys {keys:?}: right side at {right}");
    }
}

#[test]
fn the_drag_key_off_lets_a_drag_go_past_the_edge() {
    let (_prefix, mut session) = session_with(Some("    keep-inside {\n        drag false\n    }\n"));
    let _window = open(&mut session, "drag", (400, 300));
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    let right = dragged_to_the_right_edge(&mut session, &mut pointer, "drag");
    assert!(
        right > WIDTH,
        "drag false: the window rests past the edge, right side at {right}"
    );
}

#[test]
fn the_area_change_key_fits_a_floating_window_when_a_bar_appears() {
    for (keys, moves) in [
        ("", true),
        ("    keep-inside {\n        area-change false\n    }\n", false),
    ] {
        let (_prefix, mut session) = session_with(Some(keys));
        let _window = open(&mut session, "float", (400, 300));
        let (_, before, _, _) = rect_of(&session, "float").expect("the window");
        let mut bar = Mapper::connect(&session.wayland());
        bar.map_bar("test-bar", 400);
        if moves {
            session.wait_for("the floating window is fitted below the bar", |session| {
                rect_of(session, "float").is_some_and(|(_, y, _, _)| y >= 400.0)
            });
        } else {
            std::thread::sleep(Duration::from_millis(1200));
            let (_, after, _, _) = rect_of(&session, "float").expect("the window");
            assert_eq!(after, before, "area-change false leaves the window where it was");
        }
    }
}

#[test]
fn the_new_windows_key_fits_a_window_that_opens_larger_than_the_area() {
    for (keys, shrunk) in [
        ("", true),
        ("    keep-inside {\n        new-windows false\n    }\n", false),
    ] {
        let (_prefix, mut session) = session_with(Some(keys));
        let _window = open(&mut session, "large", (1500, 1000));
        std::thread::sleep(Duration::from_millis(800));
        let (_, _, width, height) = rect_of(&session, "large").expect("the window");
        assert_eq!(
            width <= WIDTH && height <= f64::from(SCREEN.1),
            shrunk,
            "keys {keys:?}: the window is {width} by {height}"
        );
    }
}
