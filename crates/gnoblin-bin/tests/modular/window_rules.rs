//! The bundled `window-rules` plugin, driven through `config.kdl` the way a user drives it: real windows, the rules of the block, and
//! what the compositor's tree then holds for each window (its rectangle, its state, its opacity and tags, whether it shows and which
//! has the keyboard). What a window gets when it opens is applied once; what it has while it matches follows its title; a saved block
//! applies live; a mistake is logged with its line.

use std::time::Duration;

use gnoblin_proto::tree::snapshot_node::Properties;

use crate::support::native_plugin::{Gnoblin, Pointer, Prefix, Typist, save_over};
use crate::support::{Mapper, snapshot};

use super::bundled_plugins::{FOUR, start, super_drag};
use super::desktop_windows::{
    NO_PINGS, SCREEN, choose, open, open_menu, rect_of, titlebar_of, wait_focused, window_of,
};
use super::native_workspaces::Panel;

/// The evdev codes of the keys `1`, `2` and `S`.
const KEY_1: u32 = 2;
const KEY_2: u32 = 3;
const KEY_S: u32 = 31;
/// The left pointer button.
const BUTTON_LEFT: u32 = 0x110;
/// How long a test waits to see that something does not happen.
const QUIET: Duration = Duration::from_millis(1500);

/// The window of the app that is on top of the others: the last window of the tree.
fn top_window(session: &Gnoblin) -> Option<String> {
    snapshot(&session.ipc())
        .into_iter()
        .filter(|node| node.class == "window")
        .map(|node| node.app_id)
        .next_back()
}

/// Clicks the bottom right corner of the window of `app`, and waits until it has the keyboard.
fn click_corner(session: &mut Gnoblin, pointer: &mut Pointer, app: &str) {
    let (x, y, width, height) = rect_of(session, app).expect("the window");
    pointer.move_to((x + width - 5.0) as u32, (y + height - 5.0) as u32);
    pointer.click(BUTTON_LEFT);
    wait_focused(session, app);
}

/// The window node of `app`, as the tree holds it now.
fn node_of(session: &Gnoblin, app: &str) -> Option<Properties> {
    snapshot(&session.ipc())
        .into_iter()
        .find(|node| node.class == "window" && node.app_id == app)
}

/// The boolean `key` of the window of `app`: `None` while the tree carries the default.
fn flag(session: &Gnoblin, app: &str, key: &str) -> Option<bool> {
    node_of(session, app)?
        .props
        .iter()
        .find(|prop| prop.key == key)
        .map(|prop| prop.value_bool)
}

/// The opacity of the window of `app`: 1 while the tree carries the default.
fn opacity(session: &Gnoblin, app: &str) -> f64 {
    node_of(session, app)
        .and_then(|node| node.props.into_iter().find(|prop| prop.key == "opacity"))
        .map_or(1.0, |prop| prop.value_double)
}

/// Whether the window of `app` carries the tag `frameless`.
fn frameless(session: &Gnoblin, app: &str) -> bool {
    node_of(session, app).is_some_and(|node| {
        node.props
            .iter()
            .any(|prop| prop.key == "tags" && prop.value_texts.iter().any(|tag| tag == "frameless"))
    })
}

/// The session's `config.kdl`.
fn config_of(session: &Gnoblin) -> std::path::PathBuf {
    session.home().config().join("config.kdl")
}

/// Saves `rules` as the block and waits until the plugin read it again.
fn save_rules(session: &mut Gnoblin, rules: &str) {
    let reads = session.log_text().matches("window-rules: read again").count();
    save_over(
        &config_of(session),
        &format!("{FOUR}{NO_PINGS}window-rules {{\n{rules}}}\n"),
    );
    session.wait_for("window-rules read the block again", |session| {
        session.log_text().matches("window-rules: read again").count() > reads
    });
}

/// Starts the bundled plugins with `rules` as the `window-rules` block and the workspaces `1` to `4`.
fn start_with(rules: &str) -> (Prefix, Gnoblin) {
    let (prefix, mut session) = start(&format!("{FOUR}{NO_PINGS}window-rules {{\n{rules}}}\n"));
    session.wait_log("window-rules read its block", |line| {
        line.contains("window-rules: rules in force:")
    });
    (prefix, session)
}

/// Maps a window of `app` from a client of its own, titled `title`, and waits until the tree holds it with a size.
fn map(session: &mut Gnoblin, app: &str, title: &str) -> Mapper {
    let mut client = Mapper::connect(&session.wayland()).requesting_server_side();
    client.map_window_sized(app, title, 300, 200);
    session.wait_for(&format!("{app} is in the tree"), |session| {
        window_of(session, app).is_some_and(|window| window.width > 0.0)
    });
    client
}

