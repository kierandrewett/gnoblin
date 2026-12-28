//! The two real peers the integration tests need, and one running session.
//!
//! Nothing here is a mock. The session is [`Compositor::run`] on a headless backend
//! with both of its sockets in a temporary directory; the Wayland peer is a real
//! `wayland-client` connection that creates and maps an `xdg_toplevel`; the IPC peer
//! is the real `gnoblinctl` library entry point, called the way the binary calls it.
//! That is the arrangement the plan describes — one compositor process, one client
//! process, one short-lived CLI — with the two clients in threads instead of
//! processes because the tests assert on their in-process results.
//!
//! # Why the session runs in a thread
//!
//! A calloop loop and the backend it drives cannot move between threads, so
//! [`Compositor::run`] owns the thread that calls it. The tests are therefore the
//! supervisor: they start it in a thread with a [`StopHandle`] and stop it when the
//! body finishes.

#![allow(dead_code)]

pub mod ei;
pub mod lock;
pub mod pipewire;
pub mod plugin;
pub mod popup;
pub mod text;
pub mod tree;

use std::io::Write as _;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use gnoblin_compositor::providers::ProviderSlots;
use gnoblin_compositor::{Compositor, EisGate, SessionConfig, StopHandle};
use gnoblinctl::SocketConnection;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection as WaylandConnection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::ext::session_lock::v1::client::ext_session_lock_manager_v1::ExtSessionLockManagerV1;
use wayland_protocols::ext::session_lock::v1::client::ext_session_lock_v1::ExtSessionLockV1;
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

/// How long a test waits for a state before failing.
pub const TIMEOUT: Duration = Duration::from_secs(10);

/// A temporary directory with the mode the IPC socket requires.
///
/// `tempfile` creates its directories `0755`, which is the mode the compositor
/// refuses on purpose, so a test that wants a session makes the directory private the
/// way `$XDG_RUNTIME_DIR` is.
pub fn private_directory() -> tempfile::TempDir {
    let directory = tempfile::tempdir().expect("a temporary directory");
    std::fs::set_permissions(
        directory.path(),
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700),
    )
    .expect("the directory mode");
    directory
}

/// A compositor session on sockets of its own.
pub struct Session {
    /// Kept alive for the session's lifetime: dropping it would unlink both sockets.
    directory: tempfile::TempDir,
    ipc: PathBuf,
    wayland: PathBuf,
    stop: StopHandle,
    eis: EisGate,
    input: gnoblin_compositor::InputTap,
    thread: Option<JoinHandle<Result<gnoblin_compositor::SessionEnd, gnoblin_compositor::Error>>>,
    /// The guardian's end of the control socket. The session holds it open so the compositor
    /// reads handovers rather than an early EOF; it is closed before the session is joined, so
    /// a stopping session never waits on a guardian still holding its end open.
    guardian: Option<std::os::fd::OwnedFd>,
}

impl Session {
    /// Starts a session whose IPC socket is `ipc` and whose Wayland socket is
    /// `wayland`, both inside a temporary directory this test owns.
    pub fn start() -> Session {
        Session::start_with(None)
    }

    /// Starts a session that was handed one privileged connection per role, and returns
    /// the ends the roles would hold.
    ///
    /// The pair is the guardian's, exactly as the process model
    /// describes it: this test makes it because this test is the guardian.
    pub fn start_privileged(roles: &[&str]) -> (Session, Vec<(String, UnixStream)>) {
        Session::start_privileged_configured(roles, |_| {})
    }

    /// Starts a session whose privileged connections are `roles`, and lets `configure` set
    /// the rest of its [`SessionConfig`] before the compositor runs.
    pub fn start_privileged_configured(
        roles: &[&str],
        configure: impl FnOnce(&mut SessionConfig),
    ) -> (Session, Vec<(String, UnixStream)>) {
        let directory = private_directory();
        let ipc = directory.path().join("ipc.sock");
        let wayland = directory.path().join("wayland.sock");
        // The guardian's control socket is SOCK_SEQPACKET, so each handover is one whole
        // message. The test plays the guardian: it sends every role's socket before the
        // compositor starts, as the real guardian does.
        let (guardian, compositor_control) = Session::control_pair();
        let mut privileged = gnoblin_compositor::Privileged::declared();
        privileged.retain(|entry| roles.contains(&entry.role.as_str()));
        let mut ends = Vec::new();
        for role in roles {
            let (compositor_end, role_end) = UnixStream::pair().expect("a socket pair");
            gnoblin_proto::privilege::send_handover(&guardian, role, &compositor_end).expect("the handover");
            ends.push(((*role).to_owned(), role_end));
        }
        let stop = StopHandle::new();
        let eis = EisGate::default();
        let input = gnoblin_compositor::InputTap::new();
        let mut config = SessionConfig {
            ipc_socket: Some(ipc.clone()),
            stop: Some(stop.clone()),
            eis: eis.clone(),
            input_tap: Some(input.clone()),
            wayland: gnoblin_wayland::Config {
                socket_path: Some(wayland.clone()),
                gpu_memory_period: Duration::ZERO,
                frame_stats_period: Duration::ZERO,
                ..gnoblin_wayland::Config::default()
            },
            privileged,
            guardian: Some(UnixStream::from(compositor_control)),
            providers: stock_providers(),
            ..SessionConfig::default()
        };
        configure(&mut config);
        let thread = std::thread::Builder::new()
            .name("compositor".to_owned())
            .spawn(move || Compositor::run(config))
            .expect("the session thread");
        let mut session = Session {
            directory,
            ipc,
            wayland,
            stop,
            eis,
            input,
            thread: Some(thread),
            guardian: Some(guardian),
        };
        session.wait_until_listening();
        (session, ends)
    }

