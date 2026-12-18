//! The real Xwayland, driven by a real X11 client against a real session.
//!
//! Nothing here is a mock: a headless `gnoblin-wayland` session starts
//! `/usr/bin/Xwayland` through Smithay's spawn, this test connects an `x11rb` client to the
//! display it took, creates an X11 window and reads both what the window manager did to it
//! (the session's observation) and what the client was told (its own event stream).
//!
//! The tests are skipped **with a printed reason** only when the machine has no `Xwayland`
//! binary: a test suite that silently passes because the feature it checks is absent is
//! worse than one that fails. Everywhere else they run, because a compositor that cannot
//! start Xwayland is the failure they exist for.
//!
//! ## Why the session runs on the test's thread
//!
//! A calloop loop is not `Send`, and neither is the backend it drives. The session runs on
//! the test thread and the X11 client choreography runs on a worker, which is also how the
//! real arrangement looks: one process composes, the other is an X11 application.

use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, CreateGCAux, CreateWindowAux, EventMask, PropMode,
    Rectangle, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, WindowClass,
};
use x11rb::rust_connection::{DefaultStream, RustConnection};
use x11rb::wrapper::ConnectionExt as _;

use gnoblin_backend::InputEvent;
use gnoblin_backend::headless::{DEFAULT_MODE, Headless};
use gnoblin_backend::x11::{Restart, Session as X11Session, Setting as X11Setting, Start};
use gnoblin_render::transaction::{TreeChange, TreeValue};
use gnoblin_types::{DeviceId, OutputId, Point, Scale};
use gnoblin_wayland::{
    Config, ControlHandle, FrameTreeEvent, LoopError, ObservedWindow, Server, SessionSnapshot, TreeBatch,
    TreeFrameInput, TreeHooks,
};

use gnoblin_xwayland::{Capabilities, Handle, Settings, Status, Xwayland};

/// The stand-in plugin the window-request tests of `gnoblin-wayland` use: it holds the tree, reads what the compositor
/// publishes and writes the answers a real plugin writes. It is the same code, so the two suites cannot drift apart.
use gnoblin_wayland_testkit::session::plugin::Plugin;

/// The real Wayland client of the testkit, which copies for an X11 client to paste.
use gnoblin_wayland_testkit::session::{CLIPBOARD_BYTES, Client as WaylandClient};

/// How long a test waits for a state before failing.
const TIMEOUT: Duration = Duration::from_secs(20);

/// The display the session reached, or the reason it will not.
fn wait_ready(handle: &Handle) -> u32 {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match handle.status() {
            Status::Ready { display, .. } => return display,
            Status::Disabled { reason } | Status::Stopped { reason } => {
                panic!("the Xwayland session is off: {reason}");
            }
            status => {
                assert!(
                    Instant::now() < deadline,
                    "the session never became ready; last status: {status:?}"
                );
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

/// The `Xwayland` process a session started, found by the runtime directory the session starts it with.
///
/// A test kills or waits for the *server its session started*, and a display number does not name that server: Smithay
/// frees the number when the session lets its server go, before the process has exited, and another session of this
/// binary can take the number at once. Each session has its own runtime directory, which its server has as
/// `XDG_RUNTIME_DIR`.
fn xwayland_pid(runtime: &Path) -> Option<u32> {
    let mut wanted = b"XDG_RUNTIME_DIR=".to_vec();
    wanted.extend_from_slice(runtime.as_os_str().as_bytes());
    for entry in std::fs::read_dir("/proc").ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|name| name.parse::<u32>().ok()) else {
            continue;
        };
        let Ok(command) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
            continue;
        };
        let Some(program) = command.split(|&byte| byte == 0).next() else {
            continue;
        };
        if !program.ends_with(b"Xwayland") {
            continue;
        }
        let Ok(environment) = std::fs::read(format!("/proc/{pid}/environ")) else {
            continue;
        };
        if environment
            .split(|&byte| byte == 0)
            .any(|variable| variable == wanted.as_slice())
        {
            return Some(pid);
        }
    }
    None
}

/// What a test can reach of a running session.
#[derive(Clone)]
struct SessionHandle {
    control: ControlHandle,
    observation: std::sync::Arc<std::sync::Mutex<SessionSnapshot>>,
    xwayland: Handle,
    /// The session's Wayland socket, for a Wayland client beside the X11 ones.
    socket: PathBuf,
    /// The runtime directory the session starts its `Xwayland` with, which names that process ([`xwayland_pid`]).
    runtime: PathBuf,
}

impl SessionHandle {
    fn windows(&self) -> SessionSnapshot {
        self.observation.lock().expect("the observation lock").clone()
    }

    fn wait_for(&self, predicate: impl Fn(&SessionSnapshot) -> bool) -> SessionSnapshot {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let snapshot = self.windows();
            if predicate(&snapshot) {
                return snapshot;
            }
            assert!(
                Instant::now() < deadline,
                "the session never reached the expected state; last state: {snapshot:#?}"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_for_title(&self, title: &str) -> ObservedWindow {
        let wanted = title.to_owned();
        let snapshot = self.wait_for(move |snapshot| snapshot.windows().any(|window| window.title == wanted));
        snapshot
            .windows()
            .find(|window| window.title == title)
            .cloned()
            .expect("the window the predicate found")
    }

    fn wait_for_no_windows(&self) -> SessionSnapshot {
        self.wait_for(|snapshot| snapshot.windows().count() == 0)
    }
}

/// Stops the session when the worker finishes, including when it panics.
struct StopOnDrop(ControlHandle);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// An Xwayland session policy that runs a closure when the compositor drops it.
///
/// The compositor drops the policy of an attempt it replaces or stops while it holds the loop's thread and before it
/// drops the server, so the closure runs with the old X server alive and the loop unable to read anything: whatever the
/// X server sends the compositor in that time is waiting when the loop turns again, after the attempt is gone.
struct DropGate {
    inner: Handle,
    on_drop: Option<Box<dyn FnOnce() + Send>>,
}

impl X11Session for DropGate {
    fn start(&mut self, now: Instant) -> Start {
        self.inner.start(now)
    }

    fn ready(&mut self, display: u32, now: Instant) {
        self.inner.ready(display, now);
    }

    fn failed(&mut self, now: Instant) -> Restart {
        self.inner.failed(now)
    }

    fn startup_deadline(&self) -> Duration {
        self.inner.startup_deadline()
    }

    fn settings(&mut self) -> Vec<(String, X11Setting)> {
        self.inner.settings()
    }

    fn settings_published(&mut self, result: Result<(), String>) {
        self.inner.settings_published(result);
    }
}

impl Drop for DropGate {
    fn drop(&mut self) {
        if let Some(on_drop) = self.on_drop.take() {
            on_drop();
        }
    }
}

/// A session that is created but not running yet.
struct Session {
    /// Kept alive for the session's lifetime: dropping it would unlink the socket.
    #[allow(dead_code)]
    directory: tempfile::TempDir,
    server: Server,
    handle: SessionHandle,
}

impl Session {
    /// A session with an Xwayland session configured from `settings`.
    fn start(settings: Settings, path: Option<std::ffi::OsString>) -> Self {
        Self::start_with_tree(settings, path, TreeHooks::default())
    }

    /// A session whose tree publishes through `tree`, as a plugin's connection would hear it.
    fn start_with_tree(settings: Settings, path: Option<std::ffi::OsString>, tree: TreeHooks) -> Self {
        Self::start_on(Headless::new(), settings, path, tree)
    }

    /// A session on `backend`, which a test has set up (an output composed at a multiple of its mode, say) before the
    /// server owns it.
    fn start_on(backend: Headless, settings: Settings, path: Option<std::ffi::OsString>, tree: TreeHooks) -> Self {
        Self::start_gated(backend, settings, path, tree, None)
    }

    /// [`Session::start_on`] whose session policy runs `on_drop` when the compositor drops it (see [`DropGate`]).
    fn start_gated(
        backend: Headless,
        mut settings: Settings,
        path: Option<std::ffi::OsString>,
        tree: TreeHooks,
        on_drop: Option<Box<dyn FnOnce() + Send>>,
    ) -> Self {
        use std::os::unix::fs::PermissionsExt as _;

        let directory = tempfile::tempdir().expect("a temporary directory");
        // Xwayland inherits only PATH and XDG_RUNTIME_DIR from the compositor, so the
        // test must not depend on the ambient runtime dir: the child gets its own,
        // created mode 0700 as XDG requires.
        let runtime = directory.path().join("xdg-runtime");
        std::fs::create_dir(&runtime).expect("a runtime directory");
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).expect("runtime directory mode");
        settings.runtime_dir = Some(runtime.clone());
        let socket = directory.path().join("wayland-0.sock");
        let config = Config {
            socket_path: Some(socket.clone()),
            tree,
            window_manager: Some(gnoblin_std_wm::factory()),
            ..Config::default()
        };
        let xwayland = Xwayland::new(settings, path);
        let handle = xwayland.handle();
        let (session, windows) = xwayland.parts();
        let session: Box<dyn X11Session> = match on_drop {
            Some(on_drop) => Box::new(DropGate {
                inner: session,
                on_drop: Some(on_drop),
            }),
            None => Box::new(session),
        };
        let server = Server::with_xwayland(
            Box::new(backend),
            config,
            gnoblin_wayland::XwaylandSession::new(session, Box::new(windows)),
        )
        .expect("the session starts");
        let handle = SessionHandle {
            control: server.control(),
            observation: server.observation(),
            xwayland: handle,
            socket,
            runtime,
        };
        Self {
            directory,
            server,
            handle,
        }
    }

    /// Runs the session on this thread and `body` on a worker, then joins both.
    fn run(self, body: impl FnOnce(&SessionHandle) + Send + 'static) {
        let handle = self.handle.clone();
        let worker = thread::spawn({
            let handle = handle.clone();
            move || {
                let _stop = StopOnDrop(handle.control.clone());
                body(&handle);
            }
        });
        let outcome: Result<(), LoopError> = self.server.run();
        if let Err(payload) = worker.join() {
            std::panic::resume_unwind(payload);
        }
        outcome.expect("the loop stops cleanly");
    }
}

/// The display the tests use, with the skip rule the crate documents.
///
/// The `PATH` is read here rather than inside the session so the test exercises the same
/// probe a supervised start uses.
fn display_path() -> Option<std::ffi::OsString> {
    let path = std::env::var_os("PATH");
    match gnoblin_xwayland::probe(path.as_deref()) {
        Ok(_) => {
            x11_socket_directory();
            path
        }
        Err(reason) => {
            println!("skipping: {reason}");
            None
        }
    }
}

/// Makes sure `/tmp/.X11-unix` exists, world-writable and sticky (`1777`), as `systemd-tmpfiles` creates it on a
/// desktop. An X server binds its socket there and cannot start without it, and a machine that never ran one (a build
/// box, a container) may have none.
fn x11_socket_directory() {
    use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
    let directory = std::path::Path::new("/tmp/.X11-unix");
    match std::fs::DirBuilder::new().mode(0o1777).create(directory) {
        // The mode a directory is created with is cut by the umask, so it is set again.
        Ok(()) => std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o1777))
            .unwrap_or_else(|error| panic!("{} could not be made mode 1777: {error}", directory.display())),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => panic!("{} could not be created: {error}", directory.display()),
    }
}

