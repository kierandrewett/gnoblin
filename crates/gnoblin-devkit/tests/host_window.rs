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
//! - the session shows nothing new: the window asks the host for no frames and its key reader sleeps, on a 144 Hz output,
//!   so an idle devkit costs the desktop next to nothing;
//! - a GTK 4 window in the session is dragged by its header bar through the devkit's window: the devkit shows the
//!   `grabbing` cursor the session draws while the drag runs, and an arrow after the release.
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
        Self::launch(true, false)
    }

    /// A devkit whose session draws nothing: its client draws once. `debug_wayland` has the devkit's Wayland library
    /// print every request it sends to `devkit.log` (`WAYLAND_DEBUG=client`).
    fn start_idle() -> Self {
        Self::launch(false, true)
    }

    fn launch(animated: bool, debug_wayland: bool) -> Self {
        let home = tempfile::Builder::new()
            .prefix("gnoblin-devkit-host-")
            .tempdir()
            .expect("a home");
        let root = home.path();
        let config = root.join("config.kdl");
        std::fs::write(&config, "").expect("an empty config.kdl");
        let log = root.join("devkit.log");
        let output = std::fs::File::create(&log).expect("the devkit's log");
        let mut command = Command::new(env!("CARGO_BIN_EXE_gnoblin-devkit"));
        if debug_wayland {
            command.env("WAYLAND_DEBUG", "client");
        }
        let child = command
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
        let socket = directory.join(gnoblin_devkit::launch::WAYLAND_SOCKET_NAME);
        let client = if animated {
            TestClient::start_animated(&socket, "host-window")
        } else {
            TestClient::start(&socket, "host-window")
        };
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

    /// Fails unless the devkit is still running, has logged no panic, and the client draws: `when` says what the devkit
    /// was put through.
    fn stays_up(&mut self, when: &str) {
        let drawn = self.drawn();
        let log = self.log();
        if let Some(status) = self.child.try_wait().expect("the devkit's state") {
            panic!("the devkit ended {when} ({status})\n{log}");
        }
        assert!(!log.contains("panicked"), "the devkit panicked {when}\n{log}");
        assert!(
            drawn >= DRAWING,
            "the client drew {drawn} frames in {WATCH:?} {when}\n{log}"
        );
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

// ---- the pointer of a client's drag ---------------------------------------------------------------------------------

/// The session's cursor theme in the drag test: each cursor a solid square of its own colour, `CURSOR_EDGE` pixels on a
/// side, so a picture of the host's screen shows which one the devkit's window shows.
const CURSORS: [(&str, u32); 3] = [("default", 0x10_e0_20), ("grabbing", 0xe0_10_d0), ("text", 0x20_40_f0)];

/// The edge of each cursor's square, in pixels, at the session's default cursor size.
const CURSOR_EDGE: u32 = 24;

/// Writes `name` of the theme `drag-test` under `icons`: an Xcursor file of one opaque square of `colour`.
fn install_cursor(icons: &std::path::Path, name: &str, colour: u32) {
    const IMAGE: u32 = 0xfffd_0002;
    let directory = icons.join("drag-test").join("cursors");
    std::fs::create_dir_all(&directory).expect("the theme's directory");
    let mut bytes = b"Xcur".to_vec();
    // The file header and its one table entry, then the image's header, size, hotspot and delay.
    let header = [
        16,
        0x0001_0000,
        1,
        IMAGE,
        CURSOR_EDGE,
        28,
        36,
        IMAGE,
        CURSOR_EDGE,
        1,
        CURSOR_EDGE,
        CURSOR_EDGE,
        0,
        0,
        0,
    ];
    for value in header {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    for _ in 0..CURSOR_EDGE * CURSOR_EDGE {
        bytes.extend_from_slice(&(0xff00_0000_u32 | colour).to_le_bytes());
    }
    std::fs::write(directory.join(name), bytes).expect("the cursor file");
}

/// The theme's cursor the host's screen shows whole, through the devkit's window, from a capture with the host's own
/// cursor drawn (`grim -c`), or `None` for none of them.
fn cursor_shown() -> Option<&'static str> {
    let capture = Command::new("grim")
        .args(["-c", "-t", "ppm", "-"])
        .env("WAYLAND_DISPLAY", host_socket())
        .output()
        .expect("grim runs: install it beside sway");
    assert!(
        capture.status.success(),
        "grim failed: {}",
        String::from_utf8_lossy(&capture.stderr)
    );
    // A binary PPM: "P6", the width, the height and the largest value, each followed by one whitespace byte, then RGB.
    let data = capture.stdout;
    let mut at = 0;
    for _ in 0..4 {
        while data[at].is_ascii_whitespace() {
            at += 1;
        }
        while !data[at].is_ascii_whitespace() {
            at += 1;
        }
    }
    let mut counts = [0_u32; CURSORS.len()];
    for pixel in data[at + 1..].as_chunks::<3>().0 {
        let colour = (u32::from(pixel[0]) << 16) | (u32::from(pixel[1]) << 8) | u32::from(pixel[2]);
        if let Some(index) = CURSORS.iter().position(|(_, theirs)| *theirs == colour) {
            counts[index] += 1;
        }
    }
    CURSORS
        .iter()
        .zip(counts)
        .find(|(_, count)| *count == CURSOR_EDGE * CURSOR_EDGE)
        .map(|((name, _), _)| *name)
}

/// The GTK 4 demo in the devkit's session draws its own header bar and asks the session to move its window when that is
/// dragged. Dragged through the devkit's window, the devkit shows the theme's `grabbing` cursor the session draws for
/// the drag, and an arrow again once the button is released.
#[test]
#[ignore = "needs a running Sway: scripts/real-host-conformance.sh sway"]
fn a_window_a_client_moves_shows_the_grabbing_cursor_in_the_devkit_window() {
    if Command::new("gtk4-demo").arg("--help").output().is_err() {
        eprintln!("skipping: gtk4-demo is not on PATH (install gtk-4-examples)");
        return;
    }
    let home = tempfile::Builder::new()
        .prefix("gnoblin-devkit-drag-")
        .tempdir()
        .expect("a home");
    let root = home.path();
    for (name, colour) in CURSORS {
        install_cursor(&root.join(".icons"), name, colour);
    }
    let config = root.join("config.kdl");
    std::fs::write(
        &config,
        "cursor {\n    theme \"drag-test\"\n}\nwindow-management {\n    check-alive-timeout 0\n}\n",
    )
    .expect("config.kdl");
    let log = root.join("devkit.log");
    let output = std::fs::File::create(&log).expect("the devkit's log");
    let log_text = || std::fs::read_to_string(&log).unwrap_or_default();
    let mut child = Command::new(env!("CARGO_BIN_EXE_gnoblin-devkit"))
        .arg("--gnoblin")
        .arg(prefix().join("bin/gnoblin"))
        .args(["--renderer", "software", "--size", "1000x700", "--config"])
        .arg(&config)
        .env("WAYLAND_DISPLAY", host_socket())
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("LD_LIBRARY_PATH", "")
        .env("GNOBLIN_LOG", "info")
        .stdin(Stdio::null())
        .stdout(output.try_clone().expect("the log twice"))
        .stderr(output)
        .spawn()
        .expect("gnoblin-devkit starts");
    let directory = runtime_dir().join(format!("gnoblin-devkit-{}-0", child.id()));
    let deadline = Instant::now() + PATIENCE;
    while !directory.join("ipc.sock").exists() {
        assert!(Instant::now() < deadline, "the session never served\n{}", log_text());
        std::thread::sleep(POLL);
    }
    let mut link = DevkitLink::connect(&directory.join("ipc.sock"), config)
        .unwrap_or_else(|error| panic!("the test connects to the session: {error}\n{}", log_text()));
    let output = link
        .wait_for("the first output", PATIENCE, |link| link.outputs().into_iter().next())
        .unwrap_or_else(|error| panic!("{error}\n{}", log_text()));
    // The system's data directories: GTK reads its schemas and icons there.
    let mut demo = Command::new("gtk4-demo")
        .env(
            "WAYLAND_DISPLAY",
            directory.join(gnoblin_devkit::launch::WAYLAND_SOCKET_NAME),
        )
        .env_remove("DISPLAY")
        .env("XDG_DATA_DIRS", "/usr/local/share:/usr/share")
        .env("GDK_BACKEND", "wayland")
        .env("GSK_RENDERER", "cairo")
        .env("GTK_A11Y", "none")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("gtk4-demo starts");
    let demo_window = |link: &mut DevkitLink, what: &str, mut held: Box<dyn FnMut(&DevkitWindow) -> bool>| {
        link.wait_for(what, PATIENCE, |link| {
            link.windows()
                .into_iter()
                .find(|window| window.app_id == "gtk4-demo" && window.width > 0 && held(window))
        })
        .unwrap_or_else(|error| panic!("{error}\n{}", log_text()))
    };
    let before = demo_window(&mut link, "the demo's window", Box::new(|_| true));
    let until_window = |what: &str, placed: &dyn Fn((i64, i64, i64, i64)) -> bool| {
        let deadline = Instant::now() + PATIENCE;
        loop {
            match host_window() {
                Some(rect) if placed(rect) => return rect,
                shown => assert!(Instant::now() < deadline, "{what}: {shown:?}\n{}", log_text()),
            }
            std::thread::sleep(POLL);
        }
    };
    until_window("the devkit's window on the host", &|_| true);
    swaymsg(&[&format!("[app_id=\"{APP_ID}\"] floating enable, move position 0 0")]);
    let (x, y, _, _) = until_window("the devkit's window at the left edge", &|rect| rect.0 == 0);
    let mut pointer = HostPointer::connect();
    // The middle of the header bar, through the devkit's window.
    let at = (
        x + BORDER + before.x - output.x + i64::from(before.width / 2),
        y + TITLE_BAR + before.y - output.y + 20,
    );
    let until_shown = |what: &str, wanted: &dyn Fn(Option<&str>) -> bool| {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let shown = cursor_shown();
            if wanted(shown) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{what}: the devkit's window shows {shown:?}\n{}",
                log_text()
            );
            std::thread::sleep(POLL);
        }
    };
    pointer.move_to(at.0 - 30, at.1);
    pointer.move_to(at.0, at.1);
    until_shown("the arrow over the header bar", &|shown| shown == Some("default"));
    pointer.button(true);
    for step in 1..=6 {
        pointer.move_to(at.0 + step * 10, at.1 + step * 6);
        demo_window(
            &mut link,
            &format!("the window follows step {step}"),
            Box::new(move |window| {
                (window.x - before.x - step * 10).abs() <= 1 && (window.y - before.y - step * 6).abs() <= 1
            }),
        );
        until_shown(&format!("the grabbing cursor at step {step}"), &|shown| {
            shown == Some("grabbing")
        });
    }
    pointer.button(false);
    until_shown("an arrow after the release", &|shown| shown == Some("default"));
    let _ = demo.kill();
    let _ = demo.wait();
    if let Some(pid) = i32::try_from(child.id()).ok().and_then(rustix::process::Pid::from_raw) {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
    }
    let _ = child.wait();
}