    /// Starts a session that serves `ipc` instead of the directory's default.
    pub fn start_with(ipc: Option<PathBuf>) -> Session {
        Session::start_with_window_process(ipc, None)
    }

    /// Like [`Session::start_with`], but every window reports `process` as its process
    /// instead of reading its client's connection. The in-process test client's pid is
    /// the test's own, which `window.kill` refuses, so a kill test names its victim here.
    /// Passing `Some(WindowProcess::Unknown)` reports the process as unknown.
    pub fn start_with_window_process(ipc: Option<PathBuf>, process: Option<gnoblin_wayland::WindowProcess>) -> Session {
        Session::start_configured(ipc, |config| config.wayland.window_process_override = process)
    }

    /// Starts a session that serves `ipc` instead of the directory's default, and lets `configure` set what the test
    /// needs of its [`SessionConfig`] before the compositor runs.
    pub fn start_configured(ipc: Option<PathBuf>, configure: impl FnOnce(&mut SessionConfig)) -> Session {
        let directory = private_directory();
        let ipc = ipc.unwrap_or_else(|| directory.path().join("ipc.sock"));
        let wayland = directory.path().join("wayland-0.sock");
        let stop = StopHandle::new();
        let eis = EisGate::default();
        let input = gnoblin_compositor::InputTap::new();
        let mut config = SessionConfig {
            ipc_socket: Some(ipc.clone()),
            stop: Some(stop.clone()),
            eis: eis.clone(),
            input_tap: Some(input.clone()),
            wayland: gnoblin_wayland::Config {
                socket_path: Some(wayland.clone()),
                gpu_memory_period: Duration::ZERO,
                frame_stats_period: Duration::ZERO,
                ..gnoblin_wayland::Config::default()
            },
            providers: stock_providers(),
            ..SessionConfig::default()
        };
        configure(&mut config);
        let thread = std::thread::Builder::new()
            .name("compositor".to_owned())
            .spawn(move || Compositor::run(config))
            .expect("the session thread");
        let mut session = Session {
            directory,
            ipc,
            wayland,
            stop,
            eis,
            input,
            thread: Some(thread),
            guardian: None,
        };
        session.wait_until_listening();
        session
    }

    /// The session's EIS gate, which grants or refuses input from EIS clients.
    pub fn eis(&self) -> &EisGate {
        &self.eis
    }

    /// Where a test sends input a device would and EIS cannot carry, such as a touchpad's gestures.
    pub fn input(&self) -> &gnoblin_compositor::InputTap {
        &self.input
    }

    /// The IPC socket `gnoblinctl` connects to.
    pub fn socket(&self) -> &Path {
        &self.ipc
    }

    /// The Wayland socket a client connects to.
    pub fn wayland(&self) -> &Path {
        &self.wayland
    }

    /// The directory both sockets live in.
    pub fn directory(&self) -> &Path {
        self.directory.path()
    }

