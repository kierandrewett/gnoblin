//! Example 31 run for real from the three languages: the shipped binary serving a shell that starts the not-responding alert, puts the
//! stock lock screen to work, opens the launcher with a chord and flips the overview with another, with a real Wayland client that stops
//! answering the compositor's pings and a virtual keyboard that types.
//!
//! What is asserted is what the compositor's tree holds and what the shell logs:
//!
//! - A client that leaves the liveness ping unanswered gets the alert, which names its window. Force quit is off for the arming time, so
//!   Tab and Return at once close nothing, and Escape (Wait) closes the card. Force quit after the arming time asks the compositor to kill
//!   the client's process, which here is this test, so the press after arming is the replay's (`tests/shell_ui.rs` of the std crate).
//! - The session is locked the way the screensaver service locks it. The lock is engaged by the native screen, which draws the hint under
//!   the lock node; a password typed at it goes to the compositor and the screen shows what came back. The shipped binary checks the
//!   password with PAM, so a right password cannot be typed here: the right password and every other message are the replay's.
//! - `<Super>space` opens the launcher, typed text is painted, Return runs the command through the shell's callback.
//! - `<Super>o` flips the overview.
//! - `<Super>t` shows a toast, which paints its text and removes itself after its hold.
//! - The shell calls `Ui.estimateText` and `Ui.encodePaintList` once when it starts, and the test reads what they answered: the estimate of
//!   "Hello" at size 10, the first bytes, the length and a line's width read back from a three-operation paint list, and the refusal of a list with a bad operation.
//!
//! One core and one std are mapped.

use std::path::Path;
use std::time::Duration;

use crate::support::lock_session::view;
use crate::support::native_shell::{
    Gnoblin, Home, KEY_A, KEY_B, KEY_ENTER, KEY_ESC, KEY_O, KEY_SPACE, KEY_T, KEY_TAB, Launch, Start, Typist,
    staged_library_path, start_script_in, std_shells,
};
use crate::support::{Mapper, snapshot, take_lock};
use crate::{copy_example, serving};

use super::native_std::assert_one_core_one_std;

/// The compositor pings a client and marks one that has not answered within this time as unresponsive.
const CHECK_ALIVE: &str = "window-management {\n    check-alive-timeout 800\n}\n";

fn home() -> Home {
    let home = Home::new();
    home.write("config/gnoblin/config.kdl", CHECK_ALIVE);
    home
}

/// Whether some canvas of the tree paints `text`.
fn paints(ipc: &Path, text: &str) -> bool {
    snapshot(ipc).iter().any(|node| {
        node.class == "canvas"
            && node.props.iter().any(|prop| {
                prop.key == "content"
                    && gnoblin_paint::decode(&prop.value_bytes)
                        .is_ok_and(|list| format!("{:?}", list.ops).contains(&format!("text: {text:?}")))
            })
    })
}

/// The node the seat's keyboard focus is on, and whether that node is a canvas.
fn keyboard_focus(ipc: &Path) -> Option<(u64, bool)> {
    let nodes = snapshot(ipc);
    let focused = nodes
        .iter()
        .filter(|node| node.class == "seat")
        .flat_map(|node| node.props.iter())
        .find(|prop| prop.key == "focus")
        .map(|prop| prop.value_node)?;
    Some((
        focused,
        nodes.iter().any(|node| node.id == focused && node.class == "canvas"),
    ))
}