/// The names of the host's outputs.
fn output_names() -> Vec<String> {
    let outputs = swaymsg(&["-t", "get_outputs", "-r"]);
    outputs
        .lines()
        .filter_map(|line| line.trim().strip_prefix("\"name\": \""))
        .filter_map(|rest| rest.split('"').next())
        .map(str::to_owned)
        .collect()
}

/// The window asks its monitor on every frame (where it is and how large), and the monitors are the window stack's own:
/// a window stack told it entered an output it never made panics on the next frame. A second monitor comes here, takes
/// the window and goes away again while the window is on it. The devkit must keep running and drawing, and log no panic.
#[test]
#[ignore = "needs a running Sway: scripts/real-host-conformance.sh sway"]
fn the_window_survives_the_monitors_it_is_on_coming_and_going() {
    let mut devkit = Devkit::start();
    devkit.client_window();
    devkit.stays_up("while it is shown on the host's monitor");

    let before = output_names();
    swaymsg(&["create_output"]);
    let second = output_names()
        .into_iter()
        .find(|name| !before.contains(name))
        .expect("the host made a second output");
    swaymsg(&[&format!("[app_id=\"{APP_ID}\"] move to output {second}")]);
    devkit.stays_up(&format!("on the second monitor {second}"));

    swaymsg(&["output", &second, "unplug"]);
    // The workspace the window was on goes to the first monitor, which keeps showing its own: bring the window's up.
    swaymsg(&[&format!("[app_id=\"{APP_ID}\"] focus")]);
    devkit.until("the window back on the first monitor", host_window);
    devkit.stays_up("after the monitor it was on went away");
}