#[test]
fn what_a_window_gets_when_it_opens_is_applied_once_and_a_move_after_a_title_change_is_kept() {
    let (_prefix, mut session) = start_with(
        r#"    rule "placed" {
        match app-id="placed"
        size 400 300
        position 100 50
    }
    rule "centred" {
        match app-id="centred"
        size "50%" "50%"
        centre true
    }
    rule "elsewhere" {
        match app-id="elsewhere"
        workspace "2"
    }
    rule "big" {
        match app-id="big"
        maximised true
    }
    rule "full" {
        match app-id="full"
        fullscreen true
    }
    rule "quiet" {
        match app-id="quiet"
        focus false
    }
    rule "nowhere" {
        match app-id="nowhere"
        output "NO-SUCH-OUTPUT"
    }
    rule "pinned" {
        match app-id="pinned"
        sticky true
    }
"#,
    );

    // Size and position: the window floats at 100,50 with 400x300 of content.
    let mut placed = open(&mut session, "placed", (300, 200));
    session.wait_for("placed is 400x300 at x 100", |session| {
        rect_of(session, "placed")
            .is_some_and(|(x, y, width, height)| x == 100.0 && y >= 50.0 && width == 400.0 && height == 300.0)
    });
    // A move the user makes stays: a title that changes later does not run the opening again.
    let mut keys = Typist::connect(&session.wayland());
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    super_drag(&mut session, &mut keys, &mut pointer, "placed", 120);
    session.wait_for("Super+drag moves placed to x 220", |session| {
        rect_of(session, "placed").is_some_and(|rect| (rect.0 - 220.0).abs() < 1.0)
    });
    placed.set_title(0, "a new title");
    std::thread::sleep(QUIET);
    let moved = rect_of(&session, "placed").expect("placed");
    assert!(
        (moved.0 - 220.0).abs() < 1.0,
        "the user's move is kept: {moved:?}\n{}",
        session.log_text()
    );

    // A percentage is of the work area, and centring puts the window in its middle.
    let _centred = open(&mut session, "centred", (300, 200));
    let (screen_width, screen_height) = (f64::from(SCREEN.0), f64::from(SCREEN.1));
    session.wait_for("centred is half the screen, in its middle", |session| {
        rect_of(session, "centred").is_some_and(|(x, _, width, height)| {
            width == screen_width / 2.0 && height == screen_height / 2.0 && x == screen_width / 4.0
        })
    });

    // A workspace to open on: workspace 2, which is not shown.
    let _elsewhere = map(&mut session, "elsewhere", "elsewhere");
    session.wait_for("elsewhere is hidden on workspace 2", |session| {
        flag(session, "elsewhere", "visible") == Some(false)
    });

    // Maximised and fullscreen.
    let _big = map(&mut session, "big", "big");
    session.wait_for("big is maximised", |session| {
        flag(session, "big", "maximised") == Some(true)
    });
    let _full = map(&mut session, "full", "full");
    session.wait_for("full is fullscreen", |session| {
        flag(session, "full", "fullscreen") == Some(true)
    });

    // Focus false: the window that had the keyboard keeps it.
    let _first = open(&mut session, "first", (300, 200));
    wait_focused(&mut session, "first");
    let _quiet = map(&mut session, "quiet", "quiet");
    std::thread::sleep(QUIET);
    assert_eq!(flag(&session, "first", "focused"), Some(true), "{}", session.log_text());
    assert_ne!(flag(&session, "quiet", "focused"), Some(true), "{}", session.log_text());

    // An output that is not there is said in the log, and the window opens where it would have.
    let _nowhere = map(&mut session, "nowhere", "nowhere");
    session.wait_log("the missing output is logged", |line| {
        line.contains("window-rules: there is no output `NO-SUCH-OUTPUT` for nowhere to open on")
    });

    // Sticky: the window goes with the workspace its output shows.
    let _pinned = open(&mut session, "pinned", (300, 200));
    let mut panel = Panel::connect(&session.wayland());
    keys.super_plus(KEY_2);
    session.wait_for("Super+2 shows workspace 2", |_| panel.active() == ["2"]);
    // Workspace 1's windows stay drawn while the switch slides; once first is hidden, so is every window left on workspace 1.
    session.wait_for("first is hidden with workspace 1", |session| {
        flag(session, "first", "visible") == Some(false)
    });
    session.wait_for("pinned still shows on workspace 2", |session| {
        flag(session, "pinned", "visible") != Some(false)
    });
    std::thread::sleep(QUIET);
    assert_ne!(
        flag(&session, "pinned", "visible"),
        Some(false),
        "pinned stays shown\n{}",
        session.log_text()
    );
    session.wait_for("elsewhere shows on workspace 2", |session| {
        flag(session, "elsewhere", "visible") != Some(false)
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn what_a_window_has_while_it_matches_follows_its_title_and_a_saved_block_applies_live() {
    let (_prefix, mut session) = start_with(
        r#"    rule "dim" {
        match title="dim"
        opacity 0.5
        keep-above true
        decoration "none"
        idle-inhibit "open"
    }
"#,
    );
    let _other = open(&mut session, "other", (300, 200));
    let mut follower = open(&mut session, "follower", (300, 200));
    assert_eq!(opacity(&session, "follower"), 1.0);
    assert!(!frameless(&session, "follower"));

    // The title enters the match: the window is dimmed, kept above, bare, and holds the session awake.
    follower.set_title(0, "dim");
    session.wait_for("follower is dimmed and bare", |session| {
        opacity(session, "follower") == 0.5
            && frameless(session, "follower")
            && titlebar_of(session, "follower").is_none()
    });
    session.wait_log("the idle inhibition is taken", |line| {
        line.contains("window-rules: the session is kept awake")
    });
    // Kept above: a click on the other window raises it under the follower.
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    click_corner(&mut session, &mut pointer, "other");
    assert_eq!(top_window(&session).as_deref(), Some("follower"));

    // The title leaves the match: all of it goes.
    follower.set_title(0, "plain");
    session.wait_for("follower is plain again, with its frame", |session| {
        opacity(session, "follower") == 1.0
            && !frameless(session, "follower")
            && titlebar_of(session, "follower").is_some()
    });
    session.wait_log("the idle inhibition is released", |line| {
        line.contains("window-rules: the session may idle again")
    });

    // A saved block: what windows have while they match applies to the open ones; what they get when they open does not.
    save_rules(
        &mut session,
        r#"    rule "plain" {
        match title="plain"
        opacity 0.8
    }
    rule "sized" {
        match app-id="follower"
        size 500 400
    }
"#,
    );
    session.wait_for("the open follower is at 0.8", |session| {
        opacity(session, "follower") == 0.8
    });
    std::thread::sleep(QUIET);
    let kept = rect_of(&session, "follower").expect("follower");
    assert_ne!(
        (kept.2, kept.3),
        (500.0, 400.0),
        "an open window is not sized again\n{}",
        session.log_text()
    );
    // A rule that asks for it runs its opening again on the open windows.
    save_rules(
        &mut session,
        r#"    rule "sized" {
        match app-id="follower"
        size 500 400
        reapply-on-reload true
    }
"#,
    );
    session.wait_for("the open follower is sized by the rule now", |session| {
        rect_of(session, "follower").is_some_and(|rect| (rect.2, rect.3) == (500.0, 400.0))
    });
    session.wait_for("the dropped rule's opacity is gone", |session| {
        opacity(session, "follower") == 1.0
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_mistake_in_the_block_is_logged_with_its_line_and_the_other_rules_apply() {
    let (_prefix, mut session) = start(&format!(
        "{NO_PINGS}window-rules {{\n    rule \"bad\" {{\n        opacity 3\n    }}\n    rule \"good\" {{\n        opacity 0.5\n    }}\n}}\n"
    ));
    // NO_PINGS is three lines, so `opacity 3` is on line 6.
    let line = session.wait_log("the mistake is logged with its line", |line| {
        line.contains("plugin=\"window-rules\"")
            && line.contains("config.kdl:6:")
            && line.contains("from 0 to 1, got 3")
    });
    assert!(line.text.contains("config.kdl:6:"), "{}", line.text);
    session.wait_log("only the good rule is in force", |line| {
        line.contains("window-rules: rules in force: good")
    });
    let _window = open(&mut session, "any", (300, 200));
    session.wait_for("the good rule dims every window", |session| {
        opacity(session, "any") == 0.5
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn the_users_always_on_top_wins_over_a_rule_and_a_title_change_does_not_take_it_back() {
    let (_prefix, mut session) = start_with(
        r#"    rule "up" {
        match title-regex="^up"
        keep-above true
    }
"#,
    );
    let _other = open(&mut session, "other", (300, 200));
    let mut lifted = open(&mut session, "lifted", (300, 200));
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);

    // The rule keeps lifted above: a click on the other window raises it under lifted.
    lifted.set_title(0, "up");
    session.wait_for("lifted is kept on top", |session| {
        top_window(session).as_deref() == Some("lifted")
    });
    click_corner(&mut session, &mut pointer, "other");
    assert_eq!(top_window(&session).as_deref(), Some("lifted"));

    // The user turns Always on top off from lifted's menu: a click on the other window puts it over lifted.
    open_menu(&mut session, &mut pointer, "lifted", "lifted's menu opens");
    choose(&mut session, &mut pointer, "Always on top");
    click_corner(&mut session, &mut pointer, "other");
    session.wait_for("the other window is over lifted", |session| {
        top_window(session).as_deref() == Some("other")
    });

    // The title leaves the rule's match and comes back into it: the rule's word changes twice, the user's choice stays.
    lifted.set_title(0, "plain");
    session.wait_for("lifted is titled plain", |session| {
        node_of(session, "lifted").is_some_and(|node| node.title == "plain")
    });
    std::thread::sleep(QUIET);
    lifted.set_title(0, "up again");
    session.wait_for("lifted has its new title", |session| {
        node_of(session, "lifted").is_some_and(|node| node.title == "up again")
    });
    std::thread::sleep(QUIET);
    click_corner(&mut session, &mut pointer, "lifted");
    click_corner(&mut session, &mut pointer, "other");
    session.wait_for("the other window is over lifted again", |session| {
        top_window(session).as_deref() == Some("other")
    });
    std::thread::sleep(QUIET);
    assert_eq!(top_window(&session).as_deref(), Some("other"), "{}", session.log_text());
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_fullscreen_window_covers_a_kept_above_one_until_it_leaves_fullscreen() {
    let (_prefix, mut session) = start_with(
        r#"    rule "up" {
        match {
            app-id "lifted"
        }
        keep-above true
    }
"#,
    );
    let mut other = open(&mut session, "other", (300, 200));
    let _lifted = open(&mut session, "lifted", (300, 200));
    session.wait_for("lifted is kept on top", |session| {
        top_window(session).as_deref() == Some("lifted")
    });

    // A fullscreen window on the same workspace covers the kept-above one.
    other.fullscreen(0);
    session.wait_for("the fullscreen window covers lifted", |session| {
        flag(session, "other", "fullscreen") == Some(true) && top_window(session).as_deref() == Some("other")
    });
    std::thread::sleep(QUIET);
    assert_eq!(top_window(&session).as_deref(), Some("other"), "{}", session.log_text());

    // Leaving fullscreen puts the kept-above window back on top.
    other.unfullscreen(0);
    session.wait_for("lifted is on top again", |session| {
        flag(session, "other", "fullscreen") != Some(true) && top_window(session).as_deref() == Some("lifted")
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Whether the window of `app` is shown: the tree carries `visible` false for a hidden one.
fn shown(session: &Gnoblin, app: &str) -> bool {
    flag(session, app, "visible") != Some(false)
}

#[test]
fn the_sticky_key_turns_a_rules_sticky_off_for_that_window_and_on_again() {
    let (_prefix, mut session) = start(&format!(
        "{FOUR}{NO_PINGS}window-rules {{\n    rule \"pinned\" {{\n        match app-id=\"pinned\"\n        sticky true\n    }}\n}}\n\
         shortcuts {{\n    sticky binding=\"Super+Shift+s\" call=\"window-state::sticky\"\n}}\n"
    ));
    session.wait_log("window-rules read its block", |line| {
        line.contains("window-rules: rules in force:")
    });
    session.wait_log("the shortcuts are bound", |line| line.contains("shortcuts: "));
    let _other = open(&mut session, "other", (300, 200));
    let _pinned = open(&mut session, "pinned", (300, 200));
    let mut keys = Typist::connect(&session.wayland());
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    let mut panel = Panel::connect(&session.wayland());
    session.wait_for("workspace 1 shows", |_| panel.active() == ["1"]);

    // The rule's sticky: pinned goes along to workspace 2 and back.
    keys.super_plus(KEY_2);
    session.wait_for("pinned shows on workspace 2, other does not", |session| {
        panel.active() == ["2"] && shown(session, "pinned") && !shown(session, "other")
    });
    keys.super_plus(KEY_1);
    session.wait_for("back on workspace 1, both show", |session| {
        panel.active() == ["1"] && shown(session, "pinned") && shown(session, "other")
    });

    // The key turns it off for pinned: it stays on workspace 1.
    click_corner(&mut session, &mut pointer, "pinned");
    keys.super_shift_plus(KEY_S);
    // Nothing in the tree says a window is sticky: give the plugin time to hear the key before the switch.
    std::thread::sleep(QUIET);
    keys.super_plus(KEY_2);
    session.wait_for("workspace 2 shows without pinned", |session| {
        panel.active() == ["2"] && !shown(session, "pinned") && !shown(session, "other")
    });
    std::thread::sleep(QUIET);
    assert!(
        !shown(&session, "pinned"),
        "pinned is still sticky after the key\n{}",
        session.log_text()
    );
    keys.super_plus(KEY_1);
    session.wait_for("back on workspace 1, both show", |session| {
        panel.active() == ["1"] && shown(session, "pinned") && shown(session, "other")
    });

    // Pressed again, the key makes it sticky again.
    click_corner(&mut session, &mut pointer, "pinned");
    keys.super_shift_plus(KEY_S);
    std::thread::sleep(QUIET);
    keys.super_plus(KEY_2);
    session.wait_for("pinned shows on workspace 2 again", |session| {
        panel.active() == ["2"] && shown(session, "pinned") && !shown(session, "other")
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}
