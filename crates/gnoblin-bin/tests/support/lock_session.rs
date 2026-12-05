//! What the tests of the session lock against a real compositor share (`lock_cover.rs`).
//!
//! The session is [`Compositor::run`] on a headless backend with its sockets in a temporary directory, and its lock
//! check is the scripted `FakeAuthenticator` the other lock tests use in place of PAM (`accept("kieran", "hi")`). The
//! lock is taken through the tree, as the screensaver service takes it (an observer's `lock` call). The keys are
//! injected on the seat path of a real keyboard (`InputTap`), so they go through the lock gate. What the tests assert is
//! what the compositor's tree holds, read over a second connection.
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
pub const KEY_ENTER: u32 = 28;

/// The keyboard the tests type on. The seat reads the character a key types from its keyboard's own state, so the
/// keyboard is announced first, as a backend announces a real one.
pub const KEYBOARD: DeviceId = DeviceId::new(7);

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
    /// Every string a lock screen shows under the `lock` node, in tree order: the text a canvas paints, and the `label` of a
    /// buffer (what its picture says).
    pub texts: Vec<String>,
    /// The ids of the nodes under the `lock` node, at any depth, breadth first: the lock screen's, when one is up.
    pub screen: Vec<u64>,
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
    // The lock screen's nodes: whatever is drawn under the lock node, at any depth.
    let mut under = vec![lock.id];
    let mut at = 0;
    while at < under.len() {
        let parent = under[at];
        under.extend(nodes.iter().filter(|node| node.parent == parent).map(|node| node.id));
        at += 1;
    }
    out.screen = under[1..].to_vec();
    for node in nodes.iter().filter(|node| under.contains(&node.id)) {
        if node.class == "buffer"
            && let Some(label) = prop(node, "label")
        {
            out.texts.extend(label.value_text.lines().map(str::to_owned));
        }
        if node.class == "canvas"
            && let Some(content) = prop(node, "content")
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
