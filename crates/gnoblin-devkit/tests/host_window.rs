//! The devkit's window in a real host compositor (Sway), resized and hidden the way a desktop does it.
//!
//! `tests/devkit.rs` drives the devkit's library with no window. What only the window can get wrong is here: the window
//! is the session's display, and the session draws its next frame only once the window answered the one before, so a
//! window that stops answering stops the whole session (its clients and its input with it). A desktop holds a window's
//! paints back by sending it no frame callbacks: while it does not show the window, and after an interactive resize
//! while its callback is outstanding. The scenarios:
//!
//! - the host resizes the window, several times to sizes no preset has: each time the output follows the window, an
//!   animating client in the session keeps drawing, and a click on the window reaches the client;
//! - the host moves the window to a workspace it does not show, so it sends the window no frame callbacks: the client
//!   keeps drawing (slower), and once the window is shown again a click reaches it.
//!
//! It needs a running Sway, so every test is ignored until `scripts/real-host-conformance.sh sway` starts one: the host is
//! `GNOBLIN_HOST_SOCKET` (a socket name in `XDG_RUNTIME_DIR`), its command socket `SWAYSOCK`. The pointer is a virtual
//! pointer (`zwlr_virtual_pointer_v1`), since a headless Sway has no input device. The session draws in software and the
//! window takes its frames in memory, which is what a headless host can show.

mod support;

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use gnoblin_devkit::link::{DevkitLink, DevkitOutput, DevkitWindow};
use support::{CLIENT_SIZE, Seen, TestClient, prefix};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols_wlr::virtual_pointer::v1::client::{zwlr_virtual_pointer_manager_v1, zwlr_virtual_pointer_v1};

/// How long a test waits for a state before it fails. A passing run never waits this long.
const PATIENCE: Duration = Duration::from_secs(60);

/// How often a wait looks again.
const POLL: Duration = Duration::from_millis(50);

/// How long the client's drawing is watched for.
const WATCH: Duration = Duration::from_secs(3);

/// The frames the client must draw in [`WATCH`] for the session to count as drawing. A window the host does not show
/// answers frames at eframe's pace for such a window, about four a second.
const DRAWING: u64 = 4;

/// The evdev code of the left button.
const BTN_LEFT: u32 = 0x110;

/// The application id of the devkit's windows.
const APP_ID: &str = "org.gnoblin.Session";

/// The window's frame round the picture, in host pixels at scale one: the title bar above it and the border on the
/// other sides (`TITLE_BAR` and `BORDER` in `src/app.rs`).
const TITLE_BAR: i64 = 32;
const BORDER: i64 = 4;

/// The host's socket, or a failed test that says how to start one.
fn host_socket() -> PathBuf {
    let named = std::env::var("GNOBLIN_HOST_SOCKET")
        .expect("GNOBLIN_HOST_SOCKET names the host: run scripts/real-host-conformance.sh sway");
    let path = PathBuf::from(&named);
    if path.is_absolute() {
        path
    } else {
        runtime_dir().join(named)
    }
}

fn runtime_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").expect("XDG_RUNTIME_DIR"))
}

/// Runs a Sway command and returns what it printed.
fn swaymsg(arguments: &[&str]) -> String {
    assert!(
        std::env::var_os("SWAYSOCK").is_some(),
        "SWAYSOCK names the host's command socket: run scripts/real-host-conformance.sh sway"
    );
    let output = Command::new("swaymsg").args(arguments).output().expect("swaymsg runs");
    assert!(
        output.status.success(),
        "swaymsg {arguments:?} failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// The devkit window's surface in the host's layout, `(x, y, width, height)`, while Sway shows it.
fn host_window() -> Option<(i64, i64, i64, i64)> {
    let tree = swaymsg(&["-t", "get_tree", "-r"]);
    // The node is found by its app id; its `rect` is where Sway put it and `window_rect` the surface inside that.
    let start = tree.find(&format!("\"app_id\": \"{APP_ID}\""))?;
    let node = node_around(&tree, start)?;
    if node.contains("\"visible\": false") {
        return None;
    }
    let rect = numbers_after(node, "\"rect\":")?;
    let surface = numbers_after(node, "\"window_rect\":")?;
    Some((rect[0] + surface[0], rect[1] + surface[1], surface[2], surface[3]))
}

/// The JSON object of the tree that holds `at`: from the `{` that opens it to the `}` that closes it.
fn node_around(tree: &str, at: usize) -> Option<&str> {
    let bytes = tree.as_bytes();
    let mut depth = 0i32;
    let mut open = None;
    for index in (0..at).rev() {
        match bytes[index] {
            b'}' => depth += 1,
            b'{' if depth == 0 => {
                open = Some(index);
                break;
            }
            b'{' => depth -= 1,
            _ => {}
        }
    }
    let open = open?;
    let mut depth = 0i32;
    for (index, byte) in bytes.iter().enumerate().skip(open) {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return tree.get(open..=index);
                }
            }
            _ => {}
        }
    }
    None
}