/// The sum of the context switches of the threads of process `pid` named `name`, voluntary and involuntary.
fn switches_of(pid: u32, name: &str) -> u64 {
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return 0;
    };
    tasks
        .flatten()
        .filter(|task| std::fs::read_to_string(task.path().join("comm")).is_ok_and(|comm| comm.trim_end() == name))
        .filter_map(|task| std::fs::read_to_string(task.path().join("status")).ok())
        .flat_map(|status| {
            status
                .lines()
                .filter(|line| line.contains("ctxt_switches:"))
                .filter_map(|line| line.split_whitespace().last()?.parse::<u64>().ok())
                .collect::<Vec<_>>()
        })
        .sum()
}

/// How many times the devkit's Wayland library sent `request` of an object of `interface`, in the lines of `log` from
/// byte `from` on (`WAYLAND_DEBUG=client` prints ` -> wl_surface#27.frame(new id wl_callback#35)`).
fn requests_sent(log: &str, from: usize, interface: &str, request: &str) -> usize {
    let prefix = format!(" -> {interface}#");
    let suffix = format!(".{request}(");
    log.get(from..)
        .unwrap_or_default()
        .lines()
        .filter(|line| line.contains(&prefix) && line.contains(&suffix))
        .count()
}

/// Puts the host's output back on the mode it had when the guard was made.
struct OutputMode(String);