    /// Waits until the IPC socket answers a connection.
    ///
    /// The socket is bound before the Wayland loop starts, so this is a wait for the
    /// server's thread to reach its bind, not for the loop.
    pub fn wait_until_listening(&mut self) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if UnixStream::connect(&self.ipc).is_ok() {
                return;
            }
            if self.thread.as_ref().is_some_and(std::thread::JoinHandle::is_finished) {
                let result = self.join();
                panic!("the compositor stopped before it listened: {result:?}");
            }
            assert!(
                Instant::now() < deadline,
                "the compositor never listened on {}",
                self.ipc.display()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Stops the session and reports how it ended.
    pub fn stop(mut self) -> Result<(), gnoblin_compositor::Error> {
        self.stop.request();
        self.join()
    }

    /// Spawns `role`'s next child the way the guardian does: a fresh socket pair, with the
    /// compositor's end handed over on the control socket and the child's end returned. Every
    /// spawn gets its own pair, so nothing a previous child wrote can reach the next one.
    pub fn spawn_child(&self, role: &str) -> UnixStream {
        let guardian = self.guardian.as_ref().expect("a session started with privileged roles");
        let (compositor_end, child_end) = UnixStream::pair().expect("a socket pair");
        gnoblin_proto::privilege::send_handover(guardian, role, &compositor_end).expect("the handover");
        child_end
    }

    /// A `SOCK_SEQPACKET` pair standing in for the guardian's control socket, so that one
    /// `sendmsg` is exactly one handover.
    fn control_pair() -> (std::os::fd::OwnedFd, std::os::fd::OwnedFd) {
        rustix::net::socketpair(
            rustix::net::AddressFamily::UNIX,
            rustix::net::SocketType::SEQPACKET,
            rustix::net::SocketFlags::CLOEXEC,
            None,
        )
        .expect("a control socket pair")
    }

    fn join(&mut self) -> Result<(), gnoblin_compositor::Error> {
        // The guardian's end goes first: the compositor's control thread reads until EOF, so a
        // session still holding it open would never finish stopping.
        drop(self.guardian.take());
        let Some(thread) = self.thread.take() else {
            return Ok(());
        };
        match thread.join() {
            Ok(result) => result.map(|_| ()),
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    /// Runs one `gnoblinctl` command against the session's IPC socket.
    pub fn ctl(&self, arguments: &[&str]) -> Command {
        Command::run(&self.ipc, arguments)
    }

    /// Connects a real IPC client that speaks the wire protocol by hand.
    pub fn wire(&self) -> Wire {
        Wire::connect(&self.ipc)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.stop.request();
            // A test that did not `stop` the session still learns how the compositor ended: a panic of its thread or an error it
            // returned fails the test. A test already unwinding keeps the failure it has: a panic out of a destructor then
            // aborts the process, so the thread's own is dropped (its hook has printed it).
            if std::thread::panicking() {
                drop(self.guardian.take());
                drop(self.thread.take().map(std::thread::JoinHandle::join));
            } else if let Err(error) = self.join() {
                panic!("the compositor ended with an error: {error:?}");
            }
        }
    }
}

/// The provider slots of the stock desktop: std's window manager, registered the way the core library registers it for a
/// session (`libgnoblin-std` through `provider_register`), and a dialog provider, as the bundled `system-dialogs` plugin registers one:
/// here the plain test dialogs (`gnoblin-dialog-api`'s `testing`), served on a thread of their own as a plugin's are on its host
/// thread. The sessions of this suite run them; a session that wants the core on its own clears them with [`core_only`].
pub fn stock_providers() -> ProviderSlots {
    let slots = ProviderSlots::new();
    slots
        .set_window_manager(|| Box::<gnoblin_std_wm::Fallback>::default())
        .expect("the slot is free");
    slots
        .set_ui(gnoblin_compositor::providers::ui_thread(), || {
            Box::new(gnoblin_dialog_api::testing::plain(1280, 800))
        })
        .expect("the slot is free");
    slots
}

/// Takes the stock providers out of `config`: the core on its own, whose window manager is `NullWm` and whose portal requests
/// are refused `no-ui`.
pub fn core_only(config: &mut SessionConfig) {
    config.providers = ProviderSlots::new();
}

/// A configuration for a session rooted at `directory`, with both sockets named.
pub fn config(directory: &Path, ipc: PathBuf) -> SessionConfig {
    SessionConfig {
        ipc_socket: Some(ipc),
        wayland: gnoblin_wayland::Config {
            socket_path: Some(directory.join("wayland.sock")),
            gpu_memory_period: Duration::ZERO,
            frame_stats_period: Duration::ZERO,
            ..gnoblin_wayland::Config::default()
        },
        providers: stock_providers(),
        ..SessionConfig::default()
    }
}

/// Runs a compositor that must be refused before it serves anything.
///
/// The refusal happens while the socket is prepared, which is before the Wayland
/// session exists, so this returns instead of needing a thread and a stop.
#[track_caller]
pub fn run_refused(config: SessionConfig) -> gnoblin_compositor::Error {
    match Compositor::run(config) {
        Ok(_) => panic!("the compositor should have been refused"),
        Err(error) => error,
    }
}

/// The result of one `gnoblinctl` run.
#[derive(Debug)]
pub struct Command {
    pub code: u8,
    pub out: String,
    pub err: String,
}

impl Command {
    /// Runs the real library entry point, exactly as `gnoblinctl`'s `main` does.
    pub fn run(socket: &Path, arguments: &[&str]) -> Command {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = gnoblinctl::run(
            arguments.iter().map(std::ffi::OsString::from),
            SocketConnection::at(socket),
            &mut out,
            &mut err,
        );
        Command {
            code,
            out: String::from_utf8_lossy(&out).into_owned(),
            err: String::from_utf8_lossy(&err).into_owned(),
        }
    }

    /// The run must have done what it was asked.
    #[track_caller]
    pub fn ok(self) -> Command {
        assert_eq!(self.code, 0, "gnoblinctl exited {}: {}", self.code, self.err);
        self
    }
}

/// How long [`Wire::receive`] waits for a frame the session has yet to write.
const FRAME_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// One raw IPC connection, for the frames a client library would not send.
pub struct Wire {
    stream: UnixStream,
    reader: std::io::BufReader<UnixStream>,
    /// The frame being read, which a read deadline may leave half read.
    frames: gnoblin_proto::FrameAssembler,
}

impl Wire {
    /// Connects and completes the handshake at `version`.
    ///
    /// Returns the socket whether the handshake was accepted or refused, so a test
    /// can read the refusal frame. A refusal is followed by a closed connection.
    pub fn connect_version(path: &Path, version: gnoblin_proto::Version) -> (Wire, gnoblin_proto::Handshake) {
        let stream = UnixStream::connect(path).expect("the session is listening");
        let reader = std::io::BufReader::new(stream.try_clone().expect("a duplicated socket"));
        let mut wire = Wire {
            stream,
            reader,
            frames: gnoblin_proto::FrameAssembler::default(),
        };
        let hello = gnoblin_proto::Handshake::hello(version);
        {
            let mut writer = &wire.stream;
            writer.write_all(&hello.encode()).expect("the hello");
            writer.flush().expect("the hello");
        }
        let answer = wire.read_handshake();
        (wire, answer)
    }

    /// Connects at the version this build serves.
    pub fn connect(path: &Path) -> Wire {
        let (wire, answer) = Wire::connect_version(path, gnoblin_compositor::version());
        assert_eq!(
            answer.kind,
            gnoblin_proto::HandshakeKind::Accept,
            "the session refused this build"
        );
        wire
    }

    /// Completes the handshake on a connection the test already holds, such as a
    /// privileged role's end, and returns the wire ready for envelopes.
    pub fn over(stream: UnixStream) -> Wire {
        let reader = std::io::BufReader::new(stream.try_clone().expect("a duplicated socket"));
        let mut wire = Wire {
            stream,
            reader,
            frames: gnoblin_proto::FrameAssembler::default(),
        };
        {
            let mut writer = &wire.stream;
            let hello = gnoblin_proto::Handshake::hello(gnoblin_compositor::version());
            writer.write_all(&hello.encode()).expect("the hello");
            writer.flush().expect("the hello");
        }
        let answer = wire.read_handshake();
        assert_eq!(
            answer.kind,
            gnoblin_proto::HandshakeKind::Accept,
            "the session refused this role"
        );
        wire
    }

    /// Makes [`Wire::receive_within`] wait at most `limit` for each frame.
    pub fn set_read_timeout(&self, limit: std::time::Duration) {
        self.stream.set_read_timeout(Some(limit)).expect("a read deadline");
    }

    /// Reads one frame, or `None` when none arrives before the deadline set by
    /// [`Wire::set_read_timeout`]. A closed connection or a bad frame still panics.
    pub fn receive_within(&mut self) -> Option<gnoblin_proto::Envelope> {
        match self.frames.read(&mut self.reader) {
            Ok(envelope) => envelope,
            Err(gnoblin_proto::CodecError::Io(error))
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                None
            }
            Err(error) => panic!("a bad frame: {error:?}"),
        }
    }

    /// Reads and discards up to `bytes` bytes that the session has waiting for this client, without parsing them: a
    /// client that takes a little of what is held for it, however slowly, and so is not stalled. The frames are not
    /// kept, so a wire that has been taken from is only read again with [`Wire::read_until_eof`].
    pub fn take(&mut self, bytes: usize) {
        self.stream
            .set_read_timeout(Some(std::time::Duration::from_millis(20)))
            .expect("a poll deadline");
        let mut chunk = vec![0u8; 16 * 1024];
        let mut left = bytes;
        while left > 0 {
            let want = left.min(chunk.len());
            match std::io::Read::read(&mut self.reader, &mut chunk[..want]) {
                Ok(0) | Err(_) => return,
                Ok(taken) => left -= taken,
            }
        }
    }

    /// Reads and discards bytes until the session has ended the connection, which is `true`, or `limit` passes, which is
    /// `false`. What the session held for the client is read first, so a test about a client that does not read calls
    /// this last: reading makes the room the session was waiting for.
    pub fn read_until_eof(&mut self, limit: std::time::Duration) -> bool {
        self.stream
            .set_read_timeout(Some(std::time::Duration::from_millis(50)))
            .expect("a poll deadline");
        let mut chunk = vec![0u8; 64 * 1024];
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            match std::io::Read::read(&mut self.reader, &mut chunk) {
                Ok(0) => return true,
                Ok(_) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted
                    ) => {}
                // A reset is the end of the connection too.
                Err(_) => return true,
            }
        }
        false
    }

    fn read_handshake(&mut self) -> gnoblin_proto::Handshake {
        let mut frame = [0u8; gnoblin_proto::HANDSHAKE_LEN];
        std::io::Read::read_exact(&mut self.reader, &mut frame).expect("a handshake");
        gnoblin_proto::Handshake::decode(&frame).expect("a valid handshake")
    }

    /// Sends one frame.
    pub fn send(&mut self, envelope: &gnoblin_proto::Envelope) {
        gnoblin_proto::write_frame(&mut self.stream, envelope).expect("a frame");
    }

    /// Sends raw bytes, as a client with a bug would.
    pub fn send_bytes(&mut self, bytes: &[u8]) {
        let mut writer = &self.stream;
        writer.write_all(bytes).expect("raw bytes");
        writer.flush().expect("raw bytes");
    }

    /// Reads one frame, or `None` when the session closed the connection.
    ///
    /// Waits up to [`FRAME_WAIT`] for the frame, so a reply the session has not
    /// written yet is waited for. Panics naming the missing frame if none arrives.
    pub fn receive(&mut self) -> Option<gnoblin_proto::Envelope> {
        self.await_frame(FRAME_WAIT);
        self.frames.read(&mut self.reader).expect("a decodable frame")
    }

    /// Blocks until the reader holds bytes or the connection has closed, polling in
    /// short steps. `fill_buf` consumes nothing, so a timed-out poll never loses
    /// part of a frame the way a `read_exact` interrupted mid-frame would.
    fn await_frame(&mut self, limit: std::time::Duration) {
        const POLL: std::time::Duration = std::time::Duration::from_millis(20);
        let previous = self.stream.read_timeout().expect("the read deadline");
        self.stream.set_read_timeout(Some(POLL)).expect("a poll deadline");
        let deadline = std::time::Instant::now() + limit;
        loop {
            match std::io::BufRead::fill_buf(&mut self.reader) {
                Ok(_) => break,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    if std::time::Instant::now() >= deadline {
                        self.stream.set_read_timeout(previous).expect("the read deadline");
                        panic!("no frame arrived within {limit:?}: the session did not write the expected reply");
                    }
                }
                Err(error) => panic!("a frame: {error}"),
            }
        }
        self.stream.set_read_timeout(previous).expect("the read deadline");
    }

    /// Drops the connection the way a killed process does.
    pub fn kill(self) {
        drop(self);
    }
}

