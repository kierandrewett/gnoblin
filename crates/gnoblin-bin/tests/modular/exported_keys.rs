//! The functions `window-state` and `workspace-switcher` export, each bound to a key by a `call` shortcut in `config.kdl` and
//! pressed the way a person presses it: real windows, a virtual keyboard, and what the compositor's tree then holds (each window's
//! rectangle and state, which is on top, which shows and which has the keyboard). `idle::toggle` is in `idle`.

use std::time::Duration;

use crate::support::native_plugin::{Gnoblin, Pointer, Prefix, Typist};
use crate::support::{flag_of, snapshot};

use super::bundled_plugins::{FOUR, start};
use super::desktop_windows::{NO_PINGS, SCREEN, open, rect_of, wait_focused, window_of};
use super::native_workspaces::Panel;

/// The evdev codes of the keys the tests press.
const KEY_1: u32 = 2;
const KEY_2: u32 = 3;
const KEY_4: u32 = 5;
const KEY_Q: u32 = 16;
const KEY_R: u32 = 19;
const KEY_P: u32 = 25;
const KEY_A: u32 = 30;
const KEY_S: u32 = 31;
const KEY_F: u32 = 33;
const KEY_G: u32 = 34;
const KEY_H: u32 = 35;
const KEY_L: u32 = 38;
const KEY_C: u32 = 46;
const KEY_B: u32 = 48;
const KEY_N: u32 = 49;
const KEY_M: u32 = 50;

/// The left pointer button.
const BUTTON_LEFT: u32 = 0x110;
/// How long a test waits to see that something does not happen.
const QUIET: Duration = Duration::from_millis(1500);

/// Every function `window-state` exports, each on a Super+Shift chord.
const WINDOW_KEYS: &str = r#"shortcuts {
    close binding="Super+Shift+q" call="window-state::close"
    maximise binding="Super+Shift+m" call="window-state::maximise"
    fullscreen binding="Super+Shift+f" call="window-state::fullscreen"
    minimise binding="Super+Shift+n" call="window-state::minimise"
    above binding="Super+Shift+a" call="window-state::keep-above"
    sticky binding="Super+Shift+s" call="window-state::sticky"
    snap-left binding="Super+Shift+l" call="window-state::snap left"
    snap-corner binding="Super+Shift+b" call="window-state::snap bottom-right"
    restore binding="Super+Shift+r" call="window-state::restore"
    centre binding="Super+Shift+c" call="window-state::centre"
}
"#;

/// Every function `workspace-switcher` exports, each on an Alt chord.
const WORKSPACE_KEYS: &str = r#"shortcuts {
    next binding="Alt+n" call="workspace-switcher::next"
    previous binding="Alt+p" call="workspace-switcher::previous"
    go-to binding="Alt+g" call="workspace-switcher::go-to 3"
    move-to binding="Alt+m" call="workspace-switcher::move-to 2"
    take-next binding="Alt+f" call="workspace-switcher::move-next follow"
    send-back binding="Alt+b" call="workspace-switcher::move-previous"
    focus-left binding="Alt+h" call="workspace-switcher::focus-left"
    focus-right binding="Alt+l" call="workspace-switcher::focus-right"
}
"#;

/// The workspaces `1` to `4`, the fourth a strip.
const STRIP_FOURTH: &str = r#"workspace-switcher {
    workspace "1"
    workspace "2"
    workspace "3"
    workspace "4" {
        layout "strip"
    }
}
"#;

/// A new window takes the keyboard even right after a key press (with the default, focus-stealing prevention keeps it from a
/// window that opens just after one), so a step can open the window it acts on.
const FOCUS_NEW: &str = "window-state {\n    focus-new-windows \"allow\"\n}\n";

/// The window of the app that is on top of the others: the last window of the tree.
fn top_window(session: &Gnoblin) -> Option<String> {
    snapshot(&session.ipc())
        .into_iter()
        .filter(|node| node.class == "window")
        .map(|node| node.app_id)
        .next_back()
}

