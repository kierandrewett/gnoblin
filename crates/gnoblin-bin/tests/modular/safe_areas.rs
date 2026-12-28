//! The bundled `safe-areas` plugin, driven through `config.kdl` the way a user drives it: a real layer-shell bar, real toplevels and
//! real pointer and keyboard input. Without the plugin nothing is taken off the output and nothing holds a window inside it; with
//! it, each key of the block changes one behaviour.

use std::time::Duration;

use crate::support::native_plugin::{Home, Launch, Pointer, Prefix, Typist, save_over, std_plugins, wait_plugin_state};
use crate::support::{Mapper, flag_of, snapshot};

use super::bundled_plugins::start;
use super::desktop_windows::{MOVE_HINT, NO_PINGS, SCREEN, open, rect_of, shows, titlebar_of, wait_focused, window_of};

use crate::support::native_plugin::{Gnoblin, KEY_ENTER, KEY_RIGHT};

/// The left pointer button.
const BUTTON_LEFT: u32 = 0x110;
/// `Alt+F7` starts the keyboard move.
const KEY_F7: u32 = 65;
/// The height of the test bar.
const BAR: u32 = 30;
/// The width of the screen, as a number.
const WIDTH: f64 = SCREEN.0 as f64;

/// A session whose `config.kdl` has `keys` as its `safe-areas` block, or no such block for `None`. With the block it returns once
/// the plugin has written the output's area: a plugin that has not seen the output yet fits no window, and one that sees it
/// after a window opened fits that window as an area change, whatever `keep-inside` says of new windows.
fn session_with(keys: Option<&str>) -> (Prefix, Gnoblin) {
    let section = keys.map_or(String::new(), |keys| format!("safe-areas {{\n{keys}}}\n"));
    let (prefix, mut session) = start(&format!("{NO_PINGS}{section}"));
    if keys.is_some() {
        session.wait_for("safe-areas has written the output's area", |session| {
            area_of(session).len() == 4
        });
    }
    (prefix, session)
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

/// The output's `area` as the plugin publishes it: x, y, width and height.
fn area_of(session: &Gnoblin) -> Vec<f64> {
    snapshot(&session.ipc())
        .into_iter()
        .filter(|node| node.class == "screen")
        .flat_map(|node| node.props)
        .find(|prop| prop.key == "area")
        .map(|prop| prop.value_list)
        .unwrap_or_default()
}

/// The height of the titlebar `window-frames` draws over the window of `app`: its buffer above the window's node.
fn titlebar_height(session: &Gnoblin, app: &str) -> f64 {
    let Some(window) = window_of(session, app) else {
        return 0.0;
    };
    snapshot(&session.ipc())
        .into_iter()
        .filter(|node| node.class == "buffer" && node.parent == window.id)
        .filter_map(|node| node.props.into_iter().find(|prop| prop.key == "y"))
        .map(|prop| -prop.value_double)
        .fold(0.0, f64::max)
}

#[test]
fn a_bar_with_a_margin_keeps_its_margin_and_its_zone_off_the_work_area() {
    // Waybar's `margin-top`: the bar is drawn 6 pixels down and reserves its height. The area starts below both, and a
    // maximised window fills it from there.
    const MARGIN: i32 = 6;
    let top = f64::from(BAR) + f64::from(MARGIN);
    let (_prefix, mut session) = session_with(Some(""));
    let mut bar = Mapper::connect(&session.wayland());
    bar.map_bar_with_margin("test-bar", BAR, MARGIN);
    let wanted = vec![0.0, top, WIDTH, f64::from(SCREEN.1) - top];
    session.wait_for(&format!("the area is {wanted:?}"), |session| area_of(session) == wanted);

    let _window = maximised(&mut session, "big");
    session.wait_for("the maximised window's frame starts where the area does", |session| {
        rect_of(session, "big").is_some_and(|(_, y, _, height)| {
            let titlebar = titlebar_height(session, "big");
            titlebar > 0.0 && y - titlebar == top && height + titlebar == wanted[3]
        })
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// The height of the bar the fullscreen tests reserve.
const TALL_BAR: u32 = 60;

/// Whether the window of `app` is exactly at `want`: x, y, width and height.
fn is_at(session: &Gnoblin, app: &str, want: (f64, f64, f64, f64)) -> bool {
    rect_of(session, app) == Some(want)
}

#[test]
fn a_fullscreen_window_covers_its_output_where_a_maximised_one_follows_the_area() {
    // xdg-shell: a fullscreen window fills the output, whatever a bar reserves. Maximise is the one that uses the work area.
    let (_prefix, mut session) = session_with(Some(""));
    let mut bar = Mapper::connect(&session.wayland());
    bar.map_bar("test-bar", TALL_BAR);
    let strip = f64::from(TALL_BAR);
    let (width, height) = (WIDTH, f64::from(SCREEN.1));
    let area = vec![0.0, strip, width, height - strip];
    session.wait_for(&format!("the area is {area:?}"), |session| area_of(session) == area);

    let mut client = open(&mut session, "cover", (400, 300));
    client.maximize(0);
    session.wait_for("the maximised window leaves the bar its strip", |session| {
        fills_the_output_less(session, "cover", 0.0, strip)
    });

    client.fullscreen(0);
    session.wait_for("the fullscreen window is the output's whole rectangle", |session| {
        flag_of(&session.ipc(), "cover", "fullscreen") && is_at(session, "cover", (0.0, 0.0, width, height))
    });

    client.unfullscreen(0);
    session.wait_for("leaving fullscreen goes back to the maximised area", |session| {
        !flag_of(&session.ipc(), "cover", "fullscreen") && fills_the_output_less(session, "cover", 0.0, strip)
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_fullscreen_window_keeps_covering_its_output_when_a_bar_comes_and_goes() {
    let (_prefix, mut session) = session_with(Some(""));
    let mut client = open(&mut session, "stays", (400, 300));
    client.fullscreen(0);
    let whole = (0.0, 0.0, WIDTH, f64::from(SCREEN.1));
    session.wait_for("the window covers the output", |session| is_at(session, "stays", whole));

    // The area changes under it: a bar maps, then goes.
    let mut bar = Mapper::connect(&session.wayland());
    bar.map_bar("test-bar", TALL_BAR);
    let strip = f64::from(TALL_BAR);
    session.wait_for("the bar's strip is taken off the area", |session| {
        area_of(session).get(1) == Some(&strip)
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(is_at(&session, "stays", whole), "{:?}", rect_of(&session, "stays"));
    drop(bar);
    session.wait_for("the strip is back", |session| area_of(session).get(1) == Some(&0.0));
    std::thread::sleep(Duration::from_millis(300));
    assert!(is_at(&session, "stays", whole), "{:?}", rect_of(&session, "stays"));
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_window_that_opens_fullscreen_covers_its_output_under_a_bar() {
    let (_prefix, mut session) = session_with(Some(""));
    let mut bar = Mapper::connect(&session.wayland());
    bar.map_bar("test-bar", TALL_BAR);
    let strip = f64::from(TALL_BAR);
    session.wait_for("the bar's strip is taken off the area", |session| {
        area_of(session).get(1) == Some(&strip)
    });

    let mut client = Mapper::connect(&session.wayland())
        .requesting_server_side()
        .opening_fullscreen();
    client.map_window_sized("opens", "opens", 400, 300);
    let whole = (0.0, 0.0, WIDTH, f64::from(SCREEN.1));
    session.wait_for("the window that asked for fullscreen covers the output", |session| {
        flag_of(&session.ipc(), "opens", "fullscreen") && is_at(session, "opens", whole)
    });
    std::thread::sleep(Duration::from_millis(500));
    assert!(is_at(&session, "opens", whole), "{:?}", rect_of(&session, "opens"));
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Runs `gnoblinctl` with `arguments` against the session's socket: exit code, output and error text.
fn ctl(session: &Gnoblin, arguments: &[&str]) -> (u8, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = gnoblinctl::run(
        arguments.iter().map(std::ffi::OsString::from),
        gnoblinctl::SocketConnection::at(session.ipc()),
        &mut out,
        &mut err,
    );
    (
        code,
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    )
}

#[test]
fn a_window_that_opens_fullscreen_after_a_mode_change_covers_the_new_output() {
    // The area is published for the first mode, then the output changes mode and it is published again: a window that asks for
    // fullscreen as it opens covers the output of the new mode, not the area.
    let (_prefix, mut session) = session_with(Some(""));
    let mut bar = Mapper::connect(&session.wayland());
    bar.map_bar("test-bar", TALL_BAR);
    let strip = f64::from(TALL_BAR);
    session.wait_for("the bar's strip is taken off the area", |session| {
        area_of(session).get(1) == Some(&strip)
    });
    let (_, list, _) = ctl(&session, &["output", "list"]);
    let output = list
        .lines()
        .next()
        .and_then(|line| line.split('\t').next())
        .expect("an output");
    let (code, out, error) = ctl(
        &session,
        &["output", "call", output, "apply", "mode=800x600@60.000", "scale=1"],
    );
    assert_eq!(code, 0, "the mode was refused: {out} {error}");
    let area = vec![0.0, strip, 800.0, 600.0 - strip];
    session.wait_for(&format!("the area is {area:?}"), |session| area_of(session) == area);

    let mut client = Mapper::connect(&session.wayland())
        .requesting_server_side()
        .opening_fullscreen();
    client.map_window_sized("resized", "resized", 400, 300);
    let whole = (0.0, 0.0, 800.0, 600.0);
    session.wait_for("the window covers the output", |session| {
        flag_of(&session.ipc(), "resized", "fullscreen") && is_at(session, "resized", whole)
    });
    std::thread::sleep(Duration::from_millis(500));
    assert!(is_at(&session, "resized", whole), "{:?}", rect_of(&session, "resized"));

    // Leaving fullscreen puts the window inside the area, not under the bar.
    client.unfullscreen(0);
    session.wait_for("the window left fullscreen inside the area", |session| {
        !flag_of(&session.ipc(), "resized", "fullscreen")
            && rect_of(session, "resized").is_some_and(|(_, y, _, height)| y >= strip && y + height <= 600.0)
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn the_keys_that_chose_which_bars_count_are_unknown_keys_and_every_bar_counts() {
    let (_prefix, mut session) = session_with(Some("    layer-shell false\n    bar-insets false\n"));
    for key in ["layer-shell", "bar-insets"] {
        session.wait_log(&format!("`{key}` is reported"), |line| {
            line.contains(&format!("`{key}`")) && line.contains("config.kdl:")
        });
    }
    let mut bar = Mapper::connect(&session.wayland());
    bar.map_bar("test-bar", BAR);
    let mut client = open(&mut session, "big", (400, 300));
    client.maximize(0);
    session.wait_for(
        "the maximised window is below the bar whatever the removed keys said",
        |session| rect_of(session, "big").is_some_and(|(_, y, width, _)| y >= f64::from(BAR) && width >= WIDTH - 2.0),
    );
}

/// A session of the bundled plugins with `safe-areas` on and, for each of `reservers`, a copy of the fixture whose own bar reserves
/// along the edges (see `plugin-reserve`) under the name it is given, with its keys as its block. Returns the paths of the copies, in
/// order, with the session.
fn session_with_reservers(reservers: &[(&str, &str)]) -> (Prefix, Gnoblin, Vec<std::path::PathBuf>) {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    let live: Vec<std::path::PathBuf> = reservers
        .iter()
        .map(|(name, _)| home.copy(&std_plugins().reserve, &format!("live/{name}.so")))
        .collect();
    home.write("config/gnoblin/config.kdl", &reserver_config(reservers, &live, &[]));
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    session.wait_log("the last bundled plugin runs", |line| {
        line.contains("the plugin media-keys runs from ")
    });
    (prefix, session, live)
}

/// The `config.kdl` of `session_with_reservers`, with the plugins named in `stopped` switched off.
fn reserver_config(reservers: &[(&str, &str)], live: &[std::path::PathBuf], stopped: &[&str]) -> String {
    let mut text = format!("{NO_PINGS}safe-areas {{\n}}\n");
    for ((name, keys), path) in reservers.iter().zip(live) {
        let enabled = if stopped.contains(name) {
            "    enabled false\n"
        } else {
            ""
        };
        text.push_str(&format!(
            "{name} {{\n    path \"{}\"\n{enabled}{keys}}}\n",
            path.display()
        ));
    }
    text
}

/// The window of `app` fills the output less `left` pixels on its left and `top` on its top, give or take a frame's room: where its
/// left side, its top, its right side and its bottom are.
fn fills_the_output_less(session: &Gnoblin, app: &str, left: f64, top: f64) -> bool {
    rect_of(session, app).is_some_and(|(x, y, width, height)| {
        (left..=left + 12.0).contains(&x)
            && y >= top
            && y < top + 60.0
            && (WIDTH - 2.0..=WIDTH).contains(&(x + width))
            && (f64::from(SCREEN.1) - 2.0..=f64::from(SCREEN.1)).contains(&(y + height))
    })
}

#[test]
fn a_layer_shell_bar_and_a_plugins_side_bar_are_both_taken_off_a_maximised_window() {
    let (_prefix, mut session, _) = session_with_reservers(&[("reserve-a", "    left 48\n")]);
    let mut client = open(&mut session, "both", (400, 300));
    client.maximize(0);
    session.wait_for("the window fills the output less the plugin's side bar", |session| {
        fills_the_output_less(session, "both", 48.0, 0.0)
    });
    let mut bar = Mapper::connect(&session.wayland());
    bar.map_bar("test-bar", BAR);
    session.wait_for("the window also leaves the layer-shell bar its strip", |session| {
        fills_the_output_less(session, "both", 48.0, f64::from(BAR))
    });
    drop(bar);
    session.wait_for(
        "the layer-shell bar going gives its strip back and only its own",
        |session| fills_the_output_less(session, "both", 48.0, 0.0),
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_plugin_that_stops_gives_its_strip_back_and_the_layer_shell_bar_keeps_its_own() {
    let reservers = [("reserve-a", "    left 48\n")];
    let (_prefix, mut session, live) = session_with_reservers(&reservers);
    let mut bar = Mapper::connect(&session.wayland());
    bar.map_bar("test-bar", BAR);
    let mut client = open(&mut session, "stops", (400, 300));
    client.maximize(0);
    session.wait_for("the window leaves both strips", |session| {
        fills_the_output_less(session, "stops", 48.0, f64::from(BAR))
    });
    save_over(
        &session.home().config().join("config.kdl"),
        &reserver_config(&reservers, &live, &["reserve-a"]),
    );
    wait_plugin_state(&mut session, "reserve-a", "disabled");
    session.wait_for("the stopped plugin's strip is back and the bar's is not", |session| {
        fills_the_output_less(session, "stops", 0.0, f64::from(BAR))
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn two_plugins_reserving_on_one_edge_add_up_and_each_gives_back_only_its_own() {
    let reservers = [("reserve-a", "    left 48\n"), ("reserve-b", "    left 20\n")];
    let (_prefix, mut session, live) = session_with_reservers(&reservers);
    let mut client = open(&mut session, "sum", (400, 300));
    client.maximize(0);
    session.wait_for("the window leaves both plugins' strips: 48 and 20 pixels", |session| {
        fills_the_output_less(session, "sum", 68.0, 0.0)
    });
    save_over(
        &session.home().config().join("config.kdl"),
        &reserver_config(&reservers, &live, &["reserve-a"]),
    );
    wait_plugin_state(&mut session, "reserve-a", "disabled");
    session.wait_for(
        "the first plugin stopped: only the second's 20 pixels are left",
        |session| fills_the_output_less(session, "sum", 20.0, 0.0),
    );
    save_over(
        &session.home().config().join("config.kdl"),
        &reserver_config(&reservers, &live, &["reserve-a", "reserve-b"]),
    );
    wait_plugin_state(&mut session, "reserve-b", "disabled");
    session.wait_for("both stopped: the window fills the output", |session| {
        fills_the_output_less(session, "sum", 0.0, 0.0)
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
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

/// The rule of the showcase config for every window: it opens in the middle of the work area, stepped down and right off a window
/// already there.
const CENTRE_AND_CASCADE: &str =
    "window-rules {\n    rule \"all-windows\" {\n        centre true\n        cascade true\n    }\n}\n";

/// A session with `safe-areas`, the rule [`CENTRE_AND_CASCADE`] and a layer-shell bar along the top, and a window already in the middle
/// of the work area, which a new window centred there steps off. The bar's client and the window's live as long as the session.
fn rules_bar_and_a_window() -> (Prefix, Gnoblin, Mapper, Mapper) {
    let (prefix, mut session) = start(&format!("{NO_PINGS}safe-areas {{\n}}\n{CENTRE_AND_CASCADE}"));
    let mut bar = Mapper::connect(&session.wayland());
    bar.map_bar("test-bar", BAR);
    session.wait_for("the work area starts below the bar", |session| {
        area_of(session).get(1).is_some_and(|top| *top >= f64::from(BAR))
    });
    let first = open(&mut session, "first", (400, 300));
    (prefix, session, bar, first)
}

/// Asserts that the window of `app`, its titlebar included, is inside the output's work area.
fn assert_inside_the_area(session: &Gnoblin, app: &str) {
    let area = area_of(session);
    let rect = rect_of(session, app);
    let titlebar = titlebar_height(session, app);
    let inside = match (rect, area.as_slice()) {
        (Some((x, y, width, height)), [left, top, area_width, area_height]) => {
            x >= *left && y - titlebar >= *top && x + width <= left + area_width && y + height <= top + area_height
        }
        _ => false,
    };
    assert!(inside, "{app} is at {rect:?}, the area is {area:?}");
}

/// A window larger than the work area that opens where the rules step it off another is fitted where the rules leave it. The fit ran a
/// turn before the rules placed the window: it shrank the window to the area, then the rules' cascade stepped it down and right of
/// the area's corner, past the right and bottom edges.
#[test]
fn a_window_larger_than_the_area_is_fitted_after_the_rules_cascade_it() {
    let (_prefix, mut session, _bar, _first) = rules_bar_and_a_window();
    let _large = open(&mut session, "large", (1500, 1000));
    assert_inside_the_area(&session, "large");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// `xdg_toplevel.state.maximized`.
const STATE_MAXIMIZED: u32 = 1;

/// A toolkit that opens its window maximised asks before its first buffer (Firefox does on a 1280 by 800 screen).
/// The plugins decide that ask as they decide every request, so the window opens maximised in the work area. The compositor answered
/// it in their place and the plugins never heard of it: the rules centred and stepped the window at the size of the whole output, the
/// configure that ended its hold took it out of maximised, and the client drew its own size there, past the bottom of the screen.
#[test]
fn a_window_that_asks_to_open_maximised_opens_maximised_in_the_work_area() {
    let (_prefix, mut session, _bar, _first) = rules_bar_and_a_window();
    let mut client = Mapper::connect(&session.wayland());
    client.open_window_without_buffer("asks", "asks");
    client.maximize(0);
    client.draw_configured(0, (1000, 700));
    let mut drawn = client.configured(0);
    session.wait_for(
        "the window is maximised and fills the work area below the bar",
        |session| {
            client.roundtrip();
            // A client answers each configure that names a size with a buffer of that size.
            if client.configured(0) != drawn {
                client.draw_configured(0, (1000, 700));
                drawn = client.configured(0);
            }
            flag_of(&session.ipc(), "asks", "maximised")
                && client.states(0).contains(&STATE_MAXIMIZED)
                && fills_the_output_less(session, "asks", 0.0, f64::from(BAR))
        },
    );
    assert_inside_the_area(&session, "asks");
    assert!(session.exited().is_none(), "{}", session.log_text());
}
