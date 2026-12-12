//! The session wlcs runs against, and the devices it injects input through.
//!
//! One [`ConformanceSession`] is one compositor: the shipped `gnoblin` binary, started as the compositor role on the headless
//! backend in a private home, with a `config.kdl` this module writes. That file is the only thing that chooses what runs: the
//! bundled plugins `pointer-drags` and `window-state`, which give the session its window management (placing and focusing
//! windows, and the drags a client's move and resize requests start), and the harness's own plugin (`plugin/`), which places
//! windows where a test asks and tells the harness when the plugins have answered. Every other bundled plugin is off. wlcs
//! creates one session per test and drives it only through the calls here, so nothing touches a shared socket or the user's
//! session.
//!
//! Input takes the path a remote desktop's does: the harness grants itself a remote desktop session over the session's IPC
//! socket, as the portal does once the user agreed, and sends pointer, keyboard and touch input as an EI client on the socket
//! the compositor opens for it. Every input call, and every placement, returns only once the compositor has applied the input
//! and the plugins have answered what it sent them ([`ConformanceSession::settle`]), so a client that asks for a round trip
//! next sees the outcome.
//!
//! The files the session runs are found in the directory [`BUILD_DIR_VARIABLE`] names: `gnoblin` with its staged core
//! (`cargo xtask stage`), the two bundled plugins and the harness's plugin, as Cargo builds them (`scripts/wlcs.sh` builds and
//! names them).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::os::fd::{AsFd, IntoRawFd, RawFd};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use gnoblin_client::Client as IpcClient;
use gnoblin_client::unix::UnixTransport;
use reis::{PendingRequestResult, ei};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};

/// The code `wayland-scanner` writes from the protocol the harness's plugin serves.
#[allow(missing_docs, clippy::all, clippy::pedantic, unreachable_pub)]
mod protocol {
    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocol/wlcs-harness.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("protocol/wlcs-harness.xml");
}

use protocol::wlcs_harness_settled_v1::{self, WlcsHarnessSettledV1};
use protocol::wlcs_harness_v1::WlcsHarnessV1;

/// The variable that names the directory the session's files are in.
pub const BUILD_DIR_VARIABLE: &str = "GNOBLIN_WLCS_BUILD_DIR";

/// The variable that names a directory each session's log is kept in when it stops, for a run whose failures need reading.
pub const LOGS_VARIABLE: &str = "GNOBLIN_WLCS_LOGS";

/// The global the harness's plugin serves.
pub const HARNESS_GLOBAL: &str = "wlcs_harness_v1";

/// The bundled plugins the session runs: the window management of the stock desktop. Every other bundled plugin is off.
const PLUGINS: [&str; 2] = ["pointer-drags", "window-state"];

/// The block name of the harness's plugin in `config.kdl`, and its file as Cargo builds it.
const HARNESS_PLUGIN: (&str, &str) = ("wlcs-harness", "libwlcs_harness.so");

/// The headless backend's one output, and the mode the session gives it. wlcs places some windows so that their popups fall
/// below 768 pixels and probes them with the pointer; real input stays on the outputs, so the output is tall enough to hold
/// them.
const OUTPUT: &str = "HEADLESS-1";
const OUTPUT_MODE: &str = "1280x1024";

/// The Wayland socket the compositor makes in `$XDG_RUNTIME_DIR` (`gnoblin_wayland::DEFAULT_SOCKET_NAME`).
const WAYLAND_SOCKET: &str = "gnoblin-wayland.sock";

/// The IPC socket the session is told to serve, in its runtime directory.
const IPC_SOCKET: &str = "ipc.sock";

/// The remote desktop session the harness grants itself.
const REMOTE_SESSION: &str = "/wlcs";

/// The RemoteDesktop portal's device types the grant covers: keyboard, pointer and touchscreen.
const REMOTE_DEVICES: u32 = 1 | 2 | 4;

/// How long the session may take to serve with its plugins running.
const STARTUP: Duration = Duration::from_secs(30);