#[track_caller]
fn the_shell_ui_works(session: &mut Gnoblin) {
    session.wait_log("the shell started", |line| line.contains("shell-ui: running"));
    assert!(
        session
            .log()
            .iter()
            .any(|line| line.text.contains("shell-ui: the lock screen is ready, shown false")),
        "{}",
        session.log_text()
    );
    // The two functions that need no canvas answered when the shell started.
    for needed in [
        "shell-ui: estimate 25x15 ascent 11",
        "shell-ui: paint list of 40 bytes GNPL, line width 3",
        "shell-ui: bad paint list refused:",
    ] {
        assert!(
            session.log().iter().any(|line| line.text.contains(needed)),
            "the shell never said {needed:?}: {}",
            session.log_text()
        );
    }
    let refused = session
        .find(|line| line.contains("shell-ui: bad paint list refused:"))
        .expect("a refusal");
    assert!(
        refused
            .text
            .contains("draw op 2: a colour is #rgb, #rgba, #rrggbb or #rrggbbaa, not red"),
        "the refusal names the bad operation: {}",
        refused.text
    );
    let ipc = session.ipc();
    let mut mapper = Mapper::connect(&session.wayland());
    let mut typist = Typist::connect(&session.wayland());

    // A client that reads none of its events from here on answers no ping.
    mapper.map_window("org.example.stuck", "Stuck");
    let alert = "Stuck is not responding";
    session.wait_for("the alert opened", |_| paints(&ipc, alert));
    // Force quit is off for the arming time: Tab goes to it, Return closes nothing.
    typist.tap(KEY_TAB);
    typist.tap(KEY_ENTER);
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        paints(&ipc, alert),
        "Return on a Force quit that is not armed closed the alert"
    );
    assert!(
        session
            .find(|line| line.contains("shell-ui: the alert for window"))
            .is_none(),
        "{}",
        session.log_text()
    );
    // Escape waits: the card goes and the shell is told.
    typist.tap(KEY_ESC);
    session.wait_log("the alert ended", |line| {
        line.contains("shell-ui: the alert for window")
    });
    session.wait_for("the card is gone", |_| !paints(&ipc, alert));
    // The client answers again.
    mapper.roundtrip();

    // The launcher: a chord opens it, what is typed is painted, Return runs it. The shell logs that the launcher is open
    // when its entry asks for the keyboard, and the compositor applies that a frame later; keys typed before then go to
    // what held it, as the TypeScript shell's launcher showed in CI (Fedora 43 job 138995588463). So the test waits for
    // the focus to move off what held it before the chord and onto a canvas.
    let before = keyboard_focus(&ipc).map(|(node, _)| node);
    typist.super_plus(KEY_SPACE);
    session.wait_log("the launcher opened", |line| {
        line.contains("shell-ui: the launcher is open")
    });
    session.wait_for("the launcher's entry holds the keyboard", |_| {
        keyboard_focus(&ipc).is_some_and(|(node, canvas)| canvas && Some(node) != before)
    });
    typist.tap(KEY_A);
    typist.tap(KEY_B);
    session.wait_for("the typed text is painted", |_| paints(&ipc, "ab"));
    typist.tap(KEY_ENTER);
    session.wait_log("the launcher ran the command", |line| {
        line.contains("shell-ui: the launcher ran ab")
    });
    session.wait_for("the launcher is gone", |_| !paints(&ipc, "ab"));

    // A toast shows its text and removes itself once its hold has run out.
    typist.super_plus(KEY_T);
    session.wait_log("the toast is up", |line| line.contains("shell-ui: the toast is up"));
    session.wait_for("the toast paints its text", |_| paints(&ipc, "Toast of the shell"));
    session.wait_for("the toast removed itself", |_| !paints(&ipc, "Toast of the shell"));

    // The overview flips with its chord.
    typist.super_plus(KEY_O);
    session.wait_log("the overview is on", |line| {
        line.contains("shell-ui: the overview is on")
    });
    typist.super_plus(KEY_O);
    session.wait_log("the overview is off", |line| {
        line.contains("shell-ui: the overview is off")
    });

    // The lock: engaged by the native screen, which draws its hint under the lock node.
    take_lock(&ipc);
    session.wait_for("the native screen engaged the lock", |_| {
        let seen = view(&ipc);
        seen.state == "locked" && seen.engaged && seen.texts.iter().any(|text| text == "Enter your password.")
    });
    typist.tap(KEY_A);
    typist.tap(KEY_B);
    typist.tap(KEY_ENTER);
    session.wait_for("the screen shows what the compositor answered", |_| {
        view(&ipc).texts.iter().any(|text| {
            text == "Wrong password." || text == "The password could not be checked." || text.starts_with("Too many")
        })
    });
    let seen = view(&ipc);
    assert!(
        seen.engaged && seen.state == "locked",
        "a wrong password does not unlock: {seen:?}"
    );
    assert!(
        !seen.texts.iter().any(|text| text == "Enter your password."),
        "the hint is replaced by the answer: {seen:?}"
    );
    assert_one_core_one_std(session);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn example_31_a_std_shell_raises_the_alert_opens_the_launcher_flips_the_overview_and_locks_with_its_own_screen() {
    let launch = Launch::compositor(&[])
        .with_arg(&std_shells().shell_ui)
        .with_env("LD_LIBRARY_PATH", &staged_library_path());
    let mut session = Gnoblin::launch(home(), launch);
    session.wait_serving();
    session.wait_log("the native shell serves in process", |line| {
        line.contains("serves in process")
    });
    the_shell_ui_works(&mut session);
}

#[test]
fn example_31_a_typescript_shell_raises_the_alert_opens_the_launcher_flips_the_overview_and_locks_with_its_own_screen()
{
    let dir = copy_example("31-native-shell-ui");
    let mut session = start_script_in(home(), None, Start::Compositor, &dir.path().join("shell.ts"), &[]);
    serving(&mut session);
    the_shell_ui_works(&mut session);
}

#[test]
fn example_31_a_python_shell_raises_the_alert_opens_the_launcher_flips_the_overview_and_locks_with_its_own_screen() {
    let dir = copy_example("31-native-shell-ui");
    let mut session = start_script_in(home(), None, Start::Compositor, &dir.path().join("shell.py"), &[]);
    serving(&mut session);
    the_shell_ui_works(&mut session);
    assert!(!session.log_text().contains("Traceback"), "{}", session.log_text());
}