/// The `x`, `y`, `width` and `height` of the rectangle that follows `key` in `node`.
fn numbers_after(node: &str, key: &str) -> Option<[i64; 4]> {
    let rest = &node[node.find(key)? + key.len()..];
    let object = &rest[..rest.find('}')?];
    let mut found = [0i64; 4];
    for (slot, name) in found.iter_mut().zip(["\"x\":", "\"y\":", "\"width\":", "\"height\":"]) {
        let after = &object[object.find(name)? + name.len()..];
        let digits: String = after
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '-')
            .collect();
        *slot = digits.parse().ok()?;
    }
    Some(found)
}

/// The size of the host's layout, which the virtual pointer's absolute motion is relative to.
fn layout_size() -> (u32, u32) {
    let outputs = swaymsg(&["-t", "get_outputs", "-r"]);
    let rect = numbers_after(&outputs, "\"rect\":").expect("the host has an output");
    let side = |value: i64| u32::try_from(value).expect("a positive size");
    (side(rect[0] + rect[2]), side(rect[1] + rect[3]))
}

// ---- the virtual pointer -------------------------------------------------------------------------------------------

/// A pointer of the host's seat, moved and pressed from the test.
struct HostPointer {
    connection: Connection,
    queue: EventQueue<PointerState>,
    state: PointerState,
    pointer: zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
    started: Instant,
}

#[derive(Default)]
struct PointerState {
    manager: Option<zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1>,
    seat: Option<wl_seat::WlSeat>,
}

impl HostPointer {
    fn connect() -> Self {
        let stream = std::os::unix::net::UnixStream::connect(host_socket()).expect("the host's Wayland socket");
        let connection = Connection::from_socket(stream).expect("a Wayland connection to the host");
        let mut queue = connection.new_event_queue();
        let handle = queue.handle();
        connection.display().get_registry(&handle, ());
        let mut state = PointerState::default();
        queue.roundtrip(&mut state).expect("the host's registry");
        let manager = state
            .manager
            .as_ref()
            .expect("the host offers zwlr_virtual_pointer_manager_v1");
        let pointer = manager.create_virtual_pointer(state.seat.as_ref(), &handle, ());
        queue.roundtrip(&mut state).expect("the virtual pointer");
        Self {
            connection,
            queue,
            state,
            pointer,
            started: Instant::now(),
        }
    }

    fn time(&self) -> u32 {
        u32::try_from(self.started.elapsed().as_millis()).unwrap_or(u32::MAX)
    }

    fn flush(&mut self) {
        self.pointer.frame();
        self.connection.flush().expect("the host takes the pointer's events");
        self.queue.roundtrip(&mut self.state).expect("the host answers");
    }

    /// Moves the pointer to `(x, y)` in the host's layout.
    fn move_to(&mut self, x: i64, y: i64) {
        let (width, height) = layout_size();
        let coordinate = |value: i64| u32::try_from(value).expect("a point on the layout");
        self.pointer
            .motion_absolute(self.time(), coordinate(x), coordinate(y), width, height);
        self.flush();
    }

    fn button(&mut self, pressed: bool) {
        let state = if pressed {
            wayland_client::protocol::wl_pointer::ButtonState::Pressed
        } else {
            wayland_client::protocol::wl_pointer::ButtonState::Released
        };
        self.pointer.button(self.time(), BTN_LEFT, state);
        self.flush();
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for PointerState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "zwlr_virtual_pointer_manager_v1" => {
                    state.manager = Some(registry.bind(name, version.min(1), handle, ()));
                }
                "wl_seat" if state.seat.is_none() => state.seat = Some(registry.bind(name, 1, handle, ())),
                _ => {}
            }
        }
    }
}