/// A real Wayland client for one connection.
pub struct Client {
    /// The client owns its connection, so dropping the client closes the socket — which
    /// is what a client that exits looks like to the compositor.
    _connection: WaylandConnection,
    queue: EventQueue<App>,
    app: App,
    qh: QueueHandle<App>,
    compositor: wl_compositor::WlCompositor,
    shm: wl_shm::WlShm,
    wm_base: xdg_wm_base::XdgWmBase,
    #[allow(dead_code)]
    seat: wl_seat::WlSeat,
    /// The registry, kept so every seat global can be bound once its name is known.
    registry: wl_registry::WlRegistry,
    /// The text input manager, when the session serves it.
    text_input_manager:
        Option<wayland_protocols::wp::text_input::zv3::client::zwp_text_input_manager_v3::ZwpTextInputManagerV3>,
}

/// One toplevel's protocol objects.
pub struct Window {
    pub surface: wl_surface::WlSurface,
    xdg_surface: xdg_surface::XdgSurface,
    toplevel: xdg_toplevel::XdgToplevel,
}

/// One configure a toplevel received: its size and states, and the serial the client acknowledged it with.
#[derive(Clone, Debug, PartialEq)]
pub struct Configure {
    pub serial: u32,
    pub width: i32,
    pub height: i32,
    pub states: Vec<xdg_toplevel::State>,
}

/// One keyboard focus change the client received. A surface is its protocol id.
#[derive(Clone, Debug, PartialEq)]
pub enum KeyboardFocus {
    Enter { surface: u32 },
    Leave { surface: u32 },
}

