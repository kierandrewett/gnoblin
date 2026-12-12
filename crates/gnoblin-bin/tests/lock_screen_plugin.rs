//! The bundled `lock-screen` plugin, end to end: the shipped binary with the plugin installed the way a package installs it, a
//! locker that takes the session lock and gives it back through Wayland (`ext_session_lock_v1`; the binary's password check is
//! PAM's, so no password can be typed here), and what the compositor's tree holds under the `lock` node.
//!
//! What is proved:
//!
//! - **The card comes up with the lock.** The session locks, the plugin puts its card under the `lock` node, engages, and the card
//!   shows the time and the hint.
//! - **It goes with the lock and comes back with the next one.** The session unlocks and the card is gone; it locks again and the
//!   card is up again. The plugin looks at the lock only while the session is locked, so the second lock starts that look again
//!   from the lock's `state` changing, not from a timer that was never stopped.
//! - **The card follows the screen after the second lock.** The card is drawn again on the plugin's turns, not only when the lock
//!   changes: the output's scale is changed while the session is locked, and the picture the card is drawn into is made again at
//!   the new scale. Only a turn of the plugin does that, so the look is running after the relock.
//!
//! Not proved here: that no turn runs while the session is unlocked. Nothing the session publishes counts a plugin's callbacks, so
//! that is read off the plugin host thread's wake-ups (a syscall trace of an idle session), not asserted.

use std::time::{Duration, Instant};

mod support;
use support::lock_session::{LockView, view};
use support::native_plugin::*;
use support::wayland_lock::Locker;

/// How long a step may take on a machine that other tests keep busy.
const PATIENCE: Duration = Duration::from_secs(60);

/// The card's width in logical pixels, as the plugin draws it (`CARD_WIDTH` of the plugin).
const CARD_WIDTH: u32 = 360;

/// The session's `config.kdl`: every bundled plugin but the lock screen is off, and the output has `scale`.
fn config(scale: u32) -> String {
    let mut text: String = gnoblin_kdl::BUNDLED
        .iter()
        .filter(|name| **name != "lock-screen")
        .map(|name| format!("{name} false\n"))
        .collect();
    text.push_str(&format!("output \"HEADLESS-1\" {{\n    scale {scale}\n}}\n"));
    text
}

/// Waits until `check` holds of what the tree says about the lock.
#[track_caller]
fn wait_for_view(session: &Gnoblin, what: &str, mut check: impl FnMut(&LockView) -> bool) -> LockView {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let seen = view(&session.ipc());
        if check(&seen) {
            return seen;
        }
        assert!(
            Instant::now() < deadline,
            "never reached: {what}; the lock is {seen:?}\n{}",
            session.log_text()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Waits until the locker has been told `locked`.
#[track_caller]
fn wait_until_locked(session: &Gnoblin, locker: &mut Locker) {
    let deadline = Instant::now() + PATIENCE;
    while !locker.is_locked() {
        assert!(!locker.is_finished(), "the session refused the lock");
        assert!(
            Instant::now() < deadline,
            "the session never said locked\n{}",
            session.log_text()
        );
        locker.roundtrip();
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The width of the picture the card is drawn into, in pixels: the card's logical width times the scale it was drawn at. `None`
/// while no card holds a picture.
fn card_picture_width(session: &Gnoblin) -> Option<u32> {
    let nodes = support::snapshot(&session.ipc());
    let lock = nodes.iter().find(|node| node.class == "lock")?;
    nodes
        .iter()
        .filter(|node| node.parent == lock.id && node.class == "buffer")
        .find_map(|node| {
            let pixels = node.props.iter().find(|prop| prop.key == "pixels")?;
            let width = pixels.value_bytes.get(4..8)?;
            Some(u32::from_le_bytes([width[0], width[1], width[2], width[3]]))
        })
}

/// Whether `text` is a time the card shows: `HH:MM`.
fn is_a_time(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 5
        && bytes[2] == b':'
        && bytes
            .iter()
            .enumerate()
            .all(|(at, byte)| at == 2 || byte.is_ascii_digit())
}

#[test]
fn the_card_comes_up_with_each_lock_and_follows_the_screen_after_the_second() {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    home.write("config/gnoblin/config.kdl", &config(1));
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    session.wait_log("the lock screen runs", |line| {
        line.contains("the plugin lock-screen runs from ")
    });
    let mut locker = Locker::connect(&session.wayland());

    // The first lock: the card, with the time and the hint, engaged.
    locker.lock();
    wait_until_locked(&session, &mut locker);
    let up = wait_for_view(&session, "the first card is up", |seen| {
        seen.state == "locked" && seen.engaged && seen.texts.len() >= 2
    });
    assert!(is_a_time(&up.texts[0]), "the card shows the time: {:?}", up.texts);
    assert_eq!(up.texts[1], "Enter your password.", "and the hint: {:?}", up.texts);
    assert_eq!(card_picture_width(&session), Some(CARD_WIDTH), "drawn at scale 1");

    // The lock is given back: the card goes with it.
    locker.unlock();
    wait_for_view(&session, "the card is gone", |seen| {
        seen.state == "not-locked" && !seen.engaged && seen.screen.is_empty()
    });

    // The second lock: the card is up again.
    locker.lock();
    wait_until_locked(&session, &mut locker);
    let again = wait_for_view(&session, "the second card is up", |seen| {
        seen.state == "locked" && seen.engaged && seen.texts.len() >= 2
    });
    assert!(
        is_a_time(&again.texts[0]),
        "the second card shows the time: {:?}",
        again.texts
    );
    assert!(
        again.screen.iter().all(|node| !up.screen.contains(node)),
        "a new card, not the first one: {up:?} then {again:?}"
    );

    // The screen changes while the session stays locked: only a turn of the plugin draws the card again at the new scale.
    save_over(&session.home().config().join("config.kdl"), &config(2));
    let deadline = Instant::now() + PATIENCE;
    while card_picture_width(&session) != Some(CARD_WIDTH * 2) {
        assert!(
            Instant::now() < deadline,
            "the card was not drawn again at the new scale (it is {:?} wide)\n{}",
            card_picture_width(&session),
            session.log_text()
        );
        locker.roundtrip();
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(view(&session.ipc()).state, "locked", "the session stayed locked");

    locker.unlock();
    wait_for_view(&session, "the session unlocks", |seen| seen.state == "not-locked");
    assert!(session.exited().is_none(), "{}", session.log_text());
}
