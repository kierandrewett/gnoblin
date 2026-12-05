//! A locked session with no lock screen, against a real compositor: the blank cover, and input that reaches nothing.
//!
//! The session and the way the tests type and read the tree are `support/lock_session.rs`: the session is
//! [`Compositor::run`] on a headless backend with its sockets in a temporary directory and no plugin attached, its lock check
//! is the scripted `FakeAuthenticator` the other lock tests use in place of PAM (`accept("kieran", "hi")`), the lock is taken
//! through the tree as the screensaver service takes it, and the keys are injected on the seat path of a real keyboard
//! (`InputTap`), so they go through the lock gate. What the tests assert is what the compositor's tree holds, read over a
//! second connection, and what the clients hear.
//!
//! What is proven here:
//!
//! - The compositor draws no lock screen of its own: with no plugin the lock is not engaged and nothing is drawn under the
//!   `lock` node, so the cover is all there is. The right password typed at it unlocks nothing, because nothing takes it.
//! - Nothing typed at the locked session reaches a window: neither the one that had the keyboard before the lock nor one
//!   that arrived under it.
//! - A lock screen unlocks it: a connection that holds the tree, as a lock plugin does, asks the compositor to check the
//!   password (`authenticate`), and the session unlocks. The window that had the keyboard before the lock has it again, and
//!   the one that arrived under the lock does not take it.
//! - Not read: the pixels. The compositor draws the cover, but no test here reads the output's picture.
//!
//! The keys a lock screen hears on its entry are `gnoblin-compositor`'s `tests/lock_screen.rs`; the bundled `lock-screen`
//! plugin is that screen.

use std::time::{Duration, Instant};

mod support;
use support::Mapper;
use support::lock_session::*;

/// How long the tests type at the locked session: past the second a plugin's screen takes to come up, and past the three the
/// compositor's own lock card used to wait before it took the password.
const TYPING: Duration = Duration::from_secs(4);

/// A second client, with a keyboard, that maps a window under the lock. Returns it with what it hears.
fn arrives_under_the_lock(session: &Session) -> (Mapper, support::KeyLog) {
    let mut arrival = Mapper::connect(&session.wayland());
    let heard_by_arrival = arrival.keyboard();
    arrival.map_window("org.example.arrival", "Arrival");
    std::thread::sleep(Duration::from_millis(700));
    arrival.roundtrip();
    (arrival, heard_by_arrival)
}

/// Types the right password at the locked session for [`TYPING`], dispatching `clients` between the attempts, and asserts the
/// session never unlocked.
#[track_caller]
fn the_right_password_unlocks_nothing(session: &Session, clients: &mut [&mut Mapper]) {
    let until = Instant::now() + TYPING;
    while Instant::now() < until {
        type_the_password(session);
        std::thread::sleep(Duration::from_millis(300));
        for client in clients.iter_mut() {
            client.roundtrip();
        }
        let seen = view(&session.ipc());
        assert_eq!(
            seen.state, "locked",
            "a locked session with no lock screen unlocked: {seen:?}"
        );
    }
}

#[test]
fn with_no_lock_screen_the_cover_is_all_there_is_and_the_right_password_unlocks_nothing() {
    let session = Session::start();
    lock(&session);
    let seen = wait_until("the session locked", &session, |seen| seen.state == "locked");
    // Nobody draws a lock screen: the lock is not engaged and nothing is drawn under it.
    assert!(
        !seen.engaged && seen.texts.is_empty(),
        "a lock screen is up although no plugin draws one: {seen:?}"
    );
    the_right_password_unlocks_nothing(&session, &mut []);
    let seen = view(&session.ipc());
    assert!(
        !seen.engaged && seen.texts.is_empty(),
        "something took the lock screen while nobody draws one: {seen:?}"
    );
}

#[test]
fn nothing_typed_at_the_locked_session_reaches_the_window_that_had_the_keyboard() {
    let session = Session::start();
    let (mut mapper, keys) = client_with_the_keyboard(&session);
    lock(&session);
    wait_until("the session locked", &session, |seen| seen.state == "locked");
    the_right_password_unlocks_nothing(&session, &mut [&mut mapper]);
    key(&session, KEY_B);
    std::thread::sleep(Duration::from_millis(300));
    mapper.roundtrip();
    assert_eq!(
        keys.pressed(),
        [KEY_A],
        "the window heard a key typed at the locked session: {:?}",
        keys.pressed()
    );
}

#[test]
fn a_window_that_arrives_under_the_lock_hears_nothing_typed_at_it() {
    let session = Session::start();
    let (mut mapper, keys) = client_with_the_keyboard(&session);
    lock(&session);
    wait_until("the session locked", &session, |seen| seen.state == "locked");
    let (mut arrival, heard_by_arrival) = arrives_under_the_lock(&session);
    the_right_password_unlocks_nothing(&session, &mut [&mut mapper, &mut arrival]);
    assert!(
        heard_by_arrival.pressed().is_empty(),
        "the window that arrived under the lock heard what was typed: {:?}",
        heard_by_arrival.pressed()
    );
    assert_eq!(keys.pressed(), [KEY_A], "the first window heard the password");
}

#[test]
fn a_lock_screen_unlocks_and_the_window_that_had_the_keyboard_has_it_again() {
    let session = Session::start();
    let (mut mapper, keys) = client_with_the_keyboard(&session);
    lock(&session);
    wait_until("the session locked", &session, |seen| seen.state == "locked");
    let (mut arrival, heard_by_arrival) = arrives_under_the_lock(&session);
    support::unlock_as_a_lock_screen(&session.ipc(), "hi");
    assert_eq!(view(&session.ipc()).state, "not-locked");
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