/// The settings the real-server tests start with.
///
/// Byte-swapped clients are allowed here, not refused: the default refuses them with
/// `-byteswappedclients`, which a server before that switch (Xwayland 22.1, the
/// environment these tests also run in) rejects as an unknown option. Allowing needs no
/// switch, so the tests run on both old and new servers and exercise the same paths.
/// Refusal itself is covered by the unit tests in `settings.rs`.
fn real_settings() -> Settings {
    Settings {
        allow_byte_swapped_clients: true,
        ..Settings::default()
    }
}

/// A real X11 client on a real display.
struct XClient {
    connection: RustConnection,
    screen: usize,
    root: u32,
}

impl XClient {
    fn connect(display: u32) -> Self {
        let path = PathBuf::from(format!("/tmp/.X11-unix/X{display}"));
        let stream = UnixStream::connect(&path)
            .unwrap_or_else(|error| panic!("the X display socket {}: {error}", path.display()));
        let (stream, _) = DefaultStream::from_unix_stream(stream).expect("a non-blocking stream");
        let connection = RustConnection::connect_to_stream(stream, 0)
            .unwrap_or_else(|error| panic!("an X11 connection to display :{display}: {error}"));
        let screen = 0;
        let root = connection.setup().roots[screen].root;
        Self {
            connection,
            screen,
            root,
        }
    }

    /// A mapped-able window with a title and a class, not yet mapped.
    fn create_window(&self, title: &str, class: &str, override_redirect: bool) -> u32 {
        self.create_window_sized(title, class, override_redirect, (300, 200))
    }

    /// [`XClient::create_window`] at a size of the caller's choosing.
    fn create_window_sized(&self, title: &str, class: &str, override_redirect: bool, size: (u16, u16)) -> u32 {
        let screen = &self.connection.setup().roots[self.screen];
        let window = self.connection.generate_id().expect("a window id");
        let aux = CreateWindowAux::new()
            .background_pixel(screen.white_pixel)
            .event_mask(
                x11rb::protocol::xproto::EventMask::STRUCTURE_NOTIFY
                    | x11rb::protocol::xproto::EventMask::EXPOSURE
                    | x11rb::protocol::xproto::EventMask::PROPERTY_CHANGE,
            )
            .override_redirect(u32::from(override_redirect));
        self.connection
            .create_window(
                screen.root_depth,
                window,
                self.root,
                10,
                10,
                size.0,
                size.1,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &aux,
            )
            .expect("a window");
        self.connection
            .change_property8(
                PropMode::REPLACE,
                window,
                AtomEnum::WM_NAME,
                AtomEnum::STRING,
                title.as_bytes(),
            )
            .expect("a title");
        let class = format!("instance\0{class}\0");
        self.connection
            .change_property8(
                PropMode::REPLACE,
                window,
                AtomEnum::WM_CLASS,
                AtomEnum::STRING,
                class.as_bytes(),
            )
            .expect("a class");
        self.connection.flush().expect("the requests reach the server");
        window
    }

    fn map(&self, window: u32) {
        self.connection.map_window(window).expect("a map request");
        self.connection.flush().expect("the requests reach the server");
    }

    /// Fills a window with its foreground colour, which is what gives the server pixels to
    /// present for it.
    fn paint(&self, window: u32) {
        let screen = &self.connection.setup().roots[self.screen];
        let gc = self.connection.generate_id().expect("a graphics context id");
        self.connection
            .create_gc(gc, window, &CreateGCAux::new().foreground(screen.black_pixel))
            .expect("a graphics context");
        self.connection
            .poly_fill_rectangle(
                window,
                gc,
                &[Rectangle {
                    x: 0,
                    y: 0,
                    width: 300,
                    height: 200,
                }],
            )
            .expect("a fill");
        self.connection.flush().expect("the requests reach the server");
    }

    fn unmap(&self, window: u32) {
        self.connection.unmap_window(window).expect("an unmap request");
        self.connection.flush().expect("the requests reach the server");
    }