/// How long one answer (a settle, an EI sync) may take before the harness gives up on it and lets the test fail.
const ANSWER: Duration = Duration::from_secs(10);

/// How long a stopped compositor has to exit before it is killed.
const EXIT_GRACE: Duration = Duration::from_secs(2);

/// How long a kept log must stay the same size before the compositor is stopped, and the most the harness waits for that.
///
/// The compositor writes its log from a thread of its own and ends at once on SIGTERM, so the lines it had queued would be lost.
const LOG_QUIET: Duration = Duration::from_millis(200);
const LOG_DRAIN: Duration = Duration::from_secs(2);

/// The EI interfaces the harness sends through, each of which some device of the session must have.
const EI_INTERFACES: [&str; 5] = [
    "ei_pointer",
    "ei_pointer_absolute",
    "ei_button",
    "ei_keyboard",
    "ei_touchscreen",
];

/// A running compositor and the connections the harness drives it through.
pub struct ConformanceSession {
    child: Mutex<Option<Child>>,
    socket: PathBuf,
    link: Arc<Mutex<Link>>,
    /// The next touch slot, so two touch devices never share a point.
    next_touch_slot: AtomicU32,
    /// The session's home: its runtime directory, configuration and log. Kept for the session's life.
    home: tempfile::TempDir,
}

/// What the harness holds of the session: its own Wayland connection, for `settle`, and the EI client input goes through.
struct Link {
    wayland: HarnessConnection,
    ei: Ei,
    /// The connection the remote desktop session was granted on. It stays open for the session's life: the grant is its.
    _ipc: IpcClient<UnixTransport>,
}

impl ConformanceSession {
    /// Starts the compositor from the directory [`BUILD_DIR_VARIABLE`] names, as [`ConformanceSession::start_in`].
    ///
    /// # Errors
    ///
    /// The variable is not set, or as [`ConformanceSession::start_in`].
    pub fn start() -> Result<Self, String> {
        let build = std::env::var_os(BUILD_DIR_VARIABLE).ok_or_else(|| {
            format!("{BUILD_DIR_VARIABLE} is not set: it names the directory `gnoblin` and the plugins are in")
        })?;
        Self::start_in(Path::new(&build))
    }

    /// Starts the compositor in `build` (the directory `gnoblin`, its staged core and the plugins are in) and returns once it
    /// serves and its plugins run, as [`ConformanceSession::start_with`] with the harness's plugin in `build` too.
    ///
    /// # Errors
    ///
    /// As [`ConformanceSession::start_with`].
    pub fn start_in(build: &Path) -> Result<Self, String> {
        Self::start_with(build, &build.join(HARNESS_PLUGIN.1))
    }