/// What the client records from the events it receives.
#[derive(Default)]
pub struct App {
    pub configures: u32,
    pub acks: u32,
    /// The size of the last `xdg_toplevel.configure` each toplevel received, keyed by its
    /// protocol id. A zero side means the client chooses that size.
    pub sizes: std::collections::HashMap<u32, (i32, i32)>,
    /// The states of the last `xdg_toplevel.configure` each toplevel received, keyed by its protocol id.
    pub states: std::collections::HashMap<u32, Vec<xdg_toplevel::State>>,
    /// Every toplevel configure that reached the client, in the order it arrived.
    pub configure_log: Vec<Configure>,
    /// The size and states of the `xdg_toplevel.configure` whose `xdg_surface.configure` has not arrived yet.
    toplevel_configure: Option<(i32, i32, Vec<xdg_toplevel::State>)>,
    /// The bounds of the last `xdg_toplevel.configure_bounds` each toplevel received, keyed by its protocol id.
    pub bounds: std::collections::HashMap<u32, (i32, i32)>,
    /// How many times the keyboard entered one of this client's surfaces.
    pub keyboard_enters: u32,
    /// The serial of the last keyboard `enter`, the one an `xdg_popup.grab` names.
    pub keyboard_serial: u32,
    /// Every keyboard enter and leave, in the order the client received them.
    pub keyboard_focus: Vec<KeyboardFocus>,
    /// The protocol ids of the seats whose keyboard this client has already requested.
    keyboard_seats: Vec<u32>,
    /// The keyboard of the first seat, the one whose focus events are recorded.
    keyboard_primary: Option<u32>,
    /// Keys as `(code, state)`, the protocol's own numbers.
    pub keys: Vec<(u32, u32)>,
    /// Every wl_seat global the session advertises, with its name once the name event arrives.
    pub seats: Vec<(wl_seat::WlSeat, String)>,
    /// Pointer events, tagged with the name of the seat whose wl_pointer sent them.
    pub pointer: Vec<(String, PointerEvent)>,
    /// The serial of the last `wl_pointer.button` any pointer of this client received: one the session issued on an
    /// input event, which `xdg_toplevel.show_window_menu` must name.
    pub button_serial: Option<u32>,
    /// Whether this client stays silent when the compositor pings it, so its windows go unresponsive.
    mute_pings: bool,
    /// The last ping this client left unanswered while muted, answered when it resumes.
    held_ping: Option<(xdg_wm_base::XdgWmBase, u32)>,
    /// The windows that leave when they are asked to close ([`Client::leave_when_closed`]), keyed by their toplevel's
    /// protocol id, with the `xdg_surface` and surface that go with it.
    leaving: std::collections::HashMap<u32, (xdg_surface::XdgSurface, wl_surface::WlSurface)>,
    /// How many times a text input of this client heard `enter` and `leave`.
    pub text_enters: u32,
    pub text_leaves: u32,
    /// The strings the compositor committed into this client's text input, and the serial of each `done`.
    pub text_strings: Vec<String>,
    pub text_dones: Vec<u32>,
}

/// One wl_pointer event, with the protocol's own numbers. A surface is its protocol id.
#[derive(Clone, Debug, PartialEq)]
pub enum PointerEvent {
    Enter { surface: u32, x: f64, y: f64 },
    Leave { surface: u32 },
    Motion { x: f64, y: f64 },
    Button { button: u32, pressed: bool },
    Axis { vertical: bool, value: f64 },
    Frame,
}