impl OutputMode {
    /// Sets every output to `width`x`height` at 144 Hz, the refresh of a gaming monitor, which is where a window that
    /// asked the host for a frame at every refresh costs the most.
    fn fast(width: u32, height: u32) -> Self {
        let outputs = swaymsg(&["-t", "get_outputs", "-r"]);
        let mode = outputs.find("\"current_mode\"").map(|at| &outputs[at..]);
        let number = |key: &str| mode.and_then(|mode| numbers_in(mode, key));
        let before = match (number("\"width\":"), number("\"height\":"), number("\"refresh\":")) {
            (Some(width), Some(height), Some(refresh)) => {
                format!("{width}x{height}@{}.{:03}Hz", refresh / 1000, refresh % 1000)
            }
            _ => format!("{width}x{height}@60Hz"),
        };
        swaymsg(&["output", "*", "mode", &format!("{width}x{height}@144Hz")]);
        Self(before)
    }
}

impl Drop for OutputMode {
    fn drop(&mut self) {
        swaymsg(&["output", "*", "mode", &self.0]);
    }
}

/// The integer after the first `key` in `text`.
fn numbers_in(text: &str, key: &str) -> Option<i64> {
    let after = &text[text.find(key)? + key.len()..];
    let digits: String = after
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    digits.parse().ok()
}

/// The longest an idle session may keep the host busy, over [`IDLE_WATCH`] on a 144 Hz output: frames the window asks the
/// host for (`wl_surface.frame`), presentation feedbacks it asks for (`wp_presentation.feedback`), and wakes of its key
/// reader thread. An idle window repaints about once a second (the stats overlay's clock) and the session shows a frame
/// now and then; a window that asked for a frame at every refresh would ask for hundreds, and a reader that polled while
/// it waited for the host's answer would wake hundreds of times. The numbers measured in a headless Sway, 6 s, are a few
/// requests and a few wakes.
const IDLE_WATCH: Duration = Duration::from_secs(6);
const IDLE_MAX_FRAMES: usize = 24;
const IDLE_MAX_FEEDBACKS: usize = 12;
const IDLE_MAX_READER_WAKES: u64 = 30;

#[test]
#[ignore = "needs a running Sway: scripts/real-host-conformance.sh sway"]
fn an_idle_session_asks_the_host_for_next_to_no_frames() {
    let (width, height) = layout_size();
    let _fast = OutputMode::fast(width, height);
    let mut devkit = Devkit::start_idle();
    devkit.client_window();
    // The window and the session settle: first frames, the first feedback, the monitor's refresh stated to the session.
    std::thread::sleep(Duration::from_secs(4));
    let log_from = devkit.log().len();
    let wakes_before = switches_of(devkit.child.id(), "devkit-keys");
    std::thread::sleep(IDLE_WATCH);
    let wakes = switches_of(devkit.child.id(), "devkit-keys") - wakes_before;
    let log = devkit.log();
    let frames = requests_sent(&log, log_from, "wl_surface", "frame");
    let feedbacks = requests_sent(&log, log_from, "wp_presentation", "feedback");
    assert!(
        frames <= IDLE_MAX_FRAMES,
        "an idle devkit asked the host for {frames} frames in {IDLE_WATCH:?} on a 144 Hz output\n{log}"
    );
    assert!(
        feedbacks <= IDLE_MAX_FEEDBACKS,
        "an idle devkit asked the host for {feedbacks} presentation feedbacks in {IDLE_WATCH:?}\n{log}"
    );
    assert!(
        wakes <= IDLE_MAX_READER_WAKES,
        "the key reader woke {wakes} times in {IDLE_WATCH:?} of an idle session"
    );
    if let Some(status) = devkit.child.try_wait().expect("the devkit's state") {
        panic!("the devkit ended while it idled ({status})\n{log}");
    }
    assert!(!log.contains("panicked"), "the devkit panicked while it idled\n{log}");
}