/// The objects whose events the pointer does not read.
macro_rules! ignore_events {
    ($($interface:ty),*) => {
        $(
            impl Dispatch<$interface, ()> for PointerState {
                fn event(
                    _: &mut Self,
                    _: &$interface,
                    _: <$interface as wayland_client::Proxy>::Event,
                    _: &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                }
            }
        )*
    };
}

ignore_events!(
    wl_seat::WlSeat,
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1
);

// ---- the devkit ----------------------------------------------------------------------------------------------------

/// The `gnoblin-devkit` binary in the host, its session, and an animating client in the session.
struct Devkit {
    child: Child,
    link: DevkitLink,
    client: TestClient,
    log: PathBuf,
    _home: tempfile::TempDir,
}

impl Devkit {
    fn start() -> Self {
        let home = tempfile::Builder::new()
            .prefix("gnoblin-devkit-host-")
            .tempdir()
            .expect("a home");
        let root = home.path();
        let config = root.join("config.kdl");
        std::fs::write(&config, "").expect("an empty config.kdl");
        let log = root.join("devkit.log");
        let output = std::fs::File::create(&log).expect("the devkit's log");
        let child = Command::new(env!("CARGO_BIN_EXE_gnoblin-devkit"))
            .arg("--gnoblin")
            .arg(prefix().join("bin/gnoblin"))
            .args(["--renderer", "software", "--size", "640x400", "--config"])
            .arg(&config)
            .env("WAYLAND_DISPLAY", host_socket())
            .env("HOME", root)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            // As in `tests/devkit.rs`: the target directory on `LD_LIBRARY_PATH` would hide the prefix's libraries.
            .env("LD_LIBRARY_PATH", "")
            .env("GNOBLIN_LOG", "info")
            .stdin(Stdio::null())
            .stdout(output.try_clone().expect("the log twice"))
            .stderr(output)
            .spawn()
            .expect("gnoblin-devkit starts");
        let directory = runtime_dir().join(format!("gnoblin-devkit-{}-0", child.id()));
        let log_text = || std::fs::read_to_string(&log).unwrap_or_default();
        let deadline = Instant::now() + PATIENCE;
        while !directory.join("ipc.sock").exists() {
            assert!(Instant::now() < deadline, "the session never served\n{}", log_text());
            std::thread::sleep(POLL);
        }
        let mut link = DevkitLink::connect(&directory.join("ipc.sock"), config)
            .unwrap_or_else(|error| panic!("the test connects to the session: {error}\n{}", log_text()));
        link.wait_for("the first output", PATIENCE, |link| link.outputs().into_iter().next())
            .unwrap_or_else(|error| panic!("{error}\n{}", log_text()));
        let client = TestClient::start_animated(
            &directory.join(gnoblin_devkit::launch::WAYLAND_SOCKET_NAME),
            "host-window",
        );
        let devkit = Self {
            child,
            link,
            client,
            log,
            _home: home,
        };
        devkit.until("the devkit's window on the host", host_window);
        // Floating, so the host gives it the size a test asks for.
        swaymsg(&[&format!("[app_id=\"{APP_ID}\"] floating enable, move position 40 40")]);
        devkit
    }

    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// Polls `probe` until it answers.
    fn until<T>(&self, what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(found) = probe() {
                return found;
            }
            assert!(Instant::now() < deadline, "{what} never came\n{}", self.log());
            std::thread::sleep(POLL);
        }
    }

    fn output(&mut self) -> DevkitOutput {
        let log = self.log();
        self.link
            .wait_for("the output", PATIENCE, |link| link.outputs().into_iter().next())
            .unwrap_or_else(|error| panic!("{error}\n{log}"))
    }

    fn client_window(&mut self) -> DevkitWindow {
        let log = self.log();
        self.link
            .wait_for("the client's window", PATIENCE, |link| {
                link.windows()
                    .into_iter()
                    .find(|window| window.title == "host-window" && window.width > 0)
            })
            .unwrap_or_else(|error| panic!("{error}\n{log}"))
    }

    /// Waits until the output has another size than `before` and is the size of the picture in the host's window.
    fn output_following_the_window(&mut self, before: &DevkitOutput) -> DevkitOutput {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let output = self.output();
            if let Some((_, _, width, height)) = host_window() {
                let picture = (width - 2 * BORDER, height - TITLE_BAR - BORDER);
                let size = (i64::from(output.width), i64::from(output.height));
                if size == picture && (output.width, output.height) != (before.width, before.height) {
                    return output;
                }
                assert!(
                    Instant::now() < deadline,
                    "the output stayed {size:?}, the window's picture is {picture:?}\n{}",
                    self.log()
                );
            }
            std::thread::sleep(POLL);
        }
    }

    /// The frames the client drew in [`WATCH`].
    fn drawn(&self) -> u64 {
        let before = self.client.frames();
        std::thread::sleep(WATCH);
        self.client.frames() - before
    }

    /// Clicks the middle of the client's window through the devkit's window, and waits until the client saw it.
    fn click_reaches_the_client(&mut self, pointer: &mut HostPointer, when: &str) {
        let (x, y, _, _) = self.until("the devkit's window shown", host_window);
        let output = self.output();
        let window = self.client_window();
        let target = (
            x + BORDER + window.x - output.x + i64::from(CLIENT_SIZE.0 / 2),
            y + TITLE_BAR + window.y - output.y + i64::from(CLIENT_SIZE.1 / 2),
        );
        let presses = || {
            self.client
                .seen()
                .iter()
                .filter(|event| **event == Seen::Button(BTN_LEFT, true))
                .count()
        };
        let before = presses();
        pointer.move_to(target.0 - 3, target.1);
        pointer.move_to(target.0, target.1);
        pointer.button(true);
        pointer.button(false);
        let deadline = Instant::now() + PATIENCE;
        while presses() == before {
            assert!(
                Instant::now() < deadline,
                "{when}: a click on the window at {target:?} never reached the client: {:?}\n{}",
                self.client.seen(),
                self.log()
            );
            std::thread::sleep(POLL);
        }
    }
}