impl Client {
    /// Connects and binds the globals a toplevel needs.
    pub fn connect(socket: &Path) -> Client {
        let stream = UnixStream::connect(socket).expect("the session is listening");
        let connection = WaylandConnection::from_socket(stream).expect("a client connection");
        let (globals, queue) = registry_queue_init::<App>(&connection).expect("the global list");
        let qh = queue.handle();
        let compositor: wl_compositor::WlCompositor = globals
            .bind(&qh, 1..=1, ())
            .expect("the session advertises wl_compositor");
        let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).expect("the session advertises wl_shm");
        // Version 4 is the first with `xdg_toplevel.configure_bounds`.
        let wm_base: xdg_wm_base::XdgWmBase = globals
            .bind(&qh, 1..=6, ())
            .expect("the session advertises xdg_wm_base");
        let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ()).expect("the session advertises wl_seat");
        let registry = globals.registry().clone();
        let text_input_manager = globals.bind(&qh, 1..=1, ()).ok();
        let mut client = Client {
            _connection: connection,
            queue,
            app: App::default(),
            qh,
            compositor,
            shm,
            wm_base,
            seat,
            registry,
            text_input_manager,
        };
        client.bind_every_seat(&globals);
        client
    }

    /// Binds every wl_seat global the session advertises, so a named seat other than the first
    /// one can be reached. Their names arrive as events; see `pointers_on_every_seat`.
    fn bind_every_seat(&mut self, globals: &wayland_client::globals::GlobalList) {
        let seats: Vec<(u32, u32)> = globals.contents().with_list(|list| {
            list.iter()
                .filter(|global| global.interface == "wl_seat")
                .map(|global| (global.name, global.version.min(7)))
                .collect()
        });
        for (name, version) in seats {
            let seat: wl_seat::WlSeat = self.registry.bind(name, version, &self.qh, ());
            self.app.seats.push((seat, String::new()));
        }
        self.roundtrip();
    }

    /// Gets a wl_pointer from every seat the session advertises, so each seat's pointer events
    /// reach this client. Events are tagged with the seat's name in `pointer_events`.
    pub fn pointers_on_every_seat(&mut self) {
        self.roundtrip();
        let seats = self.app.seats.clone();
        for (seat, name) in seats {
            seat.get_pointer(&self.qh, name);
        }
        self.roundtrip();
    }

    /// The keyboard enters and leaves the client has received, in order.
    pub fn keyboard_focus(&self) -> &[KeyboardFocus] {
        &self.app.keyboard_focus
    }

    /// The pointer events received so far, tagged with their seat's name, in arrival order.
    pub fn pointer_events(&self) -> &[(String, PointerEvent)] {
        &self.app.pointer
    }

    /// Processes every event the session has sent.
    pub fn roundtrip(&mut self) {
        self.queue.roundtrip(&mut self.app).expect("a round trip");
    }

    /// Whether a pointer button has reached this client, so it holds a serial for `show_window_menu`.
    pub fn clicked(&self) -> bool {
        self.app.button_serial.is_some()
    }

    /// Stops (`true`) or resumes (`false`) answering `xdg_wm_base.ping`. A silent client's windows go unresponsive
    /// once the check-alive timeout passes, and a client that answers again is responsive from then on.
    pub fn mute_pings(&mut self, mute: bool) {
        self.app.mute_pings = mute;
        // The ping it held while silent is answered now, or the compositor would wait for it for ever.
        if !mute && let Some((wm_base, serial)) = self.app.held_ping.take() {
            wm_base.pong(serial);
            self.roundtrip();
        }
    }

    /// Asks for the window menu the way a client does when its user right-clicks its own titlebar:
    /// `xdg_toplevel.show_window_menu` at `(x, y)` in the window's surface, with the serial of the last button press
    /// the client received.
    pub fn show_window_menu(&mut self, window: &Window, x: i32, y: i32) {
        let serial = self
            .app
            .button_serial
            .expect("the client has been clicked, so it holds a serial");
        window.toplevel.show_window_menu(&self.seat, serial, x, y);
        self.roundtrip();
    }

    /// The size of `window`'s last configure, or `None` when it has not been configured.
    /// The keys this client's keyboard received, as `(code, state)`.
    pub fn keys(&self) -> &[(u32, u32)] {
        &self.app.keys
    }

    pub fn configured_size(&self, window: &Window) -> Option<(i32, i32)> {
        self.app.sizes.get(&window.toplevel.id().protocol_id()).copied()
    }

    /// The states of `window`'s last configure, or `None` when it has not been configured.
    pub fn configured_states(&self, window: &Window) -> Option<&[xdg_toplevel::State]> {
        self.app
            .states
            .get(&window.toplevel.id().protocol_id())
            .map(Vec::as_slice)
    }

    /// The bounds of `window`'s last `configure_bounds`, or `None` when it has had none.
    pub fn configured_bounds(&self, window: &Window) -> Option<(i32, i32)> {
        self.app.bounds.get(&window.toplevel.id().protocol_id()).copied()
    }

    /// Creates a toplevel, asks for a configure and acknowledges it.
    pub fn create_window(&mut self, app_id: &str, title: &str) -> Window {
        let surface = self.compositor.create_surface(&self.qh, ());
        let xdg_surface = self.wm_base.get_xdg_surface(&surface, &self.qh, ());
        let toplevel = xdg_surface.get_toplevel(&self.qh, ());
        toplevel.set_app_id(app_id.to_owned());
        toplevel.set_title(title.to_owned());
        surface.commit();
        self.roundtrip();
        Window {
            surface,
            xdg_surface,
            toplevel,
        }
    }

    /// Attaches a shared-memory buffer and commits, which maps the window.
    pub fn attach_buffer(&mut self, window: &Window, width: i32, height: i32) {
        self.attach_filled(window, width, height, 0);
    }

    /// Attaches a shared-memory buffer whose every pixel is `argb` (`wl_shm` ARGB8888) and commits, which maps the window.
    pub fn attach_filled(&mut self, window: &Window, width: i32, height: i32, argb: u32) {
        let stride = width * 4;
        let length = stride * height;
        let mut file = tempfile::tempfile().expect("a shared memory file");
        let pixels: Vec<u8> = argb
            .to_le_bytes()
            .repeat(usize::try_from(width * height).expect("a positive size"));
        file.write_all(&pixels).expect("the buffer's pixels");
        let pool = self.shm.create_pool(file.as_fd(), length, &self.qh, ());
        let buffer = pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, &self.qh, ());
        window.surface.attach(Some(&buffer), 0, 0);
        window.surface.damage(0, 0, width, height);
        window.surface.commit();
        self.roundtrip();
    }

    /// Makes the window a toolkit makes: its size limits first, then a buffer at `own` with the window geometry set to
    /// it, which is what Ghostty sent in `gnoblin-2jv2`'s trace. The window is mapped when this returns.
    pub fn toolkit_window(&mut self, app_id: &str, title: &str, own: (i32, i32)) -> Window {
        let window = self.create_window(app_id, title);
        window.toplevel.set_min_size(139, 126);
        window.toplevel.set_max_size(0, 0);
        self.draw_configured(&window, own);
        window
    }

    /// Draws a toplevel the way a toolkit answers a configure: a buffer at the size it was told, with the window
    /// geometry set to that size, committed. `own` is the size the client draws at when the compositor named none.
    pub fn draw_configured(&mut self, window: &Window, own: (i32, i32)) {
        self.roundtrip();
        let (width, height) = self
            .configured_size(window)
            .filter(|&(w, h)| w > 0 && h > 0)
            .unwrap_or(own);
        window.xdg_surface.set_window_geometry(0, 0, width, height);
        self.attach_buffer(window, width, height);
    }

    /// Every toplevel configure the client has received, in the order it arrived.
    pub fn configure_log(&self) -> &[Configure] {
        &self.app.configure_log
    }

    /// Creates a toplevel and maps it with a buffer.
    pub fn map_window(&mut self, app_id: &str, title: &str) -> Window {
        let window = self.create_window(app_id, title);
        self.attach_buffer(&window, 200, 150);
        window
    }

    /// Asks to be maximised the way a client does: `xdg_toplevel.set_maximized`.
    pub fn request_maximize(&mut self, window: &Window) {
        window.toplevel.set_maximized();
        window.surface.commit();
        self.roundtrip();
    }

    /// Asks to be moved the way a client does: `xdg_toplevel.move` on the seat.
    pub fn request_move(&mut self, window: &Window) {
        window.toplevel._move(&self.seat, 0);
        self.roundtrip();
    }

    /// Changes the title the way a client does once it has a document name.
    pub fn set_title(&mut self, window: &Window, title: &str) {
        window.toplevel.set_title(title.to_owned());
        // A title needs a commit to be applied.
        window.surface.commit();
        self.roundtrip();
    }

    /// Closes a window the way a well-behaved client does.
    pub fn destroy(&mut self, window: Window) {
        window.toplevel.destroy();
        window.xdg_surface.destroy();
        window.surface.destroy();
        self.roundtrip();
    }

    /// Waits for the compositor to ask the window to close (`xdg_toplevel.close`) and leaves the way a client that exits on
    /// the request does: the handler that reads the event destroys the toplevel, its `xdg_surface` and its surface, and the
    /// requests go out before anything else is read.
    pub fn leave_when_closed(&mut self, window: Window) {
        let id = window.toplevel.id().protocol_id();
        self.app.leaving.insert(id, (window.xdg_surface, window.surface));
        let deadline = Instant::now() + TIMEOUT;
        while self.app.leaving.contains_key(&id) {
            assert!(
                Instant::now() < deadline,
                "the compositor never asked the window to close"
            );
            self.queue.blocking_dispatch(&mut self.app).expect("a dispatch");
            self._connection.flush().expect("the destroy requests go out");
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for App {
    fn event(
        _: &mut Self,
        _: &wl_compositor::WlCompositor,
        _: <wl_compositor::WlCompositor as Proxy>::Event,
        _: &(),
        _: &WaylandConnection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for App {
    fn event(
        _: &mut Self,
        _: &wl_surface::WlSurface,
        _: <wl_surface::WlSurface as Proxy>::Event,
        _: &(),
        _: &WaylandConnection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm::WlShm, ()> for App {
    fn event(
        _: &mut Self,
        _: &wl_shm::WlShm,
        _: <wl_shm::WlShm as Proxy>::Event,
        _: &(),
        _: &WaylandConnection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, ()> for App {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: <wl_shm_pool::WlShmPool as Proxy>::Event,
        _: &(),
        _: &WaylandConnection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for App {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: <wl_buffer::WlBuffer as Proxy>::Event,
        _: &(),
        _: &WaylandConnection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for App {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: <wl_registry::WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &WaylandConnection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for App {
    fn event(
        app: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: <xdg_wm_base::XdgWmBase as Proxy>::Event,
        _: &(),
        _: &WaylandConnection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            if app.mute_pings {
                app.held_ping = Some((wm_base.clone(), serial));
            } else {
                wm_base.pong(serial);
            }
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for App {
    fn event(
        state: &mut Self,
        xdg_surface: &xdg_surface::XdgSurface,
        event: <xdg_surface::XdgSurface as Proxy>::Event,
        _: &(),
        _: &WaylandConnection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            state.configures += 1;
            if let Some((width, height, states)) = state.toplevel_configure.take() {
                state.configure_log.push(Configure {
                    serial,
                    width,
                    height,
                    states,
                });
            }
            xdg_surface.ack_configure(serial);
            state.acks += 1;
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for App {
    fn event(
        state: &mut Self,
        toplevel: &xdg_toplevel::XdgToplevel,
        event: <xdg_toplevel::XdgToplevel as Proxy>::Event,
        _: &(),
        _: &WaylandConnection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, states } => {
                let id = toplevel.id().protocol_id();
                state.sizes.insert(id, (width, height));
                // The states arrive as an array of native-endian `u32`s, one per state.
                let states: Vec<xdg_toplevel::State> = states
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter_map(|bytes| xdg_toplevel::State::try_from(u32::from_ne_bytes(*bytes)).ok())
                    .collect();
                state.toplevel_configure = Some((width, height, states.clone()));
                state.states.insert(id, states);
            }
            xdg_toplevel::Event::ConfigureBounds { width, height } => {
                state.bounds.insert(toplevel.id().protocol_id(), (width, height));
            }
            // A client that exits on the request: the handler itself destroys the window's objects, so nothing the
            // client sends comes before them.
            xdg_toplevel::Event::Close => {
                if let Some((xdg_surface, surface)) = state.leaving.remove(&toplevel.id().protocol_id()) {
                    toplevel.destroy();
                    xdg_surface.destroy();
                    surface.destroy();
                }
            }
            _ => {}
        }
    }
}

/// Waits for `check` to hold, or fails with the last state it saw.
#[track_caller]
pub fn wait_for<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "the session never reached: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The object id `window list` prints for the window titled `title`, if it is there.
pub fn listed_id(session: &Session, title: &str) -> Option<u64> {
    let command = session.ctl(&["window", "list"]).ok();
    command
        .out
        .lines()
        .find(|line| line.contains(&format!("{title:?}")))
        .and_then(|line| line.split('\t').next())
        .and_then(|id| id.parse().ok())
}

/// The object id `window list` prints for the window titled `title`, once it is there.
#[track_caller]
pub fn wait_for_listed_id(session: &Session, title: &str) -> u64 {
    wait_for(&format!("a window titled {title:?} is listed"), || {
        listed_id(session, title)
    })
}

/// Every window title `window list` prints, in order.
pub fn listed_titles(session: &Session) -> Vec<String> {
    let command = session.ctl(&["window", "list"]).ok();
    command
        .out
        .lines()
        .filter_map(|line| {
            // The properties are printed as `name = value` pairs with text quoted, so a
            // title is the quoted value after `title = `.
            let at = line.find("title = ")? + "title = ".len();
            Some(
                line[at..]
                    .split(' ')
                    .next()
                    .unwrap_or_default()
                    .trim_matches('"')
                    .to_owned(),
            )
        })
        .collect()
}

/// A client that asks the session to lock through `ext_session_lock_manager_v1`, as a lock screen does.
/// It only requests the lock; the session's answer is what the test observes in the plugin.
pub struct Locker {
    _connection: WaylandConnection,
    queue: EventQueue<LockerApp>,
    qh: QueueHandle<LockerApp>,
    manager: ExtSessionLockManagerV1,
}

/// The locker's queue state. The lock's own events are not needed, so none are recorded.
struct LockerApp;

impl Locker {
    pub fn connect(socket: &Path) -> Locker {
        let stream = UnixStream::connect(socket).expect("the session is listening");
        let connection = WaylandConnection::from_socket(stream).expect("a client connection");
        let (globals, queue) = registry_queue_init::<LockerApp>(&connection).expect("the global list");
        let qh = queue.handle();
        let manager: ExtSessionLockManagerV1 = globals
            .bind(&qh, 1..=1, ())
            .expect("the session advertises ext_session_lock_manager_v1");
        Locker {
            _connection: connection,
            queue,
            qh,
            manager,
        }
    }

    /// Requests the lock and waits until the session has read the request.
    pub fn lock(&mut self) {
        // The lock object lives on the session side for as long as the test runs.
        let _lock: ExtSessionLockV1 = self.manager.lock(&self.qh, ());
        self.queue.roundtrip(&mut LockerApp).expect("the locker roundtrip");
    }
}

wayland_client::delegate_noop!(LockerApp: ignore ExtSessionLockManagerV1);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for LockerApp {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &WaylandConnection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtSessionLockV1, ()> for LockerApp {
    fn event(
        _: &mut Self,
        _: &ExtSessionLockV1,
        _: <ExtSessionLockV1 as Proxy>::Event,
        _: &(),
        _: &WaylandConnection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl App {
    /// Whether `keyboard` is the first seat's. A client with several seats gets every focus
    /// event once per keyboard; the focus record follows the first, so it counts each once.
    fn is_primary_keyboard(&self, keyboard: &wl_keyboard::WlKeyboard) -> bool {
        self.keyboard_primary == Some(keyboard.id().protocol_id())
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for App {
    fn event(
        app: &mut Self,
        seat: &wl_seat::WlSeat,
        event: <wl_seat::WlSeat as Proxy>::Event,
        _: &(),
        _: &WaylandConnection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_seat::Event::Name { name } => {
                if let Some(entry) = app.seats.iter_mut().find(|(known, _)| known == seat) {
                    entry.1 = name;
                }
            }
            wl_seat::Event::Capabilities {
                capabilities: WEnum::Value(capabilities),
            } if capabilities.contains(wl_seat::Capability::Keyboard) => {
                let id = seat.id().protocol_id();
                if !app.keyboard_seats.contains(&id) {
                    app.keyboard_seats.push(id);
                    let keyboard = seat.get_keyboard(qh, ());
                    app.keyboard_primary.get_or_insert(keyboard.id().protocol_id());
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, String> for App {
    fn event(
        app: &mut Self,
        _: &wl_pointer::WlPointer,
        event: <wl_pointer::WlPointer as Proxy>::Event,
        seat: &String,
        _: &WaylandConnection,
        _: &QueueHandle<Self>,
    ) {
        let recorded = match event {
            wl_pointer::Event::Enter {
                surface,
                surface_x,
                surface_y,
                ..
            } => PointerEvent::Enter {
                surface: surface.id().protocol_id(),
                x: surface_x,
                y: surface_y,
            },
            wl_pointer::Event::Leave { surface, .. } => PointerEvent::Leave {
                surface: surface.id().protocol_id(),
            },
            wl_pointer::Event::Motion {
                surface_x, surface_y, ..
            } => PointerEvent::Motion {
                x: surface_x,
                y: surface_y,
            },
            wl_pointer::Event::Button {
                serial,
                button,
                state: WEnum::Value(state),
                ..
            } => {
                app.button_serial = Some(serial);
                PointerEvent::Button {
                    button,
                    pressed: state == wl_pointer::ButtonState::Pressed,
                }
            }
            wl_pointer::Event::Axis {
                axis: WEnum::Value(axis),
                value,
                ..
            } => PointerEvent::Axis {
                vertical: axis == wl_pointer::Axis::VerticalScroll,
                value,
            },
            wl_pointer::Event::Frame => PointerEvent::Frame,
            _ => return,
        };
        app.pointer.push((seat.clone(), recorded));
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for App {
    fn event(
        app: &mut Self,
        keyboard: &wl_keyboard::WlKeyboard,
        event: <wl_keyboard::WlKeyboard as Proxy>::Event,
        _: &(),
        _: &WaylandConnection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter { serial, surface, .. } if app.is_primary_keyboard(keyboard) => {
                let surface = surface.id().protocol_id();
                app.keyboard_enters += 1;
                app.keyboard_serial = serial;
                app.keyboard_focus.push(KeyboardFocus::Enter { surface });
            }
            wl_keyboard::Event::Leave { surface, .. } if app.is_primary_keyboard(keyboard) => {
                app.keyboard_focus.push(KeyboardFocus::Leave {
                    surface: surface.id().protocol_id(),
                })
            }
            wl_keyboard::Event::Enter { .. } | wl_keyboard::Event::Leave { .. } => {}
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(value),
                ..
            } => app.keys.push((key, value as u32)),
            _ => {}
        }
    }
}
