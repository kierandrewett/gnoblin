//! The `idle` plugin's block of `config.kdl`: after the time it sets without input the monitors are switched off and the session is
//! locked, and the next input lights the monitors again. What the tests read is the compositor's tree: each `screen` node's
//! `powered` and the `lock` node's `state`.

use crate::support::native_plugin::{Gnoblin, Pointer, Typist};
use crate::support::snapshot;

use super::bundled_plugins::start;
use super::desktop_windows::SCREEN;

/// The lock node's `state` before any lock.
const NOT_LOCKED: &str = "not-locked";

/// Whether every screen of the session reads `powered` as `on` (a screen that never had it written is on).
fn screens_powered(session: &Gnoblin, on: bool) -> bool {
    let nodes = snapshot(&session.ipc());
    let screens: Vec<_> = nodes.iter().filter(|node| node.class == "screen").collect();
    !screens.is_empty()
        && screens.iter().all(|screen| {
            screen
                .props
                .iter()
                .find(|prop| prop.key == "powered")
                .is_none_or(|prop| prop.value_bool)
                == on
        })
}

/// The `lock` node's `state`, or [`NOT_LOCKED`] when the tree has no lock node or the node has no state.
fn lock_state(session: &Gnoblin) -> String {
    snapshot(&session.ipc())
        .iter()
        .find(|node| node.class == "lock")
        .and_then(|lock| lock.props.iter().find(|prop| prop.key == "state"))
        .map_or_else(|| NOT_LOCKED.to_owned(), |prop| prop.value_text.clone())
}

#[test]
fn blank_after_switches_the_monitors_off_and_input_lights_them_and_lock_after_locks() {
    let (_prefix, mut session) = start("idle {\n    blank-after 1\n    lock-after 3\n}\n");
    session.wait_log("the idle plugin read its block", |line| {
        line.contains("idle: lock after 3 s, blank after 1 s")
    });
    session.wait_for("the monitors are switched off", |session| {
        screens_powered(session, false)
    });
    let mut pointer = Pointer::connect(&session.wayland_privileged(), SCREEN);
    pointer.move_to(100, 100);
    session.wait_for("the pointer's move lights the monitors", |session| {
        screens_powered(session, true)
    });
    session.wait_for("the session is locked", |session| lock_state(session) == "locked");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_timer_with_a_mistake_is_off_and_the_mistake_is_logged_at_its_line() {
    let (_prefix, mut session) = start("idle {\n    lock-after 0\n}\n");
    session.wait_log("the idle plugin read its block", |line| {
        line.contains("idle: lock after never, blank after never")
    });
    session.wait_log("the mistake, at its line", |line| {
        line.contains("config.kdl:2") && line.contains("`lock-after` takes a number of seconds above 0")
    });
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert!(screens_powered(&session, true), "no timer switched a monitor off");
    assert_eq!(lock_state(&session), NOT_LOCKED, "no timer locked the session");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_shortcut_calling_idle_toggle_holds_the_session_awake_and_a_second_press_lets_it_lock() {
    const KEY_Z: u32 = 44;
    let (_prefix, mut session) =
        start("idle {\n    lock-after 2\n}\nshortcuts {\n    stay-awake binding=\"Alt+z\" call=\"idle::toggle\"\n}\n");
    session.wait_log("the idle plugin read its block", |line| {
        line.contains("idle: lock after 2 s, blank after never")
    });
    session.wait_log("the shortcut is bound", |line| line.contains("shortcuts: 1 bound"));
    let mut keys = Typist::connect(&session.wayland_privileged());
    keys.alt_plus(KEY_Z);
    session.wait_log("the first press holds the session awake", |line| {
        line.contains("idle: the session is held awake (idle::toggle)")
    });
    std::thread::sleep(std::time::Duration::from_secs(4));
    assert_eq!(lock_state(&session), NOT_LOCKED, "the held session locked");
    keys.alt_plus(KEY_Z);
    session.wait_log("the second press lets it idle", |line| {
        line.contains("idle: the session may idle again (idle::toggle)")
    });
    session.wait_for("the session is locked", |session| lock_state(session) == "locked");
    assert!(session.exited().is_none(), "{}", session.log_text());
}