impl Drop for Devkit {
    fn drop(&mut self) {
        // TERM stops the devkit's session (`launch::stop_sessions_on_signals`).
        if let Some(pid) = i32::try_from(self.child.id())
            .ok()
            .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
        let _ = self.child.wait();
    }
}

#[test]
#[ignore = "needs a running Sway: scripts/real-host-conformance.sh sway"]
fn a_resized_window_keeps_the_session_drawing_and_its_input_flowing() {
    let mut pointer = HostPointer::connect();
    let mut devkit = Devkit::start();
    devkit.client_window();
    assert!(
        devkit.drawn() >= DRAWING,
        "the client draws before any resize\n{}",
        devkit.log()
    );
    devkit.click_reaches_the_client(&mut pointer, "before any resize");

    // Sizes no preset has, wider and narrower in turn, as dragging an edge back and forth gives.
    let mut last = devkit.output();
    for (width, height) in [(752, 500), (690, 470), (811, 548), (723, 489)] {
        swaymsg(&[&format!("[app_id=\"{APP_ID}\"] resize set {width} {height}")]);
        let output = devkit.output_following_the_window(&last);
        let drawn = devkit.drawn();
        assert!(
            drawn >= DRAWING,
            "after the resize to {width}x{height} the client drew {drawn} frames in {WATCH:?}\n{}",
            devkit.log()
        );
        devkit.click_reaches_the_client(&mut pointer, &format!("after the resize to {width}x{height}"));
        last = output;
    }
}

#[test]
#[ignore = "needs a running Sway: scripts/real-host-conformance.sh sway"]
fn a_window_the_host_does_not_show_keeps_the_session_drawing() {
    let mut pointer = HostPointer::connect();
    let mut devkit = Devkit::start();
    devkit.client_window();
    assert!(
        devkit.drawn() >= DRAWING,
        "the client draws while the window is shown\n{}",
        devkit.log()
    );

    // On a workspace Sway does not show, the window gets no frame callbacks, so eframe runs no egui pass for it.
    swaymsg(&[&format!("[app_id=\"{APP_ID}\"] move to workspace devkit-hidden")]);
    devkit.until("the window hidden", || host_window().is_none().then_some(()));
    let drawn = devkit.drawn();
    assert!(
        drawn >= DRAWING,
        "while the host does not show the window the client drew {drawn} frames in {WATCH:?}: the session waits on \
         a window that does not paint\n{}",
        devkit.log()
    );

    swaymsg(&["workspace devkit-hidden"]);
    assert!(
        devkit.drawn() >= DRAWING,
        "the client draws once the window is shown again\n{}",
        devkit.log()
    );
    devkit.click_reaches_the_client(&mut pointer, "once the window is shown again");
}