    /// Starts the compositor in `build` (the directory `gnoblin`, its staged core and the bundled plugins are in), with the
    /// harness's plugin at `harness_plugin`, and returns once it serves and its plugins run.
    ///
    /// # Errors
    ///
    /// The reason the session did not start: a file missing, no home, the compositor not starting or not serving in time
    /// (with the end of its log), or the remote desktop session refused.
    pub fn start_with(build: &Path, harness_plugin: &Path) -> Result<Self, String> {
        let binary = build.join("gnoblin");
        let mut blocks = Vec::new();
        for name in PLUGINS {
            blocks.push((name, build.join(format!("lib{}.so", name.replace('-', "_")))));
        }
        blocks.push((HARNESS_PLUGIN.0, harness_plugin.to_path_buf()));
        for path in std::iter::once(&binary).chain(blocks.iter().map(|(_, path)| path)) {
            if !path.is_file() {
                return Err(format!(
                    "{} is missing: `cargo xtask stage` stages the core and the bundled plugins, and `cargo build -p \
                     gnoblin-bin -p gnoblin-wlcs-plugin` builds the binary and the harness's plugin (scripts/wlcs.sh does both)",
                    path.display()
                ));
            }
        }
        let home = home()?;
        fs::write(home.path().join("config/gnoblin/config.kdl"), config(&blocks))
            .map_err(|error| format!("config.kdl cannot be written: {error}"))?;
        let mut child = spawn(&binary, home.path())?;
        let socket = home.path().join(WAYLAND_SOCKET);
        let started = Self::connect(&mut child, home.path(), &socket);
        let link = match started {
            Ok(link) => link,
            Err(why) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{why}\n{}", log_tail(home.path())));
            }
        };
        let session = Self {
            child: Mutex::new(Some(child)),
            socket,
            link: Arc::new(Mutex::new(link)),
            next_touch_slot: AtomicU32::new(0),
            home,
        };
        // The plugins answer the outputs and the seat the compositor showed them first.
        session.settle();
        Ok(session)
    }

    /// Waits until the compositor serves the harness's global, then grants the remote desktop session and sets up its EI client.
    fn connect(child: &mut Child, home: &Path, socket: &Path) -> Result<Link, String> {
        let deadline = Instant::now() + STARTUP;
        let wayland = loop {
            if let Ok(Some(status)) = child.try_wait() {
                return Err(format!("gnoblin ended ({status}) before it served"));
            }
            if let Some(connection) = HarnessConnection::connect(socket) {
                break connection;
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "gnoblin did not serve {HARNESS_GLOBAL} within {}s",
                    STARTUP.as_secs()
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let transport = UnixTransport::connect(&home.join(IPC_SOCKET))
            .map_err(|error| format!("the IPC socket does not answer: {error}"))?;
        let (major, minor, patch) = gnoblin_proto::IPC_VERSION;
        let mut ipc = IpcClient::connect(transport, gnoblin_proto::Version::new(major, minor, patch))
            .map_err(|error| format!("the IPC handshake failed: {error:?}"))?;
        ipc.remote_grant(REMOTE_SESSION, REMOTE_DEVICES)
            .map_err(|error| format!("the remote desktop session was not granted: {error:?}"))?;
        let path = ipc
            .remote_connect(REMOTE_SESSION)
            .map_err(|error| format!("the remote desktop session has no socket: {error:?}"))?;
        let ei = Ei::connect(Path::new(&path))?;
        Ok(Link { wayland, ei, _ipc: ipc })
    }

    /// Stops the compositor and waits for it, so nothing of it outlives the test. When [`LOGS_VARIABLE`] names a directory,
    /// the session's log is copied there once the compositor has ended, and the compositor is stopped only once the log stops
    /// growing.
    pub fn stop(&self) {
        let child = self.child.lock().unwrap_or_else(PoisonError::into_inner).take();
        let Some(mut child) = child else {
            return;
        };
        let log = self.home.path().join("gnoblin.log");
        let keep = std::env::var_os(LOGS_VARIABLE);
        if keep.is_some() {
            wait_for_quiet(&log);
        }
        let _ = rustix::process::kill_process(rustix::process::Pid::from_child(&child), rustix::process::Signal::TERM);
        let deadline = Instant::now() + EXIT_GRACE;
        while !matches!(child.try_wait(), Ok(Some(_))) {
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if let Some(logs) = keep {
            let name = self.home.path().file_name().unwrap_or_default();
            let kept = Path::new(&logs).join(name).with_extension("log");
            if let Err(error) = fs::create_dir_all(&logs).and_then(|()| fs::copy(&log, &kept)) {
                eprintln!("gnoblin-wlcs: the session's log was not kept: {error}");
            }
        }
    }

    /// A new connection to the compositor: the end the client holds.
    ///
    /// # Errors
    ///
    /// When the session's socket does not accept the connection.
    pub fn client_stream(&self) -> io::Result<UnixStream> {
        UnixStream::connect(&self.socket)
    }

    /// A new connection to the compositor, as the descriptor of the end the client holds.
    ///
    /// The descriptor belongs to the caller: wlcs hands it to `wl_display_connect_to_fd`, which closes it with the display.
    ///
    /// # Errors
    ///
    /// As [`ConformanceSession::client_stream`].
    pub fn client_socket(&self) -> io::Result<RawFd> {
        self.client_stream().map(IntoRawFd::into_raw_fd)
    }

    /// Moves the window of `surface`, a surface of a client on `connection`, so its top left is at `(x, y)`, and returns once
    /// the move is applied.
    ///
    /// The request goes on the client's own connection, so the surface it names is the client's own. wlcs's clients are C ones,
    /// which `ffi.rs` places through `libwayland-client` the same way; this is the Rust clients' way, for the crate's tests.
    pub fn place(&self, connection: &Connection, surface: &wl_surface::WlSurface, x: i32, y: i32) {
        // The window policy places a new window once it hears of it; a placement made before that would be overwritten.
        self.settle();
        match place_on(connection, surface, x, y) {
            Ok(()) => self.settle(),
            Err(why) => eprintln!("gnoblin-wlcs: no window placed: {why}"),
        }
    }

    /// Returns once the compositor has dispatched everything sent before this call and the plugins have answered what it sent
    /// them. A settle that takes longer than [`ANSWER`] is given up on with a line on standard error, so the test fails on what
    /// it then sees rather than hangs.
    pub fn settle(&self) {
        lock(&self.link).wayland.settle();
    }

    /// An input source for one fake device.
    #[must_use]
    pub fn injector(&self) -> Injector {
        Injector {
            link: Arc::clone(&self.link),
        }
    }

    /// A touch slot no other touch device of this session uses.
    #[must_use]
    pub fn next_touch_slot(&self) -> u32 {
        self.next_touch_slot.fetch_add(1, Ordering::Relaxed)
    }

    /// The session's home, which holds its `config.kdl` and its log (`gnoblin.log`).
    #[must_use]
    pub fn home(&self) -> &Path {
        self.home.path()
    }
}

impl Drop for ConformanceSession {
    fn drop(&mut self) {
        self.stop();
    }
}

fn lock(link: &Mutex<Link>) -> MutexGuard<'_, Link> {
    link.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A private home: the session's runtime directory, its configuration and data directories, and its `$HOME`.
fn home() -> Result<tempfile::TempDir, String> {
    let home = tempfile::Builder::new()
        .prefix("gnoblin-wlcs-")
        .tempdir()
        .map_err(|error| format!("no directory for the session: {error}"))?;
    let made = fs::set_permissions(home.path(), fs::Permissions::from_mode(0o700)).and_then(|()| {
        ["config/gnoblin", "state", "data", "share", "cache", "home"]
            .iter()
            .try_for_each(|name| fs::create_dir_all(home.path().join(name)))
    });
    made.map_err(|error| format!("the session's directories cannot be made: {error}"))?;
    Ok(home)
}

/// The session's `config.kdl`: no pings (the suite's clients answer only when a test dispatches them), windows that land at
/// once, every bundled plugin off but the ones in `blocks`, and a block with its `path` for each of those.
fn config(blocks: &[(&str, PathBuf)]) -> String {
    let mut text = String::from(
        "// Written by gnoblin-wlcs for one conformance session.\n\
         appearance {\n    reduced-motion true\n}\n\
         window-management {\n    check-alive-timeout 0\n}\n",
    );
    let _ = writeln!(text, "output \"{OUTPUT}\" {{\n    mode \"{OUTPUT_MODE}\"\n}}");
    for name in gnoblin_kdl::BUNDLED {
        if !blocks.iter().any(|(block, _)| block == name) {
            let _ = writeln!(text, "{name} false");
        }
    }
    for (name, path) in blocks {
        let _ = writeln!(text, "{name} {{\n    path {:?}\n}}", path.display().to_string());
    }
    text
}

/// Starts `binary` as the compositor role on the headless backend, everything it reads and writes under `home`, its output
/// in `home/gnoblin.log`.
fn spawn(binary: &Path, home: &Path) -> Result<Child, String> {
    let log = fs::File::create(home.join("gnoblin.log")).map_err(|error| format!("no log file: {error}"))?;
    let err = log.try_clone().map_err(|error| format!("no log file: {error}"))?;
    let mut command = Command::new(binary);
    command
        .args(["--role", "compositor"])
        .env("XDG_RUNTIME_DIR", home)
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_DATA_DIRS", home.join("share"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("HOME", home.join("home"))
        .env("GNOBLIN_IPC_SOCKET", home.join(IPC_SOCKET))
        .env("GNOBLIN_BACKEND", "headless")
        .env("GNOBLIN_LOG_FORMAT", "plain")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env_remove("GNOBLIN_CONFIG")
        .env_remove("LD_LIBRARY_PATH")
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(err);
    crate::ffi::end_with_parent(&mut command);
    command
        .spawn()
        .map_err(|error| format!("{} does not start: {error}", binary.display()))
}

/// The end of the session's log, for a start that failed.
fn log_tail(home: &Path) -> String {
    let text = fs::read_to_string(home.join("gnoblin.log")).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(40)..].join("\n")
}

/// Returns once `log` has kept its size for [`LOG_QUIET`], or after [`LOG_DRAIN`].
fn wait_for_quiet(log: &Path) {
    let size = || fs::metadata(log).map_or(0, |metadata| metadata.len());
    let deadline = Instant::now() + LOG_DRAIN;
    let (mut last, mut since) = (size(), Instant::now());
    while Instant::now() < deadline && since.elapsed() < LOG_QUIET {
        std::thread::sleep(Duration::from_millis(20));
        let now = size();
        if now != last {
            (last, since) = (now, Instant::now());
        }
    }
}

/// The harness's own Wayland connection, bound to the harness's global.
struct HarnessConnection {
    queue: EventQueue<Settling>,
    manager: WlcsHarnessV1,
    state: Settling,
    _connection: Connection,
}

/// How many settles the plugin has answered.
#[derive(Default)]
struct Settling {
    answered: u64,
}

impl HarnessConnection {
    /// Connects to `socket` and binds the harness's global, or `None` while the compositor does not serve it yet.
    fn connect(socket: &Path) -> Option<Self> {
        let stream = UnixStream::connect(socket).ok()?;
        let connection = Connection::from_socket(stream).ok()?;
        let (globals, queue) = registry_queue_init::<Settling>(&connection).ok()?;
        let manager: WlcsHarnessV1 = globals.bind(&queue.handle(), 1..=1, ()).ok()?;
        Some(Self {
            queue,
            manager,
            state: Settling::default(),
            _connection: connection,
        })
    }

    /// Asks the plugin to settle and waits for its answer.
    fn settle(&mut self) {
        let wanted = self.state.answered + 1;
        self.manager.settle(&self.queue.handle(), ());
        let answered = dispatch_until(&mut self.queue, &mut self.state, |state| state.answered >= wanted);
        if !answered {
            eprintln!("gnoblin-wlcs: the plugins did not settle within {}s", ANSWER.as_secs());
        }
    }
}

/// Dispatches `queue` until `done` holds or [`ANSWER`] passes, and says whether it held.
fn dispatch_until<S>(queue: &mut EventQueue<S>, state: &mut S, done: impl Fn(&S) -> bool) -> bool {
    let deadline = Instant::now() + ANSWER;
    loop {
        if queue.dispatch_pending(state).is_err() {
            return false;
        }
        if done(state) {
            return true;
        }
        if queue.flush().is_err() {
            return false;
        }
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        match gnoblin_client::wait_readable(&[guard.connection_fd()], left) {
            Ok(true) => {
                if guard.read().is_err() {
                    return false;
                }
            }
            Ok(false) => return false,
            Err(_) => return false,
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Settling {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlcsHarnessSettledV1, ()> for Settling {
    fn event(
        state: &mut Self,
        _: &WlcsHarnessSettledV1,
        event: wlcs_harness_settled_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // `done` is the interface's one event.
        let wlcs_harness_settled_v1::Event::Done = event;
        state.answered += 1;
    }
}

delegate_noop!(Settling: ignore WlcsHarnessV1);

/// The global a Rust client's registry names, found while placing.
#[derive(Default)]
struct Placing {
    global: Option<u32>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Placing {
    fn event(
        state: &mut Self,
        _: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, .. } = event
            && interface == HARNESS_GLOBAL
        {
            state.global = Some(name);
        }
    }
}

delegate_noop!(Placing: ignore WlcsHarnessV1);

/// Sends `place` on `connection`, in a queue of its own so the client's own events stay where they are, and waits until the
/// compositor has dispatched it.
fn place_on(connection: &Connection, surface: &wl_surface::WlSurface, x: i32, y: i32) -> Result<(), String> {
    let mut queue = connection.new_event_queue::<Placing>();
    let handle = queue.handle();
    let registry = connection.display().get_registry(&handle, ());
    let mut state = Placing::default();
    queue
        .roundtrip(&mut state)
        .map_err(|error| format!("the registry: {error}"))?;
    let name = state
        .global
        .ok_or_else(|| format!("the session does not serve {HARNESS_GLOBAL}"))?;
    let manager: WlcsHarnessV1 = registry.bind(name, 1, &handle, ());
    manager.place(surface, x, y);
    manager.destroy();
    queue
        .roundtrip(&mut state)
        .map(|_| ())
        .map_err(|error| format!("the placement: {error}"))
}

/// The phase of a touch point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchPhase {
    /// The point went down.
    Down,
    /// The point moved.
    Motion,
    /// The point lifted.
    Up,
}

/// Injects the events of one fake device into the session.
///
/// Every call returns after the compositor has applied the event and the plugins have answered it, so the client that asks for
/// a round trip next is answered after the event reached it.
#[derive(Clone)]
pub struct Injector {
    link: Arc<Mutex<Link>>,
}

impl Injector {
    /// Sends what `send` sends through the EI client, waits until the compositor has taken it, then settles.
    fn deliver(&self, send: impl FnOnce(&mut Ei) -> Result<(), String>) {
        let mut link = lock(&self.link);
        if let Err(why) = send(&mut link.ei).and_then(|()| link.ei.sync()) {
            eprintln!("gnoblin-wlcs: input not delivered: {why}");
        }
        link.wayland.settle();
    }

    /// Moves the pointer to a position in compositor space. A position on no output is not sent: real input cannot go there.
    pub fn pointer_move_to(&self, x: i32, y: i32) {
        self.deliver(|ei| {
            ei.reach::<ei::PointerAbsolute>(x, y)?;
            ei.emulate::<ei::PointerAbsolute>(|pointer| pointer.motion_absolute(x as f32, y as f32))
        });
    }

    /// Moves the pointer by a distance in compositor space.
    pub fn pointer_move_by(&self, dx: i32, dy: i32) {
        self.deliver(|ei| ei.emulate::<ei::Pointer>(|pointer| pointer.motion_relative(dx as f32, dy as f32)));
    }

    /// Presses or releases a pointer button, by its Linux input event code.
    pub fn pointer_button(&self, button: u32, pressed: bool) {
        let state = if pressed {
            ei::button::ButtonState::Press
        } else {
            ei::button::ButtonState::Released
        };
        self.deliver(|ei| ei.emulate::<ei::Button>(|device| device.button(button, state)));
    }

    /// Presses or releases a key, by its Linux input event code.
    pub fn key(&self, keycode: u32, pressed: bool) {
        let state = if pressed {
            ei::keyboard::KeyState::Press
        } else {
            ei::keyboard::KeyState::Released
        };
        self.deliver(|ei| ei.emulate::<ei::Keyboard>(|keyboard| keyboard.key(keycode, state)));
    }

    /// A touch point changing state at a position in compositor space. A position on no output is not sent, as for the pointer.
    pub fn touch(&self, slot: u32, x: i32, y: i32, phase: TouchPhase) {
        self.deliver(|ei| {
            if phase != TouchPhase::Up {
                ei.reach::<ei::Touchscreen>(x, y)?;
            }
            ei.emulate::<ei::Touchscreen>(|touch| match phase {
                TouchPhase::Down => touch.down(slot, x as f32, y as f32),
                TouchPhase::Motion => touch.motion(slot, x as f32, y as f32),
                TouchPhase::Up => touch.up(slot),
            })
        });
    }
}

/// The EI client the session's input goes through: one remote desktop session with a keyboard, a pointer and a touchscreen.
struct Ei {
    context: ei::Context,
    connection: ei::Connection,
    serial: u32,
    seat: Option<ei::Seat>,
    capabilities: u64,
    devices: Vec<EiDevice>,
    /// How many syncs the server has answered.
    synced: u64,
    /// The sequence number of the next emulation.
    sequence: u32,
    /// Why the server disconnected the harness, once it has.
    disconnected: Option<String>,
}

/// One device the server made, with its interfaces, the regions its absolute positions must fall in, and whether input may be
/// sent through it.
struct EiDevice {
    wire: ei::Device,
    interfaces: HashMap<String, reis::Object>,
    /// `(x, y, width, height)` in compositor space: the outputs.
    regions: Vec<(f64, f64, f64, f64)>,
    done: bool,
    resumed: bool,
    emulating: bool,
}

impl Ei {
    /// Connects to the session's socket at `path`, binds every capability the seat offers and waits until a device for each
    /// interface the harness sends through is ready.
    fn connect(path: &Path) -> Result<Self, String> {
        let stream = UnixStream::connect(path).map_err(|error| format!("the EI socket: {error}"))?;
        let context = ei::Context::new(stream).map_err(|error| format!("the EI connection: {error}"))?;
        let handshake =
            reis::handshake::ei_handshake_blocking(&context, "gnoblin-wlcs", ei::handshake::ContextType::Sender)
                .map_err(|error| format!("the EI handshake: {error:?}"))?;
        let mut ei = Self {
            context,
            connection: handshake.connection,
            serial: handshake.serial,
            seat: None,
            capabilities: 0,
            devices: Vec::new(),
            synced: 0,
            sequence: 1,
            disconnected: None,
        };
        ei.wait("the EI seat", |ei| ei.seat.is_some() && ei.capabilities != 0)?;
        if let Some(seat) = &ei.seat {
            seat.bind(ei.capabilities);
        }
        ei.wait("the EI devices", |ei| {
            EI_INTERFACES.iter().all(|interface| {
                ei.devices
                    .iter()
                    .any(|device| device.done && device.resumed && device.interfaces.contains_key(*interface))
            })
        })?;
        Ok(ei)
    }

    /// Reads and answers everything the server has sent so far.
    fn pump(&mut self) -> Result<(), String> {
        // One read takes everything the socket holds, and nothing when it holds nothing; the end of the stream is an error.
        self.context
            .read()
            .map_err(|error| format!("the EI connection: {error}"))?;
        while let Some(pending) = self.context.pending_event() {
            match pending {
                PendingRequestResult::Request(event) => self.dispatch(event),
                PendingRequestResult::ParseError(error) => return Err(format!("an EI event did not parse: {error}")),
                PendingRequestResult::InvalidObject(_) => {}
            }
        }
        let _ = self.context.flush();
        Ok(())
    }

    /// Pumps until `ready` holds. `what` names it in the error when [`ANSWER`] passes first or the connection fails.
    fn wait(&mut self, what: &str, ready: impl Fn(&Self) -> bool) -> Result<(), String> {
        let deadline = Instant::now() + ANSWER;
        loop {
            self.pump().map_err(|why| format!("{what}: {why}"))?;
            if let Some(why) = &self.disconnected {
                return Err(format!("{what}: the EI server disconnected the harness: {why}"));
            }
            if ready(self) {
                return Ok(());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let readable =
                !left.is_zero() && matches!(gnoblin_client::wait_readable(&[self.context.as_fd()], left), Ok(true));
            if !readable {
                return Err(format!("{what} did not come within {}s", ANSWER.as_secs()));
            }
        }
    }

    fn dispatch(&mut self, event: ei::Event) {
        match event {
            ei::Event::Connection(_, ei::connection::Event::Seat { seat }) => self.seat = Some(seat),
            ei::Event::Connection(_, ei::connection::Event::Ping { ping }) => ping.done(u64::from(self.serial)),
            ei::Event::Connection(
                _,
                ei::connection::Event::Disconnected {
                    reason, explanation, ..
                },
            ) => {
                self.disconnected = Some(format!("{reason:?}: {}", explanation.unwrap_or_default()));
            }
            ei::Event::Callback(_, ei::callback::Event::Done { .. }) => self.synced += 1,
            ei::Event::Seat(_, ei::seat::Event::Capability { mask, .. }) => self.capabilities |= mask,
            ei::Event::Seat(_, ei::seat::Event::Device { device }) => self.devices.push(EiDevice {
                wire: device,
                interfaces: HashMap::new(),
                regions: Vec::new(),
                done: false,
                resumed: false,
                emulating: false,
            }),
            ei::Event::Device(device, event) => {
                let Some(entry) = self.devices.iter_mut().find(|entry| entry.wire == device) else {
                    return;
                };
                match event {
                    ei::device::Event::Interface { object } => {
                        entry.interfaces.insert(object.interface().to_owned(), object);
                    }
                    ei::device::Event::Region {
                        offset_x,
                        offset_y,
                        width,
                        hight,
                        ..
                    } => entry.regions.push((
                        f64::from(offset_x),
                        f64::from(offset_y),
                        f64::from(width),
                        f64::from(hight),
                    )),
                    ei::device::Event::Done => entry.done = true,
                    ei::device::Event::Resumed { serial } => {
                        entry.resumed = true;
                        self.serial = serial;
                    }
                    ei::device::Event::Paused { serial } => {
                        entry.resumed = false;
                        entry.emulating = false;
                        self.serial = serial;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Refuses a position that no region of the device with `T` holds. EI ends the connection of a client that sends one, and
    /// no real device can: the regions are the outputs, and the pointer and the touches stay on them.
    fn reach<T: reis::Interface>(&self, x: i32, y: i32) -> Result<(), String> {
        let (x, y) = (f64::from(x), f64::from(y));
        let mut regions = self
            .devices
            .iter()
            .filter(|device| device.interfaces.contains_key(T::NAME))
            .flat_map(|device| &device.regions)
            .peekable();
        if regions.peek().is_none()
            || regions.any(|&(left, top, width, height)| {
                (left..left + width).contains(&x) && (top..top + height).contains(&y)
            })
        {
            Ok(())
        } else {
            Err(format!(
                "({x}, {y}) is on no output, so no real {} can go there",
                T::NAME
            ))
        }
    }

    /// Sends what `send` sends through the interface `T` of the device that has it, as one frame. The device's emulation is
    /// started once, the first time: the server stops hearing a client that starts it again for every event.
    fn emulate<T: reis::Interface>(&mut self, send: impl FnOnce(&T)) -> Result<(), String> {
        self.pump()?;
        let serial = self.serial;
        let sequence = self.sequence;
        let device = self
            .devices
            .iter_mut()
            .find(|device| device.resumed && device.interfaces.contains_key(T::NAME))
            .ok_or_else(|| format!("no EI device has {}", T::NAME))?;
        let interface: T = device
            .interfaces
            .get(T::NAME)
            .and_then(|object| object.clone().downcast())
            .ok_or_else(|| format!("the EI device's {} is not one", T::NAME))?;
        if !device.emulating {
            device.wire.start_emulating(serial, sequence);
            device.emulating = true;
            self.sequence += 1;
        }
        send(&interface);
        device.wire.frame(serial, 0);
        self.context
            .flush()
            .map_err(|error| format!("the EI connection: {error}"))
    }

    /// Waits until the server has handled everything sent before: it answers a sync only once the input sent before it has gone
    /// to the compositor.
    fn sync(&mut self) -> Result<(), String> {
        let wanted = self.synced + 1;
        let _callback = self.connection.sync(1);
        self.context
            .flush()
            .map_err(|error| format!("the EI connection: {error}"))?;
        self.wait("the answer to an EI sync", |ei| ei.synced >= wanted)
    }
}
