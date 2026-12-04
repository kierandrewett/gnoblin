//! What the tests of the session lock against a real compositor share (`lock_card.rs`).
//!
//! The session is [`Compositor::run`] on a headless backend with its sockets in a temporary directory, and its lock
//! check is the scripted `FakeAuthenticator` the other lock tests use in place of PAM (`accept("kieran", "hi")`). The
//! lock is taken through the tree, as the screensaver service takes it (an observer's `lock` call). The keys are
//! injected on the seat path of a real keyboard (`InputTap`): they go through the lock gate, which gives them to the
//! compositor's built-in card and to nothing else. What the tests assert is what the compositor's tree holds, read over
//! a second connection.
#![allow(dead_code)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use gnoblin_backend::{DeviceInfo, DeviceKind, InputEvent};
use gnoblin_compositor::{Compositor, InputTap, SessionConfig, StopHandle};
use gnoblin_types::DeviceId;

use super::{KeyLog, Mapper, snapshot};

pub const PATIENCE: Duration = Duration::from_secs(60);
pub const USER: &str = "kieran";

pub const KEY_A: u32 = 30;
pub const KEY_B: u32 = 48;
pub const KEY_H: u32 = 35;
pub const KEY_I: u32 = 23;
pub const KEY_N: u32 = 49;
pub const KEY_O: u32 = 24;
pub const KEY_ENTER: u32 = 28;

/// The keyboard the tests type on. The seat reads the character a key types from its keyboard's own state, so the
/// keyboard is announced first, as a backend announces a real one.
pub const KEYBOARD: DeviceId = DeviceId::new(7);

/// How long a plugin may stop renewing its lease on the lock screen, and then stay away, before the compositor's card
/// takes the password: the lease lapses after `LOCK_UI_LEASE_MS` and the card waits `LOCK_UI_GRACE_MS` more.
pub const CARD_WITHIN: Duration =
    Duration::from_millis(gnoblin_wayland::LOCK_UI_LEASE_MS + gnoblin_wayland::LOCK_UI_GRACE_MS);

/// What a test adds to a bound for the compositor's own latency and for a machine that other tests keep busy. The
/// bounds are wall-clock; this is the one place they are loosened.
pub const SLACK: Duration = Duration::from_secs(5);

/// A headless compositor on sockets of its own, with the scripted password check.
pub struct Session {
    directory: tempfile::TempDir,
    stop: StopHandle,
    pub input: InputTap,
    thread: Option<JoinHandle<()>>,
}

impl Session {
    pub fn start() -> Self {
        Self::start_accepting("hi")
    }

    /// A session whose scripted password check accepts `password` for the session user.
    pub fn start_accepting(password: &str) -> Self {
        let password = password.to_owned();
        let directory = tempfile::tempdir().expect("a temporary directory");
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700)).expect("the directory mode");
        let stop = StopHandle::new();
        let input = InputTap::new();
        let mut config = SessionConfig {
            providers: super::stock_providers(),
            ipc_socket: Some(directory.path().join("ipc.sock")),
            stop: Some(stop.clone()),
            input_tap: Some(input.clone()),
            ..SessionConfig::default()
        };
        config.wayland.socket_path = Some(directory.path().join("wayland.sock"));
        // The compositor pings the client of every mapped window and marks one that has not answered within this time as
        // unresponsive: a test thread that a loaded machine does not schedule for that long is not a hung application.
        config.wayland.check_alive_timeout = Duration::ZERO;
        // The screens' memory numbers are published as a change a second into a session: a change the tests do not count.
        config.wayland.gpu_memory_period = Duration::ZERO;
        config.wayland.lock_check = Some(gnoblin_wayland::LockCheck {
            authenticator: Arc::new(gnoblin_lock_auth::FakeAuthenticator::new().accept(USER, &password)),
            user: Some(USER.to_owned()),
        });
        let thread = std::thread::Builder::new()
            .name("compositor".to_owned())
            .spawn(move || {
                Compositor::run(config).expect("the compositor runs until it is stopped");
            })
            .expect("the session thread");
        let session = Self {
            directory,
            stop,
            input,
            thread: Some(thread),
        };
        let deadline = Instant::now() + PATIENCE;
        while UnixStream::connect(session.ipc()).is_err() {
            assert!(Instant::now() < deadline, "the compositor never listened");
            std::thread::sleep(Duration::from_millis(5));
        }
        while !session.input.inject(InputEvent::DeviceAdded {
            device: DeviceInfo::new(KEYBOARD, "Test keyboard", DeviceKind::Keyboard),
        }) {
            assert!(Instant::now() < deadline, "the session never took input");
            std::thread::sleep(Duration::from_millis(5));
        }
        session
    }

    pub fn ipc(&self) -> PathBuf {
        self.directory.path().join("ipc.sock")
    }

    /// Where the compositor serves Wayland clients.
    pub fn wayland(&self) -> PathBuf {
        self.directory.path().join("wayland.sock")
    }

    /// Stops the compositor and waits for its thread, which fails the test with the thread's own message if it panicked
    /// (`Compositor::run` ended in an error). A second call does nothing.
    pub fn finish(&mut self) {
        self.stop.request();
        if let Some(thread) = self.thread.take() {
            super::join_worker(thread);
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.finish();
    }
}

// ---- reading the tree ---------------------------------------------------------------------------------------------

/// What the compositor's tree says about the lock and the lock screen.
#[derive(Debug, Default)]
pub struct LockView {
    pub state: String,
    pub engaged: bool,
    /// Every string painted by a canvas under the `lock` node, in tree order.
    pub texts: Vec<String>,
}