/// Whether the window node of `app` is shown: its `visible` is not false (true is the default and is not carried).
fn shown(session: &Gnoblin, app: &str) -> bool {
    snapshot(&session.ipc())
        .iter()
        .filter(|node| node.class == "window" && node.app_id == app)
        .any(|node| node.props.iter().all(|prop| prop.key != "visible" || prop.value_bool))
}

/// Starts the bundled plugins with `config`, and waits until `shortcuts` bound its block.
fn start_keys(config: &str) -> (Prefix, Gnoblin) {
    let (prefix, mut session) = start(&format!("{NO_PINGS}{config}"));
    session.wait_log("the shortcuts are bound", |line| line.contains("shortcuts: "));
    (prefix, session)
}

/// Clicks near the bottom right corner of the window of `app` (inside the output), and waits until it has the keyboard.
#[track_caller]
fn click_corner(session: &mut Gnoblin, pointer: &mut Pointer, app: &str) {
    let (x, y, width, height) = rect_of(session, app).expect("the window");
    let right = (x + width - 5.0).min(f64::from(SCREEN.0) - 5.0);
    let bottom = (y + height - 5.0).min(f64::from(SCREEN.1) - 5.0);
    click_at(session, pointer, app, (right as u32, bottom as u32));
}

/// Clicks at `at`, a point inside the window of `app`, and waits until it has the keyboard.
#[track_caller]
fn click_at(session: &mut Gnoblin, pointer: &mut Pointer, app: &str, at: (u32, u32)) {
    pointer.move_to(at.0, at.1);
    pointer.click(BUTTON_LEFT);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !flag_of(&session.ipc(), app, "focused") {
        if std::time::Instant::now() > deadline {
            let windows: Vec<String> = snapshot(&session.ipc())
                .into_iter()
                .filter(|node| node.class == "window")
                .map(|node| {
                    let props: Vec<String> = node
                        .props
                        .iter()
                        .filter(|prop| ["x", "y", "width", "height", "focused", "visible"].contains(&prop.key.as_str()))
                        .map(|prop| format!("{}={}/{}", prop.key, prop.value_double, prop.value_bool))
                        .collect();
                    format!("{} parent={} {}", node.app_id, node.parent, props.join(" "))
                })
                .collect();
            panic!(
                "a click at {at:?} on {app} {:?} gave it no keyboard; windows: {windows:#?}\n{}",
                rect_of(session, app),
                session.log_text()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A point 20 pixels inside the top-left corner of the window of `app`, below its titlebar.
fn inside_top_left(session: &Gnoblin, app: &str) -> (u32, u32) {
    let (x, y, _, _) = rect_of(session, app).expect("the window");
    ((x + 20.0) as u32, (y + 20.0) as u32)
}

/// A point 20 pixels inside the bottom-right corner of the window of `app`.
fn inside_bottom_right(session: &Gnoblin, app: &str) -> (u32, u32) {
    let (x, y, width, height) = rect_of(session, app).expect("the window");
    ((x + width - 20.0) as u32, (y + height - 20.0) as u32)
}

/// Super+2 then at once Super+1, before the slide away from workspace 1 ended, and a sticky window taken along to workspace 2 and
/// back: the windows come back where they were, not a screen's width away, the sticky window stays where it is on workspace 2, and a
/// click on each window gives it the keyboard.
#[test]
fn a_click_after_a_round_trip_to_another_workspace_gives_the_window_the_keyboard() {
    let keys_block = "shortcuts {\n    sticky binding=\"Super+Shift+s\" call=\"window-state::sticky\"\n    centre \
                      binding=\"Super+Shift+c\" call=\"window-state::centre\"\n}\n";
    let (_prefix, mut session) = start_keys(&format!("{FOUR}{keys_block}{FOCUS_NEW}"));
    let mut panel = Panel::connect(&session.wayland_privileged());
    session.wait_for("workspace 1 shows", |_| panel.active() == ["1"]);
    let _under = open(&mut session, "under", (300, 200));
    let _over = open(&mut session, "over", (500, 400));
    wait_focused(&mut session, "over");
    let mut keys = Typist::connect(&session.wayland_privileged());
    let mut pointer = Pointer::connect(&session.wayland_privileged(), SCREEN);
    // Centred, over has floating bounds, so the floating layout of workspace 2 leaves it where it is when it goes along there (a
    // window with none is placed afresh on a workspace it arrives on). The two windows overlap: each is clicked where the other is
    // not, under at its top left and over at its bottom right.
    let placed = rect_of(&session, "over");
    keys.super_shift_plus(KEY_C);
    session.wait_for("centre moves over", |session| rect_of(session, "over") != placed);
    std::thread::sleep(QUIET);
    let (under_rect, over_rect) = (rect_of(&session, "under"), rect_of(&session, "over"));
    let (under_at, over_at) = (
        inside_top_left(&session, "under"),
        inside_bottom_right(&session, "over"),
    );
    let in_place = |session: &Gnoblin| rect_of(session, "under") == under_rect && rect_of(session, "over") == over_rect;
    // Before any switch, a click moves the keyboard each way.
    click_at(&mut session, &mut pointer, "under", under_at);
    click_at(&mut session, &mut pointer, "over", over_at);

    keys.super_plus(KEY_2);
    session.wait_for("Super+2 shows workspace 2", |_| panel.active() == ["2"]);
    keys.super_plus(KEY_1);
    session.wait_for(
        "Super+1 shows workspace 1 again, its windows where they were",
        |session| panel.active() == ["1"] && shown(session, "under") && shown(session, "over") && in_place(session),
    );
    std::thread::sleep(QUIET);
    assert!(
        in_place(&session),
        "the windows moved after the slide back: {:?} {:?}",
        rect_of(&session, "under"),
        rect_of(&session, "over")
    );
    click_at(&mut session, &mut pointer, "under", under_at);
    click_at(&mut session, &mut pointer, "over", over_at);

    // over goes along to workspace 2 and stays where it is; back on workspace 1, both are where they were.
    keys.super_shift_plus(KEY_S);
    // Nothing in the tree says a window is sticky: give the plugin time to hear the key before the switch.
    std::thread::sleep(QUIET);
    keys.super_plus(KEY_2);
    session.wait_for("the sticky window shows on workspace 2", |session| {
        panel.active() == ["2"] && shown(session, "over") && !shown(session, "under")
    });
    std::thread::sleep(QUIET);
    assert_eq!(
        rect_of(&session, "over"),
        over_rect,
        "the sticky window moved\n{}",
        session.log_text()
    );
    click_at(&mut session, &mut pointer, "over", over_at);
    keys.super_plus(KEY_1);
    session.wait_for("back on workspace 1, both windows show", |session| {
        panel.active() == ["1"] && shown(session, "under") && shown(session, "over")
    });
    std::thread::sleep(QUIET);
    assert!(
        in_place(&session),
        "the windows moved after the slide back: {:?} {:?}",
        rect_of(&session, "under"),
        rect_of(&session, "over")
    );
    click_at(&mut session, &mut pointer, "under", under_at);
    click_at(&mut session, &mut pointer, "over", over_at);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn shortcuts_calling_the_window_state_functions_change_the_focused_window() {
    let (_prefix, mut session) = start_keys(&format!("{FOUR}{WINDOW_KEYS}{FOCUS_NEW}"));
    let _under = open(&mut session, "under", (300, 200));
    let _win = open(&mut session, "win", (500, 400));
    wait_focused(&mut session, "win");
    let mut keys = Typist::connect(&session.wayland_privileged());
    let (screen_width, screen_height) = (f64::from(SCREEN.0), f64::from(SCREEN.1));

    // maximise: on, then off.
    keys.super_shift_plus(KEY_M);
    session.wait_for("maximise maximises", |session| {
        flag_of(&session.ipc(), "win", "maximised")
            && rect_of(session, "win").is_some_and(|rect| rect.2 >= screen_width * 0.9)
    });
    keys.super_shift_plus(KEY_M);
    session.wait_for("maximise again gives the size back", |session| {
        !flag_of(&session.ipc(), "win", "maximised") && rect_of(session, "win").is_some_and(|rect| rect.2 == 500.0)
    });

    // fullscreen: on, then off.
    keys.super_shift_plus(KEY_F);
    session.wait_for("fullscreen covers the output", |session| {
        flag_of(&session.ipc(), "win", "fullscreen")
            && rect_of(session, "win").is_some_and(|rect| rect.2 >= screen_width && rect.3 >= screen_height)
    });
    keys.super_shift_plus(KEY_F);
    session.wait_for("fullscreen again leaves it", |session| {
        !flag_of(&session.ipc(), "win", "fullscreen") && rect_of(session, "win").is_some_and(|rect| rect.2 == 500.0)
    });

    // snap left, then to the bottom-right quarter, then restore.
    keys.super_shift_plus(KEY_L);
    session.wait_for("snap left tiles the left half", |session| {
        rect_of(session, "win").is_some_and(|(x, _, width, height)| {
            x < 10.0 && width <= screen_width / 2.0 && width > screen_width / 2.0 - 20.0 && height > screen_height * 0.8
        })
    });
    keys.super_shift_plus(KEY_B);
    session.wait_for("snap bottom-right tiles the bottom-right quarter", |session| {
        rect_of(session, "win").is_some_and(|(x, y, width, height)| {
            x >= screen_width / 2.0
                && y >= screen_height / 2.0
                && width <= screen_width / 2.0
                && width > screen_width / 2.0 - 20.0
                && height <= screen_height / 2.0
                && height > screen_height / 2.0 - 60.0
        })
    });
    keys.super_shift_plus(KEY_R);
    session.wait_for("restore gives the size from before the snap back", |session| {
        rect_of(session, "win").is_some_and(|rect| (rect.2, rect.3) == (500.0, 400.0))
    });

    // centre: the window's middle is the middle of the output, give or take its titlebar.
    keys.super_shift_plus(KEY_C);
    session.wait_for("centre puts the window in the middle", |session| {
        rect_of(session, "win").is_some_and(|(x, y, width, height)| {
            (x + width / 2.0 - screen_width / 2.0).abs() <= 2.0
                && (y + height / 2.0 - screen_height / 2.0).abs() <= 30.0
                && (width, height) == (500.0, 400.0)
        })
    });

    // keep-above: a window that opens later goes under it; turned off, the next one goes on top.
    keys.super_shift_plus(KEY_A);
    let mut later = open(&mut session, "later", (300, 200));
    std::thread::sleep(QUIET);
    assert_eq!(top_window(&session).as_deref(), Some("win"), "{}", session.log_text());
    let mut pointer = Pointer::connect(&session.wayland_privileged(), SCREEN);
    click_corner(&mut session, &mut pointer, "win");
    keys.super_shift_plus(KEY_A);
    let mut latest = open(&mut session, "latest", (300, 200));
    session.wait_for("a window that opens after keep-above is off goes on top", |session| {
        top_window(session).as_deref() == Some("latest")
    });
    later.close_window(0);
    latest.close_window(0);
    session.wait_for("the later windows are gone", |session| {
        window_of(session, "later").is_none() && window_of(session, "latest").is_none()
    });

    // minimise, then Super+Shift+H brings it back.
    click_corner(&mut session, &mut pointer, "win");
    keys.super_shift_plus(KEY_N);
    session.wait_for("minimise hides the window", |session| {
        flag_of(&session.ipc(), "win", "minimised") && !shown(session, "win")
    });
    keys.super_shift_plus(KEY_H);
    session.wait_for("Super+Shift+H brings it back", |session| {
        !flag_of(&session.ipc(), "win", "minimised") && shown(session, "win")
    });
    wait_focused(&mut session, "win");

    // close: the window is asked to close, and goes when its client answers.
    let mut doomed = open(&mut session, "doomed", (300, 200));
    wait_focused(&mut session, "doomed");
    keys.super_shift_plus(KEY_Q);
    session.wait_for("close asks the window to close", |session| {
        doomed.answer_close_requests();
        window_of(session, "doomed").is_none()
    });
    assert!(window_of(&session, "win").is_some(), "close closed another window too");

    // sticky: the window goes with the workspace its output shows; the others stay.
    click_corner(&mut session, &mut pointer, "win");
    keys.super_shift_plus(KEY_S);
    let mut panel = Panel::connect(&session.wayland_privileged());
    // Nothing in the tree says a window is sticky: give the plugin time to hear the key before the switch.
    std::thread::sleep(QUIET);
    keys.super_plus(KEY_2);
    session.wait_for("Super+2 shows workspace 2", |_| panel.active() == ["2"]);
    session.wait_for("the sticky window shows on workspace 2", |session| {
        shown(session, "win") && !shown(session, "under")
    });
    keys.super_plus(KEY_1);
    session.wait_for("back on workspace 1, the sticky window shows", |_| {
        panel.active() == ["1"]
    });
    session.wait_for("the sticky window and the others show", |session| {
        shown(session, "win") && shown(session, "under")
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn shortcuts_calling_the_workspace_switcher_functions_switch_workspaces_and_move_the_focused_window() {
    let (_prefix, mut session) = start_keys(&format!("{STRIP_FOURTH}{WORKSPACE_KEYS}{FOCUS_NEW}"));
    let mut panel = Panel::connect(&session.wayland_privileged());
    let mut keys = Typist::connect(&session.wayland_privileged());
    session.wait_for("workspace 1 shows", |_| panel.active() == ["1"]);

    // next and previous, which do not wrap round; go-to.
    keys.alt_plus(KEY_N);
    session.wait_for("next shows workspace 2", |_| panel.active() == ["2"]);
    keys.alt_plus(KEY_P);
    session.wait_for("previous shows workspace 1", |_| panel.active() == ["1"]);
    keys.alt_plus(KEY_P);
    std::thread::sleep(QUIET);
    assert_eq!(panel.active(), ["1"], "previous from the first workspace wraps round");
    keys.alt_plus(KEY_G);
    session.wait_for("go-to 3 shows workspace 3", |_| panel.active() == ["3"]);
    keys.super_plus(KEY_1);
    session.wait_for("Super+1 shows workspace 1", |_| panel.active() == ["1"]);

    // move-to 2: the window leaves, and workspace 1 stays.
    let _mover = open(&mut session, "mover", (400, 300));
    wait_focused(&mut session, "mover");
    keys.alt_plus(KEY_M);
    session.wait_for("move-to 2 takes the window off workspace 1", |session| {
        !shown(session, "mover")
    });
    std::thread::sleep(QUIET);
    assert_eq!(panel.active(), ["1"], "move-to without follow switched workspaces");

    // move-next follow: the window and the view go to workspace 2, where the window moved before is, and the window keeps the
    // keyboard.
    let _follower = open(&mut session, "follower", (400, 300));
    wait_focused(&mut session, "follower");
    keys.alt_plus(KEY_F);
    session.wait_for("move-next follow shows workspace 2 with both windows", |session| {
        panel.active() == ["2"] && shown(session, "follower") && shown(session, "mover")
    });
    session.wait_for("after move-next follow, the moved window has the keyboard", |session| {
        flag_of(&session.ipc(), "follower", "focused")
    });

    // move-previous: the window goes back to workspace 1, the view stays on 2.
    keys.alt_plus(KEY_B);
    session.wait_for("move-previous takes the window off workspace 2", |session| {
        !shown(session, "follower") && shown(session, "mover")
    });
    std::thread::sleep(QUIET);
    assert_eq!(
        panel.active(),
        ["2"],
        "move-previous without follow switched workspaces"
    );

    // focus-left and focus-right move the keyboard between the columns of the strip workspace.
    keys.super_plus(KEY_4);
    session.wait_for("Super+4 shows the strip workspace", |_| panel.active() == ["4"]);
    let _left = open(&mut session, "left", (300, 200));
    let _right = open(&mut session, "right", (300, 200));
    wait_focused(&mut session, "right");
    keys.alt_plus(KEY_H);
    wait_focused(&mut session, "left");
    keys.alt_plus(KEY_L);
    wait_focused(&mut session, "right");
    assert!(session.exited().is_none(), "{}", session.log_text());
}
