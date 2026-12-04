//! The compositor's built-in lock card, with no plugin attached, against a real compositor.
//!
//! The session and the way the tests type and read the tree are `support/lock_session.rs`: the session is
//! [`Compositor::run`] on a headless backend with its sockets in a temporary directory, its lock check is the scripted
//! `FakeAuthenticator` the other lock tests use in place of PAM (`accept("kieran", "hi")`), the lock is taken through
//! the tree as the screensaver service takes it, and the keys are injected on the seat path of a real keyboard
//! (`InputTap`): they go through the lock gate, which gives them to the built-in card and to nothing else. What the tests
//! assert is what the compositor's tree holds, read over a second connection.
//!
//! What is proven here:
//!
//! - The right password typed at the locked session unlocks it: the card took the keys and the PAM test double checked
//!   them. An empty and a wrong one never unlock it.
//! - A window that had the keyboard before the lock hears none of the keys typed at the card, and hears keys again once
//!   the session is unlocked; a window that arrived under the lock does not take the keyboard from it.
//! - The card takes the password within the tail of `docs/guides/lock-screen.md` after the cover is proven. The scenario
//!   runs `GNOBLIN_LOCK_BOUND_RUNS` times (three by default) on a fresh session and prints the minimum, the median and the
//!   maximum: `GNOBLIN_LOCK_BOUND_RUNS=20 cargo test --release -p gnoblin-bin --test lock_card -- --nocapture`.
//! - Not read: the pixels. The compositor draws the card over the cover, but no test here reads the output's picture.

use std::time::{Duration, Instant};

mod support;
use support::Mapper;
use support::lock_session::*;

/// How often the right password is typed while the card is awaited.
const POLL: Duration = Duration::from_millis(25);

/// What the card may take after the cover is proven, as the page states it: half a second in a release build, which is the
/// product's, and a second in a debug build, which is what `cargo test` runs.
const TAIL: Duration = Duration::from_millis(if cfg!(debug_assertions) { 1_000 } else { 500 });

fn runs() -> usize {
    std::env::var("GNOBLIN_LOCK_BOUND_RUNS")
        .ok()
        .and_then(|runs| runs.parse().ok())
        .unwrap_or(3)
}

/// Types the right password every [`POLL`] until the session is seen unlocked, and returns when.
#[track_caller]
fn until_unlocked(session: &Session, patience: Duration) -> Instant {
    let deadline = Instant::now() + patience;
    loop {
        type_the_password(session);
        std::thread::sleep(POLL);
        if view(&session.ipc()).state == "not-locked" {
            return Instant::now();
        }
        assert!(
            Instant::now() < deadline,
            "nobody took the right password in {patience:?}"
        );
    }
}

/// A second client, with a keyboard, that maps a window under the lock. Returns it with what it hears.
fn arrives_under_the_lock(session: &Session) -> (Mapper, support::KeyLog) {
    let mut arrival = Mapper::connect(&session.wayland());
    let heard_by_arrival = arrival.keyboard();
    arrival.map_window("org.example.arrival", "Arrival");
    std::thread::sleep(Duration::from_millis(700));
    arrival.roundtrip();
    (arrival, heard_by_arrival)
}

#[test]
fn the_right_password_typed_at_the_locked_session_unlocks_it() {
    let session = Session::start();
    lock(&session);
    wait_until("the session locked", &session, |seen| seen.state == "locked");
    // A key typed before the built-in card is up is dropped by the lock gate, so the password is typed until it works.
    let deadline = Instant::now() + PATIENCE;
    loop {
        type_and_enter(&session, &[KEY_H, KEY_I]);
        std::thread::sleep(Duration::from_millis(300));
        let seen = view(&session.ipc());
        if seen.state == "not-locked" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "a locked session with no plugin never unlocked: {seen:?}"
        );
    }
}

#[test]
fn the_card_takes_the_password_and_the_window_hears_none_of_it() {
    let session = Session::start();
    let (mut mapper, keys) = client_with_the_keyboard(&session);
    lock(&session);
    wait_until("the session locked", &session, |seen| seen.state == "locked");
    let proven = Instant::now();
    // Nobody draws a lock screen: the lock is not engaged and no canvas is drawn under it.
    let seen = view(&session.ipc());
    assert!(
        !seen.engaged && seen.texts.is_empty(),
        "a lock screen is up although no plugin draws one: {seen:?}"
    );
    // An empty password and a wrong one never unlock; the right one does. The client is dispatched between the attempts,
    // so it hears whatever the compositor gives it.
    let took = the_password_is_still_needed(&session, proven, Duration::ZERO, |window| {
        mapper.roundtrip();
        std::thread::sleep(window);
    });
    eprintln!("the session unlocked through the card {took:?} after the cover was proven");
    mapper.roundtrip();
    assert_eq!(
        keys.pressed(),
        [KEY_A],
        "the window heard a key typed at the locked session: {:?}",
        keys.pressed()
    );
    // The keyboard goes back to the window that had it: the card is gone and the session takes keys again.
    assert_eq!(view(&session.ipc()).state, "not-locked");
    key(&session, KEY_B);
    assert!(
        heard(&mut mapper, &keys, KEY_B),
        "the window never heard a key after the unlock through the card"
    );
}

#[test]
fn a_window_that_arrived_under_the_lock_leaves_the_keyboard_with_the_one_that_had_it_after_an_unlock_through_the_card()
{
    let session = Session::start();
    let (mut mapper, keys) = client_with_the_keyboard(&session);
    lock(&session);
    wait_until("the session locked", &session, |seen| seen.state == "locked");
    let (mut arrival, heard_by_arrival) = arrives_under_the_lock(&session);
    unlock(&session, &mut mapper);
    arrival.roundtrip();
    assert_eq!(keys.pressed(), [KEY_A], "the first window heard the password");
    assert!(
        heard_by_arrival.pressed().is_empty(),
        "the window that arrived under the lock heard the password: {:?}",
        heard_by_arrival.pressed()
    );
    key(&session, KEY_B);
    assert!(
        heard(&mut mapper, &keys, KEY_B),
        "the window that had the keyboard before the lock never heard a key after the unlock"
    );
    arrival.roundtrip();
    assert!(
        heard_by_arrival.pressed().is_empty(),
        "the window that arrived under the lock took the keyboard: {:?}",
        heard_by_arrival.pressed()
    );
}

#[test]
fn the_card_takes_the_password_within_the_tail() {
    let mut measured = Vec::new();
    for run in 0..runs() {
        let session = Session::start();
        let (_mapper, _keys) = client_with_the_keyboard(&session);
        lock(&session);
        wait_until("the session locked", &session, |seen| seen.state == "locked");
        let proven = Instant::now();
        let unlocked = until_unlocked(&session, TAIL + Duration::from_secs(5));
        let took = unlocked.duration_since(proven);
        eprintln!("run {run}: the card took the password {took:?} after the cover was proven");
        measured.push(took);
    }
    measured.sort();
    let (min, median, max) = (measured[0], measured[measured.len() / 2], measured[measured.len() - 1]);
    eprintln!(
        "the card after the cover: {} runs, min {min:?}, median {median:?}, max {max:?}; bound {TAIL:?} ({})",
        measured.len(),
        if cfg!(debug_assertions) {
            "debug build"
        } else {
            "release build"
        }
    );
    for (run, took) in measured.iter().enumerate() {
        assert!(
            *took <= TAIL,
            "run {run}: the card took the password {took:?} after the cover; the page says at most {TAIL:?}"
        );
    }
}