pub fn view(ipc: &Path) -> LockView {
    let nodes = snapshot(ipc);
    let mut out = LockView::default();
    let Some(lock) = nodes.iter().find(|node| node.class == "lock") else {
        return out;
    };
    let prop = |node: &gnoblin_proto::tree::snapshot_node::Properties, key: &str| {
        node.props.iter().find(|prop| prop.key == key).cloned()
    };
    out.state = prop(lock, "state").map_or_else(|| "not-locked".to_owned(), |prop| prop.value_text);
    out.engaged = prop(lock, "engaged").is_some_and(|prop| prop.value_bool);
    // The lock screen's canvases: the scrim is a child of the lock node, the rest are beneath it.
    let mut under = vec![lock.id];
    let mut at = 0;
    while at < under.len() {
        let parent = under[at];
        under.extend(nodes.iter().filter(|node| node.parent == parent).map(|node| node.id));
        at += 1;
    }
    for node in nodes
        .iter()
        .filter(|node| node.class == "canvas" && under.contains(&node.id))
    {
        if let Some(content) = prop(node, "content")
            && let Ok(list) = gnoblin_paint::decode(&content.value_bytes)
        {
            out.texts.extend(list.ops.iter().filter_map(|op| match op {
                gnoblin_paint::PaintOp::Text { text, .. } => Some(text.clone()),
                _ => None,
            }));
        }
    }
    out
}

pub fn wait_until(what: &str, session: &Session, mut check: impl FnMut(&LockView) -> bool) -> LockView {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let seen = view(&session.ipc());
        if check(&seen) {
            return seen;
        }
        assert!(Instant::now() < deadline, "never reached: {what}; the lock is {seen:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Takes the lock the way the screensaver service does: an observer's `lock` call.
pub fn lock(session: &Session) {
    super::take_lock(&session.ipc());
}

pub fn key(session: &Session, code: u32) {
    for pressed in [true, false] {
        assert!(session.input.inject(InputEvent::Key {
            device: KEYBOARD,
            keycode: code,
            pressed,
        }));
    }
}

pub fn type_and_enter(session: &Session, codes: &[u32]) {
    for code in codes {
        key(session, *code);
    }
    key(session, KEY_ENTER);
}

/// The right password and Enter, as a user types them.
pub fn type_the_password(session: &Session) {
    type_and_enter(session, &[KEY_H, KEY_I]);
}

/// A wrong password and Enter.
pub fn type_a_wrong_password(session: &Session) {
    type_and_enter(session, &[KEY_N, KEY_O]);
}

/// Enter with nothing typed: the empty password.
pub fn type_nothing(session: &Session) {
    key(session, KEY_ENTER);
}

/// What a locked session asks of the compositor's card: a wrong password and an empty one never unlock it, and the right one
/// does within `card_after + SLACK` of `since`. `card_after` is when the card is surely up. `wait` passes the time between the
/// attempts. Returns how long after `since` the session unlocked.
#[track_caller]
pub fn the_password_is_still_needed(
    session: &Session,
    since: Instant,
    card_after: Duration,
    mut wait: impl FnMut(Duration),
) -> Duration {
    let ipc = session.ipc();
    let still_locked = |when: &str| {
        let seen = view(&ipc);
        assert_eq!(
            seen.state, "locked",
            "{when}: a password that was not the right one unlocked: {seen:?}"
        );
    };
    // Before the card can be up: a wrong password and an empty one, typed at whoever holds the keys.
    type_a_wrong_password(session);
    wait(Duration::from_millis(300));
    still_locked("a wrong password");
    type_nothing(session);
    wait(Duration::from_millis(300));
    still_locked("an empty password");
    // Across the takeover, and then a wrong one when the card is surely up.
    while since.elapsed() < card_after + Duration::from_millis(500) {
        wait(Duration::from_millis(100));
        still_locked("the takeover");
    }
    type_a_wrong_password(session);
    wait(Duration::from_millis(300));
    still_locked("a wrong password at the card");
    // The right one, until it takes.
    let deadline = since + card_after + SLACK;
    loop {
        type_the_password(session);
        wait(Duration::from_millis(400));
        if view(&ipc).state == "not-locked" {
            return since.elapsed();
        }
        assert!(
            Instant::now() < deadline,
            "nobody took the right password within {:?} of the failure: {:?}",
            card_after + SLACK,
            view(&ipc)
        );
    }
}

// ---- a client with the keyboard, and what a locked session keeps from it ---------------------------------------------

/// Dispatches the client until it has heard `code` pressed, or the time is up.
pub fn heard(mapper: &mut Mapper, keys: &KeyLog, code: u32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        mapper.roundtrip();
        if keys.pressed().contains(&code) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// Types the right password until the session unlocks, dispatching the client between the attempts.
#[track_caller]
pub fn unlock(session: &Session, mapper: &mut Mapper) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        type_the_password(session);
        std::thread::sleep(Duration::from_millis(400));
        mapper.roundtrip();
        let seen = view(&session.ipc());
        if seen.state == "not-locked" {
            return;
        }
        assert!(Instant::now() < deadline, "the session never unlocked: {seen:?}");
    }
}

/// A client with a mapped window and the keyboard, and the log of what it hears.
#[track_caller]
pub fn client_with_the_keyboard(session: &Session) -> (Mapper, KeyLog) {
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("org.example.app", "App");
    let keys = mapper.keyboard();
    // The window has the keyboard when a key typed at the session reaches it.
    key(session, KEY_A);
    assert!(
        heard(&mut mapper, &keys, KEY_A),
        "the client never heard a key typed before the lock"
    );
    (mapper, keys)
}