    /// Waits for the first `ConfigureNotify` about a window.
    fn configured(&self, window: u32) -> Option<x11rb::protocol::xproto::ConfigureNotifyEvent> {
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            while let Some(event) = self.connection.poll_for_event().expect("an event") {
                if let Event::ConfigureNotify(configure) = event
                    && configure.window == window
                {
                    return Some(configure);
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
        None
    }

    /// Whether the connection still answers a round trip, which is what "the display is
    /// usable" means.
    fn round_trip(&self) -> bool {
        self.connection
            .get_input_focus()
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some()
    }
}

/// Xwayland starts, takes a display and answers a real client on it.
#[test]
fn xwayland_starts_and_the_display_is_usable() {
    let Some(path) = display_path() else {
        return;
    };
    let session = Session::start(real_settings(), Some(path));
    let xwayland = session.handle.xwayland.clone();
    session.run(move |_handle| {
        let display = wait_ready(&xwayland);
        let client = XClient::connect(display);
        assert_eq!(
            client.connection.setup().roots.len(),
            1,
            "one screen, as Xwayland serves"
        );
        assert!(client.round_trip(), "the display answers a round trip");
        assert!(
            client.connection.setup().roots[client.screen].width_in_pixels > 0,
            "the root window has an extent"
        );
    });
}

/// An X11 window maps, becomes a managed window with its title and class, is configured
/// through the window manager's geometry, and leaves the manager when it unmaps.
#[test]
fn an_x11_window_is_managed_configured_and_removed() {
    let Some(path) = display_path() else {
        return;
    };
    let session = Session::start(real_settings(), Some(path));
    let xwayland = session.handle.xwayland.clone();
    session.run(move |handle| {
        let display = wait_ready(&xwayland);
        let client = XClient::connect(display);
        let window = client.create_window("gnoblin test window", "GnoblinTest", false);
        client.map(window);

        let managed = handle.wait_for_title("gnoblin test window");
        assert_eq!(
            managed.app_id, "GnoblinTest",
            "the WM_CLASS class is the application id"
        );
        assert!(managed.mapped, "the window is mapped");
        assert!(managed.visible, "the window is on the active workspace");

        // The client hears the geometry the window manager placed it at, which is what
        // "configured through the wm geometry" means for an X11 client.
        let configure = client.configured(window).expect("the client is configured");
        assert_eq!(
            (i32::from(configure.x), i32::from(configure.y)),
            (managed.geometry.x, managed.geometry.y),
            "the client was told the manager's position"
        );
        assert_eq!(
            (i32::from(configure.width), i32::from(configure.height)),
            (
                i32::try_from(managed.geometry.width).expect("a width that fits"),
                i32::try_from(managed.geometry.height).expect("a height that fits"),
            ),
            "the client was told the manager's size"
        );

        client.unmap(window);
        handle.wait_for_no_windows();
    });
}

/// An override-redirect window is never managed and never focused.
#[test]
fn an_override_redirect_popup_is_not_managed() {
    let Some(path) = display_path() else {
        return;
    };
    let session = Session::start(real_settings(), Some(path));
    let xwayland = session.handle.xwayland.clone();
    session.run(move |handle| {
        let display = wait_ready(&xwayland);
        let client = XClient::connect(display);
        let popup = client.create_window("gnoblin test popup", "GnoblinTest", true);
        client.map(popup);

        // Give the session plenty of time to be wrong about it.
        let deadline = Instant::now() + Duration::from_millis(750);
        while Instant::now() < deadline {
            assert!(
                handle.windows().windows().count() == 0,
                "an override-redirect window was managed: {:?}",
                handle.windows()
            );
            thread::sleep(Duration::from_millis(10));
        }
        assert!(client.round_trip(), "the session keeps serving the client");
    });
}

/// A client that goes away leaves no window behind: the server destroys its windows with
/// the connection, and the manager hears the destroy rather than an unmap that never comes.
#[test]
fn a_client_that_disconnects_leaves_no_window() {
    let Some(path) = display_path() else {
        return;
    };
    let session = Session::start(real_settings(), Some(path));
    let xwayland = session.handle.xwayland.clone();
    session.run(move |handle| {
        let display = wait_ready(&xwayland);
        let client = XClient::connect(display);
        let window = client.create_window("gnoblin doomed window", "GnoblinTest", false);
        client.map(window);
        handle.wait_for_title("gnoblin doomed window");

        // Dropping the connection is what a crashed client looks like to the server.
        drop(client);
        handle.wait_for_no_windows();
    });
}

/// A `DISPLAY` is never put into the process environment: the number is data the launch
/// carries, so an X11-capable session cannot leak it into every child it starts.
#[test]
fn a_launch_carries_the_display_and_no_environment() {
    let settings = Settings::default();
    let capabilities = Capabilities {
        byte_order_switch: true,
    };
    let automatic = settings
        .launch(None, capabilities)
        .expect("the default settings launch on a server with the switch");
    assert_eq!(automatic.display, None, "the server picks the number");
    assert!(automatic.env.is_empty(), "a launch adds no environment");

    let pinned = settings
        .launch(Some(7), capabilities)
        .expect("the default settings launch on a server with the switch");
    assert_eq!(pinned.display, Some(7));
    assert!(
        pinned.env.is_empty(),
        "not even a fixed display is an environment variable"
    );
}

/// Killing Xwayland restarts it by policy, and a fresh client works on the new display.
#[test]
fn killing_xwayland_restarts_it_and_a_fresh_client_works() {
    let Some(path) = display_path() else {
        return;
    };
    let session = Session::start(real_settings(), Some(path));
    let xwayland = session.handle.xwayland.clone();
    session.run(move |handle| {
        let first = wait_ready(&xwayland);
        let before = XClient::connect(first);
        assert!(before.round_trip(), "the first display answers");

        let pid = xwayland_pid(&handle.runtime).expect("the Xwayland process is in /proc");
        let killed = std::process::Command::new("kill")
            .arg("-9")
            .arg(pid.to_string())
            .status()
            .expect("kill runs");
        assert!(killed.success(), "the server was signalled");

        // The client that was connected to the dead server is disconnected, which is
        // what "the clients of the old display are gone" means; nothing reconnects it.
        let deadline = Instant::now() + TIMEOUT;
        while before.round_trip() {
            assert!(Instant::now() < deadline, "the client of the dead server still answers");
            thread::sleep(Duration::from_millis(20));
        }

        // The policy restarts with a growing delay, so the wait is the test's clock. The
        // number may be the same one: the lock and the socket went with the server.
        let second = loop {
            match xwayland.status() {
                Status::Ready { display, restarts } if restarts >= 1 => break display,
                Status::Ready { .. } | Status::Restarting { .. } | Status::Starting { .. } => {}
                status => panic!("the session did not restart: {status:?}"),
            }
            assert!(
                Instant::now() < deadline,
                "the session never restarted; last status: {:?}",
                xwayland.status()
            );
            thread::sleep(Duration::from_millis(20));
        };
        assert!(
            xwayland_pid(&handle.runtime).is_some_and(|restarted| restarted != pid),
            "a live Xwayland serves the new display"
        );

        let client = XClient::connect(second);
        assert!(client.round_trip(), "the new display answers");
        let window = client.create_window("gnoblin restarted window", "GnoblinTest", false);
        client.map(window);
        let managed = handle.wait_for_title("gnoblin restarted window");
        assert_eq!(managed.app_id, "GnoblinTest");
        let _ = first;
    });
}

/// A session whose first attempt, when the compositor drops it, has the X client in `slot` create and map a window on
/// the old display and then waits until the old server has sent the window manager the events about it and the
/// manager's reader thread has queued them. The loop's thread is inside the drop, so it reads none of them: they are
/// waiting when it turns again, with the attempt gone. Returns the session and its runtime directory.
fn session_whose_drop_leaves_x11_events_waiting(
    path: &std::ffi::OsStr,
    slot: &Arc<Mutex<Option<XClient>>>,
) -> (Session, PathBuf) {
    let slot = Arc::clone(slot);
    let on_drop = Box::new(move || {
        let client = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .expect("the test connected a client to the old display");
        let window = client.create_window("gnoblin stale window", "GnoblinStale", false);
        client.map(window);
        // The server answers after it has sent the window manager the map request.
        assert!(client.round_trip(), "the old server answers");
        thread::sleep(Duration::from_millis(300));
    });
    let session = Session::start_gated(
        Headless::new(),
        real_settings(),
        Some(path.to_owned()),
        TreeHooks::default(),
        Some(on_drop),
    );
    let runtime = session.directory.path().join("xdg-runtime");
    (session, runtime)
}

/// An event the old server had already sent when a commit replaced its session is not acted on after the replacement.
///
/// The window manager's event source outlives the attempt, so the loop reads the old window's creation and map request
/// after the replacement started and has no window manager yet. That used to panic ("an X11 event arrived without a
/// window manager") and, once the replacement was ready, would have opened the old server's window in the new session.
#[test]
fn an_x11_event_that_arrives_after_its_session_was_replaced_is_ignored() {
    let Some(path) = display_path() else {
        return;
    };
    let slot = Arc::new(Mutex::new(None));
    let (session, runtime) = session_whose_drop_leaves_x11_events_waiting(&path, &slot);
    let first = session.handle.xwayland.clone();
    session.run(move |handle| {
        let display = wait_ready(&first);
        *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(XClient::connect(display));

        let mut settings = real_settings();
        settings.runtime_dir = Some(runtime);
        let (policy, windows) = Xwayland::new(settings, Some(path)).parts();
        let replacement = policy.clone();
        handle
            .control
            .set_xwayland(Some(gnoblin_wayland::XwaylandSession::new(
                Box::new(policy),
                Box::new(windows),
            )))
            .expect("the commit that replaces the session is accepted");

        // The loop survived the old events, and the new server is managed by the new session.
        let display = wait_ready(&replacement);
        let fresh = XClient::connect(display);
        let window = fresh.create_window("gnoblin fresh window", "GnoblinFresh", false);
        fresh.map(window);
        handle.wait_for_title("gnoblin fresh window");
        assert!(
            handle
                .windows()
                .windows()
                .all(|window| window.title != "gnoblin stale window"),
            "the old server's window was not opened in the new session"
        );
    });
}

/// The same with no replacement: the session is stopped, so no window manager and no session follow, and the events of
/// the old server are read and dropped.
#[test]
fn an_x11_event_that_arrives_after_its_session_was_stopped_is_ignored() {
    let Some(path) = display_path() else {
        return;
    };
    let slot = Arc::new(Mutex::new(None));
    let (session, _runtime) = session_whose_drop_leaves_x11_events_waiting(&path, &slot);
    let first = session.handle.xwayland.clone();
    session.run(move |handle| {
        let display = wait_ready(&first);
        *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(XClient::connect(display));

        handle
            .control
            .set_xwayland(None)
            .expect("the commit that stops the session is accepted");

        assert!(handle.control.sync(), "the loop is still running after the old events");
        assert_eq!(
            handle.windows().windows().count(),
            0,
            "the old server's window was not opened"
        );
        let deadline = Instant::now() + TIMEOUT;
        while xwayland_pid(&handle.runtime).is_some() {
            assert!(Instant::now() < deadline, "the stopped server is still running");
            thread::sleep(Duration::from_millis(20));
        }
    });
}

/// No `Xwayland` binary is a disabled session with a reason, not a panic and not a hang.
#[test]
fn a_missing_binary_is_a_disabled_session() {
    let session = Session::start(Settings::default(), Some(std::ffi::OsString::from("/nonexistent")));
    let xwayland = session.handle.xwayland.clone();
    session.run(move |handle| {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            match xwayland.status() {
                Status::Disabled { reason } => {
                    assert!(reason.contains("no Xwayland binary"), "{reason}");
                    break;
                }
                status => {
                    assert!(
                        Instant::now() < deadline,
                        "the session never disabled itself; last status: {status:?}"
                    );
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
        // The session keeps serving Wayland clients and stops cleanly, which is what "no
        // panic" means for a compositor with X11 switched off.
        assert_eq!(handle.windows().windows().count(), 0);
    });
}

/// What a plugin connected to the session has heard so far: every batch the tree published.
type Heard = Arc<Mutex<Vec<TreeBatch>>>;

/// The batches published so far, once `predicate` holds for them.
fn wait_for_batches(heard: &Heard, predicate: impl Fn(&[TreeBatch]) -> bool) -> Vec<TreeBatch> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let batches = heard.lock().expect("the batch lock").clone();
        if predicate(&batches) {
            return batches;
        }
        assert!(
            Instant::now() < deadline,
            "the plugin never heard what the test waits for; heard: {batches:#?}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

/// The nodes a plugin has been told are ready, in the order it heard them.
fn ready_nodes(batches: &[TreeBatch]) -> Vec<gnoblin_types::NodeId> {
    batches
        .iter()
        .flat_map(|batch| batch.events.iter())
        .filter(|FrameTreeEvent { event, .. }| matches!(event, TreeFrameInput::Ready))
        .map(|event| event.node)
        .collect()
}

/// The changes a plugin has been told about, in the order it heard them.
fn changes_heard(batches: &[TreeBatch]) -> Vec<TreeChange> {
    batches.iter().flat_map(|batch| batch.changes.iter().cloned()).collect()
}

/// The version of the `Xwayland` the path finds, as `(major, minor)`.
fn xwayland_version(path: &std::ffi::OsStr) -> Option<(u32, u32)> {
    let output = std::process::Command::new("Xwayland")
        .arg("-version")
        .env("PATH", path)
        .output()
        .ok()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let version = text.split("Version ").nth(1)?.split_whitespace().next()?;
    let mut parts = version.split('.');
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// An X11 window is the same window node to the plugin that a Wayland toplevel is: created as
/// a `window` with its title and application id, announced ready once when it has content,
/// given a size, and destroyed when the window goes.
///
/// A server older than 23.1 does not bind `xwayland-shell-v1`: it names a window's surface by
/// a Wayland object id that Smithay does not let a compositor pair with the window, so no
/// content ever reaches a node. The test is skipped, with a printed reason, on such a server.
#[test]
fn an_x11_window_node_reaches_the_plugin_like_a_wayland_window() {
    let Some(path) = display_path() else {
        return;
    };
    if xwayland_version(&path).is_none_or(|version| version < (23, 1)) {
        println!(
            "skipping: the Xwayland on PATH is older than 23.1 or unreadable ({:?}), so it does not pair surfaces through xwayland-shell-v1",
            xwayland_version(&path)
        );
        return;
    }
    let heard: Heard = Arc::default();
    let tree = TreeHooks {
        publish: {
            let heard = Arc::clone(&heard);
            Arc::new(move |batch| heard.lock().expect("the batch lock").push(batch))
        },
        ..TreeHooks::default()
    };
    let session = Session::start_with_tree(real_settings(), Some(path), tree);
    let xwayland = session.handle.xwayland.clone();
    session.run(move |handle| {
        let display = wait_ready(&xwayland);
        let client = XClient::connect(display);
        let window = client.create_window("gnoblin node window", "GnoblinNode", false);
        client.map(window);
        // A window the manager has taken in is one the client can draw into.
        handle.wait_for_title("gnoblin node window");
        client.paint(window);

        let batches = wait_for_batches(&heard, |batches| !ready_nodes(batches).is_empty());
        let ready = ready_nodes(&batches);
        assert_eq!(ready.len(), 1, "the node is announced ready once: {batches:#?}");
        let node = ready[0];

        let changes = changes_heard(&batches);
        assert!(
            changes.iter().any(|change| matches!(
                change,
                TreeChange::Created { node: created, class, .. } if *created == node && class == "window"
            )),
            "the node is created as a window: {changes:#?}"
        );
        let text = |key: &str| {
            changes.iter().find_map(|change| match change {
                TreeChange::Set {
                    node: set,
                    key: set_key,
                    value: TreeValue::Text(value),
                } if *set == node && set_key == key => Some(value.clone()),
                _ => None,
            })
        };
        assert_eq!(text("title").as_deref(), Some("gnoblin node window"));
        assert_eq!(
            text("app_id").as_deref(),
            Some("GnoblinNode"),
            "the WM_CLASS class is the application id"
        );
        assert!(
            changes.iter().any(|change| matches!(
                change,
                TreeChange::Set { node: set, key, value: TreeValue::Double(width) }
                    if *set == node && key == "width" && *width > 0.0
            )),
            "the node is given the size of its content: {changes:#?}"
        );

        client.unmap(window);
        let batches = wait_for_batches(&heard, |batches| {
            changes_heard(batches)
                .iter()
                .any(|change| matches!(change, TreeChange::Destroyed { node: gone, .. } if *gone == node))
        });
        assert_eq!(ready_nodes(&batches).len(), 1, "an unmap announces no second window");
    });
}

/// What an X11 window manager's client sends the root window: an EWMH or ICCCM message about `window`.
impl XClient {
    fn atom(&self, name: &str) -> u32 {
        self.connection
            .intern_atom(false, name.as_bytes())
            .expect("an intern request")
            .reply()
            .expect("an atom")
            .atom
    }

    /// Sends the root window a 32-bit client message of type `kind` about `window`, with the mask the EWMH names so
    /// that the window manager receives it.
    fn root_message(&self, window: u32, kind: &str, data: [u32; 5]) {
        let event = ClientMessageEvent::new(32, window, self.atom(kind), data);
        self.connection
            .send_event(
                false,
                self.root,
                EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                event,
            )
            .expect("a send_event request");
        self.connection.flush().expect("the message reaches the server");
    }

    /// `_NET_WM_STATE`: `action` is 0 to remove, 1 to add and 2 to toggle `first` and `second`.
    fn net_wm_state(&self, window: u32, action: u32, first: &str, second: Option<&str>) {
        let first = self.atom(first);
        let second = second.map_or(0, |name| self.atom(name));
        self.root_message(window, "_NET_WM_STATE", [action, first, second, 1, 0]);
    }

    /// `WM_CHANGE_STATE`: 3 asks for `IconicState` and 1 for `NormalState`.
    fn wm_change_state(&self, window: u32, state: u32) {
        self.root_message(window, "WM_CHANGE_STATE", [state, 0, 0, 0, 0]);
    }

    /// The names of the atoms in the window's `_NET_WM_STATE`.
    fn state_names(&self, window: u32) -> Vec<String> {
        let property = self
            .connection
            .get_property(false, window, self.atom("_NET_WM_STATE"), AtomEnum::ATOM, 0, 64)
            .expect("a property request")
            .reply()
            .expect("a property");
        property
            .value32()
            .map(|atoms| {
                atoms
                    .map(|atom| {
                        let name = self
                            .connection
                            .get_atom_name(atom)
                            .expect("a name request")
                            .reply()
                            .expect("a name")
                            .name;
                        String::from_utf8_lossy(&name).into_owned()
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The size the server gives the window.
    fn size(&self, window: u32) -> (u16, u16) {
        let geometry = self
            .connection
            .get_geometry(window)
            .expect("a geometry request")
            .reply()
            .expect("a geometry");
        (geometry.width, geometry.height)
    }

    /// Waits until `check` holds for what the client can read of its window, or fails with `what`.
    #[track_caller]
    fn wait_until(&self, what: &str, check: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        while !check(self) {
            assert!(Instant::now() < deadline, "the window never reached {what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Waits until the window's `_NET_WM_STATE` holds (or no longer holds) `name`.
    #[track_caller]
    fn wait_for_state(&self, window: u32, name: &str, present: bool) {
        self.wait_until(
            &format!("`{name}` {}", if present { "set" } else { "cleared" }),
            |client| client.state_names(window).iter().any(|held| held == name) == present,
        );
    }

    /// Waits until the window is this size.
    #[track_caller]
    fn wait_for_size(&self, window: u32, size: (u16, u16)) {
        self.wait_until(&format!("{}x{}", size.0, size.1), |client| client.size(window) == size);
    }

    /// Declares that the window handles `WM_DELETE_WINDOW`, so a close request reaches it as a message rather than a
    /// destroy.
    fn accept_delete(&self, window: u32) {
        let protocols = self.atom("WM_PROTOCOLS");
        self.connection
            .change_property32(
                PropMode::REPLACE,
                window,
                protocols,
                AtomEnum::ATOM,
                &[self.atom("WM_DELETE_WINDOW")],
            )
            .expect("a protocols property");
        self.connection.flush().expect("the requests reach the server");
    }

    /// Waits for the `WM_DELETE_WINDOW` message a window manager sends to close a window.
    #[track_caller]
    fn wait_for_delete(&self, window: u32) {
        let (protocols, delete) = (self.atom("WM_PROTOCOLS"), self.atom("WM_DELETE_WINDOW"));
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            while let Some(event) = self.connection.poll_for_event().expect("an event") {
                if let Event::ClientMessage(message) = event
                    && message.window == window
                    && message.type_ == protocols
                    && message.data.as_data32()[0] == delete
                {
                    return;
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("the window never received WM_DELETE_WINDOW");
    }

    /// The window's `_NET_FRAME_EXTENTS`, once it has one.
    fn frame_extents(&self, window: u32) -> Option<Vec<u32>> {
        let property = self
            .connection
            .get_property(false, window, self.atom("_NET_FRAME_EXTENTS"), AtomEnum::CARDINAL, 0, 4)
            .expect("a property request")
            .reply()
            .expect("a property");
        property
            .value32()
            .map(Iterator::collect)
            .filter(|values: &Vec<u32>| !values.is_empty())
    }

    /// The atoms the window manager lists in the root window's `_NET_SUPPORTED`.
    fn supported(&self) -> Vec<u32> {
        self.connection
            .get_property(false, self.root, self.atom("_NET_SUPPORTED"), AtomEnum::ATOM, 0, 256)
            .expect("a property request")
            .reply()
            .expect("a property")
            .value32()
            .map(Iterator::collect)
            .unwrap_or_default()
    }

    /// Where the window's top left corner is on the root window.
    fn position(&self, window: u32) -> (i16, i16) {
        let reply = self
            .connection
            .translate_coordinates(window, self.root, 0, 0)
            .expect("a translate request")
            .reply()
            .expect("coordinates");
        (reply.dst_x, reply.dst_y)
    }

    /// Whether the window holds `name` in its `_NET_WM_STATE` right now.
    fn has_state(&self, window: u32, name: &str) -> bool {
        self.state_names(window).iter().any(|held| held == name)
    }

    /// The `WM_NORMAL_HINTS` an Xt client such as xterm sets: a program-specified size of 1x1 (the placeholder it maps
    /// at), a minimum, a resize increment and a base size.
    fn set_xt_hints(&self, window: u32) {
        use x11rb::properties::{WmSizeHints, WmSizeHintsSpecification};
        let mut hints = WmSizeHints::new();
        hints.size = Some((WmSizeHintsSpecification::ProgramSpecified, 1, 1));
        hints.min_size = Some((33, 25));
        hints.size_increment = Some((14, 21));
        hints.base_size = Some((19, 4));
        hints
            .set_normal_hints(&self.connection, window)
            .expect("a hints request")
            .check()
            .expect("the hints are set");
    }

    /// What a dialog sets: a minimum size in `WM_NORMAL_HINTS`, and the window it is transient for.
    fn set_dialog_hints(&self, window: u32, parent: u32, minimum: (i32, i32)) {
        use x11rb::properties::{WmSizeHints, WmSizeHintsSpecification};
        let mut hints = WmSizeHints::new();
        hints.size = Some((WmSizeHintsSpecification::ProgramSpecified, 100, 80));
        hints.min_size = Some(minimum);
        hints
            .set_normal_hints(&self.connection, window)
            .expect("a hints request")
            .check()
            .expect("the hints are set");
        self.connection
            .change_property32(
                PropMode::REPLACE,
                window,
                AtomEnum::WM_TRANSIENT_FOR,
                AtomEnum::WINDOW,
                &[parent],
            )
            .expect("a transient-for request");
        self.connection.flush().expect("the requests reach the server");
    }

    /// Asks the window manager, as `XConfigureWindow` does, for a size.
    fn request_size(&self, window: u32, size: (u16, u16)) {
        self.connection
            .configure_window(
                window,
                &x11rb::protocol::xproto::ConfigureWindowAux::new()
                    .width(u32::from(size.0))
                    .height(u32::from(size.1)),
            )
            .expect("a configure request");
        self.connection.flush().expect("the request reaches the server");
    }

    /// Reads and drops every event that is waiting, so the next `ConfigureNotify` heard is the answer to what the test
    /// asks next.
    fn drain_events(&self) {
        let _ = self.connection.get_input_focus().expect("a round trip").reply();
        while self.connection.poll_for_event().expect("an event").is_some() {}
    }

    /// Waits for a `ConfigureNotify` about `window` that tells it `size`, and fails listing what it was told instead.
    /// A client such as xterm waits for exactly this event after it asks for a size, so a window manager that answers
    /// with nothing, or with the old size, leaves it where it was.
    #[track_caller]
    fn wait_for_configure_size(&self, window: u32, size: (u16, u16)) {
        let mut told = Vec::new();
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            while let Some(event) = self.connection.poll_for_event().expect("an event") {
                if let Event::ConfigureNotify(configure) = event
                    && configure.window == window
                {
                    if (configure.width, configure.height) == size {
                        return;
                    }
                    told.push((configure.width, configure.height));
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("the window was never told {}x{}; it was told {told:?}", size.0, size.1);
    }
}

const MAXIMISED_VERT: &str = "_NET_WM_STATE_MAXIMIZED_VERT";
const MAXIMISED_HORZ: &str = "_NET_WM_STATE_MAXIMIZED_HORZ";
const FULLSCREEN: &str = "_NET_WM_STATE_FULLSCREEN";
const HIDDEN: &str = "_NET_WM_STATE_HIDDEN";

/// The Xwayland on `PATH`, or a skip: the requests below need a server that pairs surfaces through
/// `xwayland-shell-v1` (23.1 and later), because a window with no content has no node to answer on.
fn xwayland_with_surfaces() -> Option<std::ffi::OsString> {
    let path = display_path()?;
    if xwayland_version(&path).is_none_or(|version| version < (23, 1)) {
        println!(
            "skipping: the Xwayland on PATH is older than 23.1 or unreadable ({:?}), so it does not pair surfaces through xwayland-shell-v1",
            xwayland_version(&path)
        );
        return None;
    }
    Some(path)
}

/// An X11 client's own maximise, fullscreen, iconify and activate messages are requests the plugin hears on the
/// window's node, exactly as an `xdg_toplevel`'s are: nothing changes until the plugin answers by writing the node, and
/// the answer is the window's `_NET_WM_STATE` and its size.
#[test]
fn an_x11_clients_own_state_requests_are_answered_by_the_plugin() {
    let Some(path) = xwayland_with_surfaces() else {
        return;
    };
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_tree(real_settings(), Some(path), hooks);
    let xwayland = session.handle.xwayland.clone();
    session.run(move |handle| {
        plugin.attach();
        let display = wait_ready(&xwayland);
        let client = XClient::connect(display);
        let window = client.create_window("plugin asked", "PluginAsked", false);
        client.accept_delete(window);
        client.map(window);
        handle.wait_for_title("plugin asked");
        client.paint(window);
        let node = plugin.wait_window_node();
        let steady = client.size(window);

        // Maximise: a request, and no change until the plugin answers.
        client.net_wm_state(window, 1, MAXIMISED_VERT, Some(MAXIMISED_HORZ));
        plugin.wait_request(node, "maximize", 1);
        thread::sleep(Duration::from_millis(200));
        assert!(
            !client.has_state(window, MAXIMISED_VERT) && !client.has_state(window, MAXIMISED_HORZ),
            "nothing maximises the window until the plugin answers: {:?}",
            client.state_names(window)
        );
        assert_eq!(client.size(window), steady, "the size is the plugin's to change");
        plugin.write(
            node,
            &[
                ("maximised", TreeValue::Bool(true)),
                ("width", TreeValue::Double(640.0)),
                ("height", TreeValue::Double(480.0)),
            ],
        );
        client.wait_for_state(window, MAXIMISED_VERT, true);
        client.wait_for_state(window, MAXIMISED_HORZ, true);
        client.wait_for_size(window, (640, 480));

        client.net_wm_state(window, 0, MAXIMISED_VERT, Some(MAXIMISED_HORZ));
        plugin.wait_request(node, "unmaximize", 1);
        plugin.write(
            node,
            &[
                ("maximised", TreeValue::Bool(false)),
                ("width", TreeValue::Double(300.0)),
                ("height", TreeValue::Double(200.0)),
            ],
        );
        client.wait_for_state(window, MAXIMISED_VERT, false);
        client.wait_for_state(window, MAXIMISED_HORZ, false);
        client.wait_for_size(window, (300, 200));

        // Fullscreen.
        client.net_wm_state(window, 1, FULLSCREEN, None);
        plugin.wait_request(node, "fullscreen", 1);
        thread::sleep(Duration::from_millis(200));
        assert!(!client.has_state(window, FULLSCREEN), "the plugin has not answered yet");
        plugin.write(
            node,
            &[
                ("fullscreen", TreeValue::Bool(true)),
                ("width", TreeValue::Double(1024.0)),
                ("height", TreeValue::Double(768.0)),
            ],
        );
        client.wait_for_state(window, FULLSCREEN, true);
        client.wait_for_size(window, (1024, 768));
        client.net_wm_state(window, 0, FULLSCREEN, None);
        plugin.wait_request(node, "unfullscreen", 1);
        plugin.write(
            node,
            &[
                ("fullscreen", TreeValue::Bool(false)),
                ("width", TreeValue::Double(300.0)),
                ("height", TreeValue::Double(200.0)),
            ],
        );
        client.wait_for_state(window, FULLSCREEN, false);
        client.wait_for_size(window, (300, 200));

        // Iconify.
        client.wm_change_state(window, 3);
        plugin.wait_request(node, "minimize", 1);
        thread::sleep(Duration::from_millis(200));
        assert!(!client.has_state(window, HIDDEN), "the plugin has not answered yet");
        plugin.write(node, &[("minimised", TreeValue::Bool(true))]);
        client.wait_for_state(window, HIDDEN, true);
        client.wm_change_state(window, 1);
        plugin.wait_request(node, "unminimize", 1);
        plugin.write(node, &[("minimised", TreeValue::Bool(false))]);
        client.wait_for_state(window, HIDDEN, false);

        // Activate: another request, which the plugin hears again on top of the one the map made.
        let activations = plugin.requests(node).iter().filter(|name| **name == "activate").count();
        client.root_message(window, "_NET_ACTIVE_WINDOW", [1, 0, 0, 0, 0]);
        plugin.wait_request(node, "activate", activations + 1);

        // Close: the plugin hears a request, and the client is asked nothing until the plugin calls `close`.
        client.root_message(window, "_NET_CLOSE_WINDOW", [1, 0, 0, 0, 0]);
        plugin.wait_request(node, "close", 1);
        plugin.call(node, "close");
        client.wait_for_delete(window);
    });
}

/// With no plugin holding the tree the compositor's record decides, and applies what the client asked for: its
/// `_NET_WM_STATE` and its size follow the request, and the client can leave the state again.
#[test]
fn without_a_plugin_an_x11_clients_own_state_requests_are_applied_by_the_fallback() {
    let Some(path) = xwayland_with_surfaces() else {
        return;
    };
    let session = Session::start(real_settings(), Some(path));
    let xwayland = session.handle.xwayland.clone();
    session.run(move |handle| {
        let display = wait_ready(&xwayland);
        let client = XClient::connect(display);
        let window = client.create_window("fallback asked", "FallbackAsked", false);
        client.accept_delete(window);
        client.map(window);
        handle.wait_for_title("fallback asked");
        client.paint(window);
        let floating = client.size(window);

        client.net_wm_state(window, 1, MAXIMISED_VERT, Some(MAXIMISED_HORZ));
        client.wait_for_state(window, MAXIMISED_VERT, true);
        client.wait_for_state(window, MAXIMISED_HORZ, true);
        client.wait_until("a size larger than the floating one", |client| {
            let (width, height) = client.size(window);
            width > floating.0 && height > floating.1
        });
        client.net_wm_state(window, 0, MAXIMISED_VERT, Some(MAXIMISED_HORZ));
        client.wait_for_state(window, MAXIMISED_VERT, false);
        client.wait_for_state(window, MAXIMISED_HORZ, false);
        client.wait_for_size(window, floating);

        client.net_wm_state(window, 1, FULLSCREEN, None);
        client.wait_for_state(window, FULLSCREEN, true);
        client.wait_until("a size larger than the floating one", |client| {
            let (width, height) = client.size(window);
            width > floating.0 && height > floating.1
        });
        client.net_wm_state(window, 0, FULLSCREEN, None);
        client.wait_for_state(window, FULLSCREEN, false);
        client.wait_for_size(window, floating);

        client.wm_change_state(window, 3);
        client.wait_for_state(window, HIDDEN, true);
        client.wm_change_state(window, 1);
        client.wait_for_state(window, HIDDEN, false);

        // `_NET_CLOSE_WINDOW` is the window's own `WM_DELETE_WINDOW`.
        client.root_message(window, "_NET_CLOSE_WINDOW", [1, 0, 0, 0, 0]);
        client.wait_for_delete(window);
    });
}

/// The window manager says it understands the root-window messages Smithay does not decode, a window has no frame,
/// and `_NET_MOVERESIZE_WINDOW` places a window as the record places any window.
#[test]
fn an_x11_client_can_move_and_resize_itself_and_ask_for_its_frame() {
    let Some(path) = xwayland_with_surfaces() else {
        return;
    };
    let session = Session::start(real_settings(), Some(path));
    let xwayland = session.handle.xwayland.clone();
    session.run(move |handle| {
        let display = wait_ready(&xwayland);
        let client = XClient::connect(display);
        client.wait_until("the three messages in _NET_SUPPORTED", |client| {
            let supported = client.supported();
            [
                "_NET_CLOSE_WINDOW",
                "_NET_MOVERESIZE_WINDOW",
                "_NET_REQUEST_FRAME_EXTENTS",
            ]
            .iter()
            .all(|name| supported.contains(&client.atom(name)))
        });
        let window = client.create_window("moved", "Moved", false);
        client.root_message(window, "_NET_REQUEST_FRAME_EXTENTS", [0; 5]);
        client.wait_until("the answer to _NET_REQUEST_FRAME_EXTENTS", |client| {
            client.frame_extents(window) == Some(vec![0, 0, 0, 0])
        });
        client.map(window);
        handle.wait_for_title("moved");
        client.paint(window);

        // Flags: x, y, width and height are all valid; the gravity is the default.
        let flags = (1 << 8) | (1 << 9) | (1 << 10) | (1 << 11);
        client.root_message(window, "_NET_MOVERESIZE_WINDOW", [flags, 120, 90, 400, 300]);
        client.wait_for_size(window, (400, 300));
        client.wait_until("the position 120,90", |client| client.position(window) == (120, 90));

        // Only the size is flagged, so the position is left where it is.
        client.root_message(window, "_NET_MOVERESIZE_WINDOW", [1 << 10 | 1 << 11, 0, 0, 500, 350]);
        client.wait_for_size(window, (500, 350));
        assert_eq!(client.position(window), (120, 90), "an unflagged field is not asked");
    });
}

/// What xterm does: map at a placeholder 1x1 and ask for the real size once mapped. The client waits for the answer, so
/// a window manager that does not grant the size leaves the window 1x1 for good.
const XT_REAL_SIZE: (u16, u16) = (640, 400);

/// ICCCM 4.1.5: a client's `ConfigureRequest` on a window that is mapped is answered, and a floating window is granted
/// the size it asks for. With no plugin the record decides.
#[test]
fn an_xt_client_that_asks_for_its_size_after_mapping_is_granted_it_without_a_plugin() {
    let Some(path) = display_path() else {
        return;
    };
    let session = Session::start(real_settings(), Some(path));
    let xwayland = session.handle.xwayland.clone();
    session.run(move |handle| {
        let display = wait_ready(&xwayland);
        let client = XClient::connect(display);
        let window = client.create_window_sized("xt", "XTerm", false, (1, 1));
        client.set_xt_hints(window);
        client.map(window);
        handle.wait_for_title("xt");
        client.drain_events();
        client.request_size(window, XT_REAL_SIZE);
        client.wait_for_configure_size(window, XT_REAL_SIZE);
        client.wait_for_size(window, XT_REAL_SIZE);
        handle.wait_for(|snapshot| {
            snapshot
                .windows()
                .any(|window| window.title == "xt" && window.geometry.width == u32::from(XT_REAL_SIZE.0))
        });
    });
}

/// The same request while the plugin host holds the tree and the window has no node yet: the window draws nothing at 1x1, so
/// it has no node for the plugin to place, and nothing but the compositor can grant it the size it needs to draw.
#[test]
fn an_xt_client_that_has_not_drawn_yet_is_granted_its_size_while_a_plugin_holds_the_tree() {
    let Some(path) = xwayland_with_surfaces() else {
        return;
    };
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_tree(real_settings(), Some(path), hooks);
    let xwayland = session.handle.xwayland.clone();
    session.run(move |handle| {
        plugin.attach();
        let display = wait_ready(&xwayland);
        let client = XClient::connect(display);
        let window = client.create_window_sized("xt unpainted", "XTerm", false, (1, 1));
        client.set_xt_hints(window);
        client.map(window);
        handle.wait_for_title("xt unpainted");
        client.drain_events();
        client.request_size(window, XT_REAL_SIZE);
        client.wait_for_configure_size(window, XT_REAL_SIZE);
        client.wait_for_size(window, XT_REAL_SIZE);
    });
}

/// The plugin places a window it has a node for, and a floating window's own request for a size is still granted: the
/// plugin keeps the position and the node follows the size the client now draws at.
#[test]
fn a_floating_x11_window_is_granted_the_size_it_asks_for_while_a_plugin_holds_the_tree() {
    let Some(path) = xwayland_with_surfaces() else {
        return;
    };
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_tree(real_settings(), Some(path), hooks);
    let xwayland = session.handle.xwayland.clone();
    session.run(move |handle| {
        plugin.attach();
        let display = wait_ready(&xwayland);
        let client = XClient::connect(display);
        let window = client.create_window_sized("xt placed", "XTerm", false, (1, 1));
        client.set_xt_hints(window);
        client.map(window);
        handle.wait_for_title("xt placed");
        client.paint(window);
        let node = plugin.wait_window_node();
        plugin.write(
            node,
            &[
                ("x", TreeValue::Double(40.0)),
                ("y", TreeValue::Double(30.0)),
                ("width", TreeValue::Double(1.0)),
                ("height", TreeValue::Double(1.0)),
            ],
        );
        client.drain_events();
        client.request_size(window, XT_REAL_SIZE);
        client.wait_for_configure_size(window, XT_REAL_SIZE);
        client.wait_for_size(window, XT_REAL_SIZE);
        client.paint(window);
        assert_eq!(client.position(window), (40, 30), "the plugin's position is kept");
    });
}

/// A window the plugin has maximised is not granted a size of its own: the client is still told, by a `ConfigureNotify`
/// with the geometry it has, that its request was not granted.
#[test]
fn a_request_the_plugin_does_not_grant_is_answered_with_the_geometry_the_window_has() {
    let Some(path) = xwayland_with_surfaces() else {
        return;
    };
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_tree(real_settings(), Some(path), hooks);
    let xwayland = session.handle.xwayland.clone();
    session.run(move |handle| {
        plugin.attach();
        let display = wait_ready(&xwayland);
        let client = XClient::connect(display);
        let window = client.create_window("xt denied", "XTerm", false);
        client.map(window);
        handle.wait_for_title("xt denied");
        client.paint(window);
        let node = plugin.wait_window_node();
        plugin.write(
            node,
            &[
                ("maximised", TreeValue::Bool(true)),
                ("width", TreeValue::Double(800.0)),
                ("height", TreeValue::Double(600.0)),
            ],
        );
        client.wait_for_size(window, (800, 600));
        client.drain_events();
        client.request_size(window, XT_REAL_SIZE);
        client.wait_for_configure_size(window, (800, 600));
        thread::sleep(Duration::from_millis(200));
        assert_eq!(
            client.size(window),
            (800, 600),
            "a maximised window keeps the plugin's size"
        );
    });
}

/// A request made before the window maps is applied too: nothing manages the window yet, and the request is what the
/// client is waiting on.
#[test]
fn a_size_asked_for_before_the_window_maps_is_granted() {
    let Some(path) = display_path() else {
        return;
    };
    let session = Session::start(real_settings(), Some(path));
    let xwayland = session.handle.xwayland.clone();
    session.run(move |_handle| {
        let display = wait_ready(&xwayland);
        let client = XClient::connect(display);
        let window = client.create_window_sized("xt early", "XTerm", false, (1, 1));
        client.set_xt_hints(window);
        client.request_size(window, XT_REAL_SIZE);
        client.wait_for_configure_size(window, XT_REAL_SIZE);
        client.wait_for_size(window, XT_REAL_SIZE);
    });
}

/// A dialog maps below the minimum size its hints name, as a toolkit that sizes its dialog after it maps does, and
/// asks for a size that holds the minimum: it is granted it, while the plugin host holds the tree.
#[test]
fn an_x11_dialog_with_a_minimum_size_is_granted_the_size_it_asks_for() {
    let Some(path) = xwayland_with_surfaces() else {
        return;
    };
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_tree(real_settings(), Some(path), hooks);
    let xwayland = session.handle.xwayland.clone();
    session.run(move |handle| {
        plugin.attach();
        let display = wait_ready(&xwayland);
        let client = XClient::connect(display);
        let parent = client.create_window("dialog parent", "Parent", false);
        client.map(parent);
        handle.wait_for_title("dialog parent");
        client.paint(parent);
        let dialog = client.create_window_sized("a dialog", "Dialog", false, (100, 80));
        client.set_dialog_hints(dialog, parent, (400, 300));
        client.map(dialog);
        handle.wait_for_title("a dialog");
        client.drain_events();
        client.request_size(dialog, (420, 320));
        client.wait_for_configure_size(dialog, (420, 320));
        client.wait_for_size(dialog, (420, 320));
    });
}

/// The integer settings an XSETTINGS property holds, by name.
///
/// The property is the format of the XSETTINGS specification: a byte-order mark, a serial, a count, and each setting
/// as a type, a name padded to four bytes, a change serial and a value. Strings and colours are skipped over, so an
/// integer after them is still found.
fn xsettings_integers(property: &[u8]) -> Vec<(String, i32)> {
    let little = property.first() == Some(&0);
    let word = |at: usize| -> Option<u32> {
        let bytes: [u8; 4] = property.get(at..at + 4)?.try_into().ok()?;
        Some(if little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    };
    let half = |at: usize| -> Option<u16> {
        let bytes: [u8; 2] = property.get(at..at + 2)?.try_into().ok()?;
        Some(if little {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    };
    let pad = |length: usize| (length + 3) & !3;
    let mut found = Vec::new();
    let Some(count) = word(8) else {
        return found;
    };
    let mut at = 12;
    for _ in 0..count {
        let (Some(kind), Some(length)) = (property.get(at).copied(), half(at + 2)) else {
            break;
        };
        let length = usize::from(length);
        let Some(name) = property.get(at + 4..at + 4 + length) else {
            break;
        };
        let name = String::from_utf8_lossy(name).into_owned();
        // Past the name, the change serial, then the value.
        let value = at + 4 + pad(length) + 4;
        match kind {
            0 => {
                let Some(raw) = word(value) else {
                    break;
                };
                found.push((name, i32::from_ne_bytes(raw.to_ne_bytes())));
                at = value + 4;
            }
            1 => {
                let Some(text) = word(value) else {
                    break;
                };
                at = value + 4 + pad(text as usize);
            }
            _ => at = value + 8,
        }
    }
    found
}

impl XClient {
    /// The integer XSETTINGS the display publishes now, or none while nothing owns `_XSETTINGS_S0`.
    fn xsettings(&self) -> Vec<(String, i32)> {
        let atom = |name: &str| {
            self.connection
                .intern_atom(false, name.as_bytes())
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .map(|reply| reply.atom)
        };
        let (Some(selection), Some(settings)) = (atom("_XSETTINGS_S0"), atom("_XSETTINGS_SETTINGS")) else {
            return Vec::new();
        };
        let owner = self
            .connection
            .get_selection_owner(selection)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map_or(0, |reply| reply.owner);
        if owner == 0 {
            return Vec::new();
        }
        self.connection
            .get_property(false, owner, settings, settings, 0, 4096)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map(|reply| xsettings_integers(&reply.value))
            .unwrap_or_default()
    }

    /// Waits until the published integer `name` has `wanted` as its value, and returns every integer then.
    fn wait_for_setting(&self, name: &str, wanted: i32) -> Vec<(String, i32)> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let settings = self.xsettings();
            if settings
                .iter()
                .any(|(setting, value)| setting == name && *value == wanted)
            {
                return settings;
            }
            assert!(
                Instant::now() < deadline,
                "the display never published {name} = {wanted}; it publishes {settings:?}"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}

/// A session on an output composed at twice its mode: Xwayland's client is given a scale of two, so an X11 window of
/// 300x200 pixels is 150x100 logical pixels, the client is configured in its own pixels, and the settings every
/// toolkit reads say to draw twice the pixels.
#[test]
fn an_output_composed_at_twice_its_mode_scales_the_x11_client() {
    let Some(path) = display_path() else {
        return;
    };
    let mut backend = Headless::new();
    backend
        .resize_supersampled(OutputId::new(0), DEFAULT_MODE, Scale::IDENTITY, Scale::integral(2))
        .expect("the default output takes a factor of two");
    let session = Session::start_on(backend, real_settings(), Some(path), TreeHooks::default());
    let xwayland = session.handle.xwayland.clone();
    session.run(move |handle| {
        let display = wait_ready(&xwayland);
        let client = XClient::connect(display);
        let settings = client.wait_for_setting("Gdk/WindowScalingFactor", 2);
        assert!(
            settings.contains(&("Xft/DPI".to_owned(), 192 * 1024)),
            "the DPI is the 96 a toolkit assumes times the scale: {settings:?}"
        );
        assert!(
            settings.contains(&("Gdk/UnscaledDPI".to_owned(), 96 * 1024)),
            "{settings:?}"
        );

        let window = client.create_window("supersampled", "Supersampled", false);
        client.map(window);
        let managed = handle.wait_for_title("supersampled");
        assert_eq!(
            (managed.geometry.width, managed.geometry.height),
            (150, 100),
            "300x200 X pixels at two per logical pixel are 150x100 logical pixels"
        );
        let configure = client.configured(window).expect("the client is configured");
        assert_eq!(
            (i32::from(configure.width), i32::from(configure.height)),
            (300, 200),
            "the client is configured in its own pixels"
        );
        assert_eq!(
            (i32::from(configure.x), i32::from(configure.y)),
            (managed.geometry.x * 2, managed.geometry.y * 2),
            "and told where it is in them"
        );
    });
}

/// Xwayland's client follows the outputs while the session runs: an output that appears at a scale of two raises the
/// settings, and one that goes takes them away again instead of leaving the old values on the root window.
#[test]
fn the_x11_client_scale_follows_the_outputs_while_the_session_runs() {
    let Some(path) = display_path() else {
        return;
    };
    let backend = Headless::new();
    let outputs = backend.handle();
    let session = Session::start_on(backend, real_settings(), Some(path), TreeHooks::default());
    let xwayland = session.handle.xwayland.clone();
    session.run(move |handle| {
        let display = wait_ready(&xwayland);
        let client = XClient::connect(display);
        // One output at a scale of one asks nothing of X11 clients, so nothing is published.
        assert!(client.xsettings().is_empty(), "no scale, no settings");

        outputs
            .connect_output("HEADLESS-2", DEFAULT_MODE, Scale::integral(2))
            .expect("a second output");
        client.wait_for_setting("Gdk/WindowScalingFactor", 2);

        // The output goes; the property is replaced by an empty list, not left holding the scale it had.
        let second = handle
            .wait_for(|snapshot| snapshot.outputs().len() == 2)
            .outputs()
            .iter()
            .copied()
            .find(|id| *id != OutputId::new(0))
            .expect("the second output");
        outputs.disconnect_output(second);
        let deadline = Instant::now() + TIMEOUT;
        while !client.xsettings().is_empty() {
            assert!(
                Instant::now() < deadline,
                "the scale was never taken back; the display publishes {:?}",
                client.xsettings()
            );
            thread::sleep(Duration::from_millis(10));
        }
    });
}

/// `KEY_A` and `BTN_LEFT` from `linux/input-event-codes.h`. An X server numbers a key 8 above its evdev code, and calls
/// the left button 1.
const KEY_A: u32 = 30;
const BTN_LEFT: u32 = 0x110;
const X_KEY_A: u8 = 38;
const X_BUTTON_LEFT: u8 = 1;

/// What a toolkit asks of its window to be typed into and clicked on, and what it reads back about the focus.
impl XClient {
    /// Selects the window's key, button and focus events on top of the ones it was created with.
    fn listen_for_input(&self, window: u32) {
        self.connection
            .change_window_attributes(
                window,
                &ChangeWindowAttributesAux::new().event_mask(
                    EventMask::STRUCTURE_NOTIFY
                        | EventMask::EXPOSURE
                        | EventMask::PROPERTY_CHANGE
                        | EventMask::KEY_PRESS
                        | EventMask::BUTTON_PRESS
                        | EventMask::FOCUS_CHANGE,
                ),
            )
            .expect("an event mask request");
        self.connection.flush().expect("the request reaches the server");
    }

    /// The window the X server gives the keyboard to.
    fn input_focus(&self) -> u32 {
        self.connection
            .get_input_focus()
            .expect("a focus request")
            .reply()
            .expect("the focus")
            .focus
    }

    /// The root window's `_NET_ACTIVE_WINDOW`, or 0 when it names no window.
    fn active_window(&self) -> u32 {
        self.connection
            .get_property(
                false,
                self.root,
                self.atom("_NET_ACTIVE_WINDOW"),
                AtomEnum::WINDOW,
                0,
                1,
            )
            .expect("a property request")
            .reply()
            .expect("a property")
            .value32()
            .and_then(|mut windows| windows.next())
            .unwrap_or(0)
    }

    /// Waits until the X server's focus and `_NET_ACTIVE_WINDOW` both name `window`, and fails with what they named.
    #[track_caller]
    fn wait_for_focus(&self, window: u32) {
        let deadline = Instant::now() + TIMEOUT;
        while (self.input_focus(), self.active_window()) != (window, window) {
            assert!(
                Instant::now() < deadline,
                "the X focus never moved to {window:#x}: the input focus is {:#x} and _NET_ACTIVE_WINDOW is {:#x}",
                self.input_focus(),
                self.active_window()
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Waits for an event `wanted` picks, and fails with `what` and every event the client heard instead.
    #[track_caller]
    fn wait_for_event(&self, what: &str, wanted: impl Fn(&Event) -> bool) {
        let mut heard = Vec::new();
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            while let Some(event) = self.connection.poll_for_event().expect("an event") {
                if wanted(&event) {
                    return;
                }
                heard.push(describe(&event));
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("the client never heard {what}; it heard {heard:#?}");
    }
}

/// An input or focus event as the window it was for and what it says, which is what a failure has to show; any other
/// event by its kind.
fn describe(event: &Event) -> String {
    match event {
        Event::KeyPress(key) => format!("KeyPress {} on {:#x}", key.detail, key.event),
        Event::ButtonPress(button) => format!("ButtonPress {} on {:#x}", button.detail, button.event),
        Event::FocusIn(focus) => format!("FocusIn on {:#x}", focus.event),
        Event::FocusOut(focus) => format!("FocusOut on {:#x}", focus.event),
        other => format!("{other:?}"),
    }
}

impl SessionHandle {
    /// Presses and releases a key on the session's keyboard.
    fn tap_key(&self, keycode: u32) {
        for pressed in [true, false] {
            self.control.inject_input(InputEvent::Key {
                device: DeviceId::VIRTUAL,
                keycode,
                pressed,
            });
        }
    }

    /// Moves the pointer to the middle of `window` once it is drawn, and clicks the left button there.
    fn click_middle_of(&self, window: &ObservedWindow) {
        self.wait_drawn(window);
        let geometry = window.geometry;
        let middle = |start: i32, length: u32| start + i32::try_from(length / 2).expect("a length that fits");
        self.control.inject_input(InputEvent::PointerMotion {
            device: DeviceId::VIRTUAL,
            output: OutputId::new(0),
            position: Point {
                x: middle(geometry.x, geometry.width),
                y: middle(geometry.y, geometry.height),
            },
        });
        for pressed in [true, false] {
            self.control.inject_input(InputEvent::PointerButton {
                device: DeviceId::VIRTUAL,
                button: BTN_LEFT,
                pressed,
            });
        }
    }

    /// Waits until the window titled `title` holds the session's keyboard focus.
    fn wait_for_focused(&self, title: &str) -> ObservedWindow {
        let wanted = title.to_owned();
        self.wait_for(move |snapshot| {
            snapshot
                .windows()
                .any(|window| window.title == wanted && window.focused)
        })
        .windows()
        .find(|window| window.title == title)
        .cloned()
        .expect("the window the predicate found")
    }
}

/// An X11 window the session focuses holds the X server's input focus and is the root's `_NET_ACTIVE_WINDOW`, so the
/// keys typed on the session reach it; a click on it reaches it, also where a window that mapped later overlaps it on
/// the X root; and the X focus follows the session's from one X11 window to another and back.
#[test]
fn an_x11_window_the_session_focuses_gets_the_keys_and_the_clicks_on_it() {
    // The failure this prevents (gnoblin-9ie6, the 2026-12-03 human-input run): the session's keyboard focus moved to
    // an X11 window's surface, but the X server was never told (no `SetInputFocus`, no `WM_TAKE_FOCUS`), so
    // `_NET_ACTIVE_WINDOW` stayed 0x0 and the keys reached no X11 window; and the X server kept its windows stacked in
    // the order they mapped, so a click on a window drawn on top went to the one under it.
    let Some(path) = xwayland_with_surfaces() else {
        return;
    };
    let session = Session::start(real_settings(), Some(path));
    let xwayland = session.handle.xwayland.clone();
    session.run(move |handle| {
        let display = wait_ready(&xwayland);
        let client = XClient::connect(display);
        let first = client.create_window("first focus window", "FirstFocus", false);
        client.listen_for_input(first);
        client.map(first);
        let first_managed = handle.wait_for_focused("first focus window");
        client.paint(first);
        client.wait_for_focus(first);

        handle.tap_key(KEY_A);
        client.wait_for_event(
            "`a` typed on the session, on the focused window",
            |event| matches!(event, Event::KeyPress(key) if key.event == first && key.detail == X_KEY_A),
        );

        handle.click_middle_of(&first_managed);
        client.wait_for_event("the left button pressed on the window", |event| {
            matches!(event, Event::ButtonPress(button) if button.event == first && button.detail == X_BUTTON_LEFT)
        });

        // A second window takes the focus when it maps, and the X focus goes with it.
        let second = client.create_window("second focus window", "SecondFocus", false);
        client.listen_for_input(second);
        client.map(second);
        handle.wait_for_focused("second focus window");
        client.paint(second);
        client.wait_for_focus(second);

        // The session gives the first window the keyboard back, and the X focus and the keys follow.
        assert_eq!(
            handle.control.focus(first_managed.id),
            Some(true),
            "the session focuses the first window"
        );
        client.wait_for_focus(first);
        handle.tap_key(KEY_A);
        client.wait_for_event(
            "`a` typed on the session after the focus came back",
            |event| matches!(event, Event::KeyPress(key) if key.event == first && key.detail == X_KEY_A),
        );

        // The first window is raised with the focus. Where it overlaps the second, which mapped over it on the X root
        // and so stays above it there unless the X server is told otherwise, a click on it is still its own.
        let snapshot = handle.windows();
        let titled = |title: &str| {
            snapshot
                .windows()
                .find(|window| window.title == title)
                .cloned()
                .expect("the window by its title")
        };
        let (first_now, second_now) = (titled("first focus window"), titled("second focus window"));
        assert_eq!(
            snapshot.stacking().first(),
            Some(&first_now.id),
            "the focused window is drawn on top"
        );
        let middle = |rect: gnoblin_types::Rect| {
            (
                rect.x + i32::try_from(rect.width / 2).expect("a width that fits"),
                rect.y + i32::try_from(rect.height / 2).expect("a height that fits"),
            )
        };
        let (x, y) = middle(first_now.geometry);
        let under = second_now.geometry;
        let inside = |start: i32, length: u32, at: i32| {
            at >= start && at < start + i32::try_from(length).expect("a length that fits")
        };
        assert!(
            inside(under.x, under.width, x) && inside(under.y, under.height, y),
            "the click at ({x}, {y}) is where the two windows overlap: the first is at {:?}, the second at {:?}",
            first_now.geometry,
            under
        );
        handle.click_middle_of(&first_now);
        client.wait_for_event("the left button pressed on the raised first window", |event| {
            matches!(event, Event::ButtonPress(button) if button.event == first && button.detail == X_BUTTON_LEFT)
        });
    });
}

/// The same while the plugin host holds the tree: the window the plugin focuses gets the X focus and the keys, and the window it
/// stacks on top gets the click where the two overlap.
#[test]
fn an_x11_window_the_plugin_focuses_and_raises_gets_the_keys_and_the_clicks_on_it() {
    let Some(path) = xwayland_with_surfaces() else {
        return;
    };
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_tree(real_settings(), Some(path), hooks);
    let xwayland = session.handle.xwayland.clone();
    session.run(move |handle| {
        plugin.attach();
        let display = wait_ready(&xwayland);
        let client = XClient::connect(display);
        let lower = client.create_window("lower plugin window", "LowerPlugin", false);
        client.listen_for_input(lower);
        client.map(lower);
        handle.wait_for_title("lower plugin window");
        client.paint(lower);
        let lower_node = plugin.wait_window_node();
        let upper = client.create_window("upper plugin window", "UpperPlugin", false);
        client.listen_for_input(upper);
        client.map(upper);
        handle.wait_for_title("upper plugin window");
        client.paint(upper);
        let upper_node = *plugin
            .wait_window_nodes(2)
            .iter()
            .find(|node| **node != lower_node)
            .expect("the second window's node");

        // The plugin gives the lower window the keyboard.
        let seat = plugin.wait_seat_node();
        plugin.write(seat, &[("focus", TreeValue::Node(Some(lower_node)))]);
        client.wait_for_focus(lower);
        handle.tap_key(KEY_A);
        client.wait_for_event(
            "`a` typed on the window the plugin focused",
            |event| matches!(event, Event::KeyPress(key) if key.event == lower && key.detail == X_KEY_A),
        );

        // The plugin stacks the lower window over the upper one; a click where they overlap is the lower one's.
        let root = plugin.root();
        plugin.stack(root, &[upper_node, lower_node]);
        let snapshot = handle.wait_for(|snapshot| {
            snapshot.windows().any(|window| window.title == "lower plugin window")
                && snapshot.stacking().first()
                    == snapshot
                        .windows()
                        .find(|window| window.title == "lower plugin window")
                        .map(|window| &window.id)
        });
        let lower_now = snapshot
            .windows()
            .find(|window| window.title == "lower plugin window")
            .cloned()
            .expect("the lower window");
        handle.click_middle_of(&lower_now);
        client.wait_for_event("the left button pressed on the window the plugin raised", |event| {
            matches!(event, Event::ButtonPress(button) if button.event == lower && button.detail == X_BUTTON_LEFT)
        });
    });
}

/// `BTN_MIDDLE` from `linux/input-event-codes.h`, which an X server calls button 2.
const BTN_MIDDLE: u32 = 0x112;
const X_BUTTON_MIDDLE: u8 = 2;

/// The pointer events a toolkit reads to select text with a drag and to paste with the middle button.
impl XClient {
    /// Selects the window's button, motion-with-a-button-held and focus events on top of the ones it was created with.
    fn listen_for_pointer(&self, window: u32) {
        self.connection
            .change_window_attributes(
                window,
                &ChangeWindowAttributesAux::new().event_mask(
                    EventMask::STRUCTURE_NOTIFY
                        | EventMask::EXPOSURE
                        | EventMask::PROPERTY_CHANGE
                        | EventMask::BUTTON_PRESS
                        | EventMask::BUTTON_RELEASE
                        | EventMask::BUTTON_MOTION
                        | EventMask::FOCUS_CHANGE,
                ),
            )
            .expect("an event mask request");
        self.connection.flush().expect("the request reaches the server");
    }

    /// Every button and motion event the client hears up to and including the one `last` picks, which fails the test
    /// with `what` and the events heard when it never comes.
    #[track_caller]
    fn pointer_events_until(&self, what: &str, last: impl Fn(&Event) -> bool) -> Vec<Event> {
        let mut heard = Vec::new();
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            while let Some(event) = self.connection.poll_for_event().expect("an event") {
                let done = last(&event);
                if matches!(
                    event,
                    Event::ButtonPress(_) | Event::ButtonRelease(_) | Event::MotionNotify(_)
                ) {
                    heard.push(event);
                }
                if done {
                    return heard;
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!(
            "the client never heard {what}; it heard {:#?}",
            heard.iter().map(describe_pointer).collect::<Vec<_>>()
        );
    }
}

/// A button or motion event as its kind, button and place in its window, which is what the drag test compares.
fn describe_pointer(event: &Event) -> String {
    match event {
        Event::ButtonPress(press) => format!("press {} at ({}, {})", press.detail, press.event_x, press.event_y),
        Event::ButtonRelease(release) => format!(
            "release {} at ({}, {})",
            release.detail, release.event_x, release.event_y
        ),
        Event::MotionNotify(motion) => format!("motion at ({}, {})", motion.event_x, motion.event_y),
        other => describe(other),
    }
}

impl SessionHandle {
    /// Waits until `window` is drawn, so the pointer over it finds its surface.
    fn wait_drawn(&self, window: &ObservedWindow) {
        let deadline = Instant::now() + TIMEOUT;
        while !matches!(self.control.drawn_node(window.id), Some(Some(_))) {
            assert!(Instant::now() < deadline, "the window {} was never drawn", window.title);
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Moves the pointer to `offset` from the top left corner of `window`.
    fn point_into(&self, window: &ObservedWindow, offset: (i32, i32)) {
        self.control.inject_input(InputEvent::PointerMotion {
            device: DeviceId::VIRTUAL,
            output: OutputId::new(0),
            position: Point {
                x: window.geometry.x + offset.0,
                y: window.geometry.y + offset.1,
            },
        });
    }

    fn button(&self, button: u32, pressed: bool) {
        self.control.inject_input(InputEvent::PointerButton {
            device: DeviceId::VIRTUAL,
            button,
            pressed,
        });
    }
}

/// An X11 client hears a click where the pointer is, a drag that selects text as one press, its moves and one release
/// where the pointer is, and a middle click in another X11 window pastes the text the drag selected.
#[test]
fn an_x11_client_hears_a_click_and_a_drag_where_they_are_and_a_middle_click_pastes_its_selection() {
    // The failure this prevents (gnoblin-9ie6, the 2026-12-03 human-input run): every pointer move reached Xwayland as a
    // position and then, in a frame of its own, its vector, which Xwayland applied as a second move. An X11 client heard
    // its presses at points the pointer never was, so a click missed, a drag selected the wrong text and the middle
    // click pasted somewhere else.
    let Some(path) = xwayland_with_surfaces() else {
        return;
    };
    let session = Session::start(real_settings(), Some(path));
    let xwayland = session.handle.xwayland.clone();
    session.run(move |handle| {
        let display = wait_ready(&xwayland);
        let selecting = XClient::connect(display);
        let source = selecting.create_window("selecting window", "Selecting", false);
        selecting.listen_for_pointer(source);
        selecting.map(source);
        let source_managed = handle.wait_for_focused("selecting window");
        selecting.paint(source);
        handle.wait_drawn(&source_managed);

        // A click, after a move from elsewhere on the window.
        handle.point_into(&source_managed, (250, 170));
        handle.point_into(&source_managed, (40, 30));
        handle.button(BTN_LEFT, true);
        handle.button(BTN_LEFT, false);
        let click = selecting.pointer_events_until(
            "the click's release",
            |event| matches!(event, Event::ButtonRelease(release) if release.detail == X_BUTTON_LEFT),
        );
        let presses: Vec<String> = click
            .iter()
            .filter(|event| matches!(event, Event::ButtonPress(_) | Event::ButtonRelease(_)))
            .map(describe_pointer)
            .collect();
        assert_eq!(
            presses,
            ["press 1 at (40, 30)", "release 1 at (40, 30)"],
            "the click is one press and one release where the pointer is"
        );

        // A drag that selects: press, move with the button held, release further on.
        handle.button(BTN_LEFT, true);
        handle.point_into(&source_managed, (100, 60));
        handle.point_into(&source_managed, (160, 90));
        handle.button(BTN_LEFT, false);
        let drag = selecting.pointer_events_until(
            "the drag's release",
            |event| matches!(event, Event::ButtonRelease(release) if release.detail == X_BUTTON_LEFT),
        );
        let described: Vec<String> = drag.iter().map(describe_pointer).collect();
        assert_eq!(
            described,
            [
                "press 1 at (40, 30)",
                "motion at (100, 60)",
                "motion at (160, 90)",
                "release 1 at (160, 90)"
            ],
            "the drag is heard where the pointer went"
        );
        let Some(Event::ButtonRelease(release)) = drag.last() else {
            unreachable!("the events end with the release");
        };
        // The client owns PRIMARY with the text it selected, as a terminal does at the end of a drag.
        let primary = u32::from(AtomEnum::PRIMARY);
        selecting
            .connection
            .set_selection_owner(source, primary, release.time)
            .expect("a selection owner request");
        selecting.connection.flush().expect("the request reaches the server");
        assert_eq!(
            selecting
                .connection
                .get_selection_owner(primary)
                .expect("an owner request")
                .reply()
                .expect("the owner")
                .owner,
            source,
            "the selecting window owns PRIMARY"
        );

        // A second X11 client's window takes the focus, and a middle click on it asks for PRIMARY.
        let pasting = XClient::connect(display);
        let target = pasting.create_window("pasting window", "Pasting", false);
        pasting.listen_for_pointer(target);
        pasting.map(target);
        let target_managed = handle.wait_for_focused("pasting window");
        pasting.paint(target);
        handle.wait_drawn(&target_managed);

        // The selecting client answers the request.
        let text = b"selected by a drag";
        let utf8 = selecting.atom("UTF8_STRING");
        let pasted = middle_click_paste(handle, &pasting, &target_managed, target, |heard| {
            while let Some(event) = selecting.connection.poll_for_event().expect("an event") {
                if let Event::SelectionRequest(request) = event {
                    let property = if request.target == utf8 {
                        selecting
                            .connection
                            .change_property8(PropMode::REPLACE, request.requestor, request.property, utf8, text)
                            .expect("a property");
                        request.property
                    } else {
                        x11rb::NONE
                    };
                    let notify = SelectionNotifyEvent {
                        response_type: SELECTION_NOTIFY_EVENT,
                        sequence: 0,
                        time: request.time,
                        requestor: request.requestor,
                        selection: request.selection,
                        target: request.target,
                        property,
                    };
                    selecting
                        .connection
                        .send_event(false, request.requestor, EventMask::NO_EVENT, notify)
                        .expect("a selection notify");
                    selecting.connection.flush().expect("the answer reaches the server");
                    heard.push(format!(
                        "selecting: a request for {:#x} from {:#x}",
                        request.target, request.requestor
                    ));
                } else {
                    heard.push(format!("selecting: {}", describe(&event)));
                }
            }
        });
        assert_eq!(
            String::from_utf8_lossy(&pasted),
            String::from_utf8_lossy(text),
            "the middle click pastes the text the drag selected"
        );
    });
}

/// Middle-clicks `target` (the X11 window `window` of `pasting`) and pastes PRIMARY into it as a terminal does: it asks for
/// `UTF8_STRING` at the time of the press and reads the property it is given. `serve` runs while the paste is waiting, for
/// whichever client owns the selection to answer, and notes what it heard for the failure message.
#[track_caller]
fn middle_click_paste(
    handle: &SessionHandle,
    pasting: &XClient,
    target: &ObservedWindow,
    window: u32,
    mut serve: impl FnMut(&mut Vec<String>),
) -> Vec<u8> {
    handle.point_into(target, (50, 50));
    handle.button(BTN_MIDDLE, true);
    handle.button(BTN_MIDDLE, false);
    let middle = pasting.pointer_events_until(
        "the middle button pressed",
        |event| matches!(event, Event::ButtonPress(press) if press.detail == X_BUTTON_MIDDLE),
    );
    let Some(Event::ButtonPress(press)) = middle.last() else {
        unreachable!("the events end with the press");
    };
    assert_eq!(
        (press.event, press.event_x, press.event_y),
        (window, 50, 50),
        "the middle click is on the pasting window where the pointer is"
    );
    let primary = u32::from(AtomEnum::PRIMARY);
    let utf8 = pasting.atom("UTF8_STRING");
    let into = pasting.atom("GNOBLIN_PASTE");
    pasting
        .connection
        .convert_selection(window, primary, utf8, into, press.time)
        .expect("a convert request");
    pasting.connection.flush().expect("the request reaches the server");

    let deadline = Instant::now() + TIMEOUT;
    let mut heard = Vec::new();
    loop {
        assert!(
            Instant::now() < deadline,
            "the middle click pasted nothing; the clients heard {heard:#?}"
        );
        serve(&mut heard);
        while let Some(event) = pasting.connection.poll_for_event().expect("an event") {
            if let Event::SelectionNotify(notify) = event
                && notify.requestor == window
            {
                assert_eq!(notify.property, into, "the selection was converted, not refused");
                return pasting
                    .connection
                    .get_property(true, window, into, AtomEnum::ANY, 0, 1024)
                    .expect("a property request")
                    .reply()
                    .expect("the pasted property")
                    .value;
            }
            heard.push(format!("pasting: {}", describe(&event)));
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// A middle click in an X11 window pastes the primary selection a Wayland client made, as text selected in foot pastes
/// into an X11 terminal.
#[test]
fn a_middle_click_in_an_x11_window_pastes_the_primary_selection_of_a_wayland_client() {
    // The failure this prevents (gnoblin-9ie6, F3 of the 2026-12-03 human-input run): text selected in foot pasted
    // nothing into an X11 window with the middle button.
    use wayland_protocols::wp::primary_selection::zv1::client::zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1;

    let Some(path) = xwayland_with_surfaces() else {
        return;
    };
    let session = Session::start(real_settings(), Some(path));
    let xwayland = session.handle.xwayland.clone();
    session.run(move |handle| {
        let display = wait_ready(&xwayland);
        let mut wayland = WaylandClient::connect(&handle.socket);
        let _devices = wayland.seat_devices();
        let manager: ZwpPrimarySelectionDeviceManagerV1 = wayland
            .globals
            .bind(&wayland.qh, 1..=1, ())
            .expect("the session serves the primary selection");
        let device = manager.get_device(&wayland.seat, &wayland.qh, ());
        let _window = wayland.map_solid_window(
            "org.gnoblin.Selecting",
            "wayland selecting window",
            (300, 200),
            [0, 0, 0, 255],
        );
        handle.wait_for_focused("wayland selecting window");
        wayland.wait_until("the keyboard's enter", |state| state.keyboard_enters > 0);
        let source = manager.create_source(&wayland.qh, ());
        source.offer("text/plain;charset=utf-8".to_owned());
        device.set_selection(Some(&source), wayland.state.last_serial);
        wayland.roundtrip();

        let pasting = XClient::connect(display);
        let target = pasting.create_window("x11 pasting window", "Pasting", false);
        pasting.listen_for_pointer(target);
        pasting.map(target);
        let target_managed = handle.wait_for_focused("x11 pasting window");
        pasting.paint(target);
        handle.wait_drawn(&target_managed);
        let pasted = middle_click_paste(handle, &pasting, &target_managed, target, |heard| {
            wayland.roundtrip();
            if let Some(sent) = wayland.state.primary_sends.last()
                && heard.last() != Some(&format!("wayland: sent {sent}"))
            {
                heard.push(format!("wayland: sent {sent}"));
            }
        });
        assert_eq!(
            String::from_utf8_lossy(&pasted),
            String::from_utf8_lossy(CLIPBOARD_BYTES),
            "the middle click pastes what the Wayland client selected"
        );
    });
}
