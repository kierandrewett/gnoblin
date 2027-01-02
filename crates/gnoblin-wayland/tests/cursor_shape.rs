//! The cursor shape path, end to end: a real client names a pointer shape through
//! `wp_cursor_shape_v1`, the session draws the themed cursor into the frame, and a
//! screencopy with `overlay_cursor` shows the result.
//!
//! A client that draws its own cursor instead (`wl_pointer.set_cursor` with a surface) is read back the same way, on
//! the software, GLES and Vulkan renderers: its pixels at the pointer minus its hotspot.
//!
//! The session reads its theme from `XCURSOR_PATH` in the process environment, and
//! this workspace forbids `unsafe`, so the environment cannot be set in-process. Each
//! test therefore re-runs this test binary as a child with its own `XCURSOR_PATH` and
//! runs the session there. The child is selected by [`CHILD_MARKER`].
//!
//! The last tests put a plugin on the session's tree and have it choose the cursor (`Seat.cursor_*`): what is drawn is
//! read back the same way, through the screencopy overlay.

use gnoblin_wayland_testkit::stock;

use std::fs::File;
use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use gnoblin_backend::InputEvent;
use gnoblin_backend::headless::{Headless, HeadlessConfig};
use gnoblin_config::Protocols;
use gnoblin_cursor::ProviderKind;
use gnoblin_render::transaction::{
    ClassInfo, Code, PropertyInfo, TreeChange, TreeOp, TreeTransaction, TreeValue, ValueType,
};
use gnoblin_types::{DeviceId, NodeId, Point, Rect};
use gnoblin_wayland::{
    Config, ControlHandle, CursorSettings, LoopError, Server, SessionSnapshot, TreeBatch, TreeHooks, TreeQueue,
};
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum};
use wayland_protocols::wp::cursor_shape::v1::client::{wp_cursor_shape_device_v1, wp_cursor_shape_manager_v1};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols_wlr::screencopy::v1::client::{zwlr_screencopy_frame_v1, zwlr_screencopy_manager_v1};

const TIMEOUT: Duration = Duration::from_secs(10);

/// Set in the environment of the child that runs a test's session; holds the test name.
const CHILD_MARKER: &str = "GNOBLIN_CURSOR_SHAPE_CHILD";

/// The window's pixels: opaque red, in the byte order `wl_shm` stores `argb8888` in.
const RED: u32 = 0xFFFF_0000;
/// The compositor background: opaque black.
const BLACK: u32 = 0xFF00_0000;
/// The solid colour the `default` cursor file is painted with.
const GREEN: u32 = 0xFF00_FF00;
/// The solid colour the `text` cursor file is painted with.
const BLUE: u32 = 0xFF00_00FF;

/// The cursor size the theme files and the configuration both use.
const CURSOR_SIZE: u16 = 24;
/// The theme the tests install and configure.
const THEME: &str = "gnoblin-test";
/// A second theme, applied by a committed configuration during a test.
const LIVE_THEME: &str = "gnoblin-live";

/// What a test body reads from its session.
#[derive(Clone)]
struct Handle {
    socket: PathBuf,
    control: ControlHandle,
    observation: Arc<Mutex<SessionSnapshot>>,
}

impl Handle {
    /// Waits for the observation to satisfy `predicate`, or fails with the last one.
    fn wait_for(&self, predicate: impl Fn(&SessionSnapshot) -> bool) -> SessionSnapshot {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let observation = self.observation.lock().expect("the observation lock").clone();
            if predicate(&observation) {
                return observation;
            }
            assert!(
                Instant::now() < deadline,
                "the session never reached the expected state: {observation:#?}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// The geometry of the window of `app_id`, once it is mapped.
    fn window(&self, app_id: &str) -> Rect {
        let observation = self.wait_for(|observation| {
            observation
                .windows()
                .any(|window| window.app_id == app_id && window.mapped)
        });
        observation
            .windows()
            .find(|window| window.app_id == app_id)
            .expect("the window")
            .geometry
    }

    /// The geometry of the only window, once it is mapped.
    fn only_window(&self) -> Rect {
        let observation = self.wait_for(|observation| observation.only().is_some_and(|window| window.mapped));
        observation.only().expect("one mapped window").geometry
    }

    /// Moves the pointer to `at` in the first output's logical space.
    fn move_pointer(&self, at: Point) {
        let observation = self.wait_for(|observation| !observation.outputs().is_empty());
        self.control.inject_input(InputEvent::PointerMotion {
            device: DeviceId::VIRTUAL,
            output: observation.outputs()[0],
            position: at,
        });
    }

    /// Presses or releases the left button where the pointer is.
    fn left_button(&self, pressed: bool) {
        self.control.inject_input(InputEvent::PointerButton {
            device: DeviceId::VIRTUAL,
            button: 0x110,
            pressed,
        });
    }
}

/// Stops the session when the worker finishes, including when it panics.
struct StopOnDrop(ControlHandle);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// Runs a test that needs a cursor theme.
///
/// In the parent process it writes `cursors` (name and solid colour) into a theme
/// directory and re-runs the current test as a child whose `XCURSOR_PATH` is that
/// directory. In the child it starts the session with `theme` and runs `body`.
fn with_theme(test: &str, theme: &str, cursors: &[(&str, u32)], body: impl FnOnce(&Handle) + Send + 'static) {
    in_theme_child(test, cursors, || run_session(theme, body));
}

/// [`with_theme`] on the renderer `config` selects. A renderer this machine cannot make is skipped with a note.
fn with_theme_on(
    test: &str,
    config: HeadlessConfig,
    cursors: &[(&str, u32)],
    body: impl FnOnce(&Handle) + Send + 'static,
) {
    in_theme_child(test, cursors, || match Headless::with_config(config) {
        Ok(backend) => run_session_on(backend, THEME, TreeHooks::default(), body),
        Err(error) => println!("skipping {test}: {error} (the renderer is not available on this machine)"),
    });
}

/// [`with_theme`] for a test that has a plugin on the session's tree: `body` is given the plugin's side of it.
fn with_plugin_theme(
    test: &str,
    theme: &str,
    cursors: &[(&str, u32)],
    body: impl FnOnce(&Handle, &Plugin) + Send + 'static,
) {
    in_theme_child(test, cursors, || {
        let (plugin, hooks) = Plugin::new();
        run_session_with(theme, hooks, move |session| body(session, &plugin));
    });
}

/// The parent/child split of [`with_theme`]: the parent installs the theme and re-runs `test` as a child; the child
/// runs `run`.
fn in_theme_child(test: &str, cursors: &[(&str, u32)], run: impl FnOnce()) {
    let themes = tempfile::tempdir().expect("a theme directory");
    if std::env::var(CHILD_MARKER).as_deref() == Ok(test) {
        run();
        return;
    }
    for (name, colour) in cursors {
        install_cursor(themes.path(), THEME, name, *colour);
    }
    let status = Command::new(std::env::current_exe().expect("this test binary"))
        .args([test, "--exact", "--nocapture", "--test-threads=1"])
        .env("XCURSOR_PATH", themes.path())
        .env(CHILD_MARKER, test)
        .status()
        .expect("the child test process starts");
    assert!(status.success(), "the child session for {test} failed: {status}");
}

/// Starts a session with cursor theme `theme`, runs `body` on a worker, and joins both.
fn run_session(theme: &str, body: impl FnOnce(&Handle) + Send + 'static) {
    run_session_with(theme, TreeHooks::default(), body);
}

/// [`run_session`] with a tree for a plugin to hold.
fn run_session_with(theme: &str, tree: TreeHooks, body: impl FnOnce(&Handle) + Send + 'static) {
    run_session_on(Headless::new(), theme, tree, body);
}

/// [`run_session_with`] on `backend`.
fn run_session_on(backend: Headless, theme: &str, tree: TreeHooks, body: impl FnOnce(&Handle) + Send + 'static) {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let socket = directory.path().join("wayland-0.sock");
    let config = Config {
        socket_path: Some(socket.clone()),
        protocols: Protocols::default(),
        cursor: CursorSettings {
            theme: theme.to_owned(),
            size: CURSOR_SIZE,
            providers: vec![ProviderKind::Xcursor],
        },
        tree,
        ..crate::stock::config()
    };
    let server = Server::new(Box::new(backend), config).expect("the session starts");
    let handle = Handle {
        socket,
        control: server.control(),
        observation: server.observation(),
    };
    // The screencopy reads what the cursor and window look like once landed, so the open
    // fade is off here; the fade is covered by the renderer's own tests.
    handle.control.set_reduced_motion(true);
    let worker = thread::spawn({
        let handle = handle.clone();
        move || {
            let _stop = StopOnDrop(handle.control.clone());
            body(&handle);
        }
    });
    let outcome: Result<(), LoopError> = server.run();
    if let Err(payload) = worker.join() {
        std::panic::resume_unwind(payload);
    }
    outcome.expect("the loop stops cleanly");
}

/// Appends a native-endian `u32` to an Xcursor file being built.
fn push(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

/// Writes a one-image Xcursor file of a solid `colour` at `<themes>/<theme>/cursors/<name>`.
fn install_cursor(themes: &Path, theme: &str, name: &str, colour: u32) {
    let directory = themes.join(theme).join("cursors");
    std::fs::create_dir_all(&directory).expect("a theme directory");
    let size = u32::from(CURSOR_SIZE);
    let mut bytes = Vec::new();
    // File header: magic, header length, version, table-of-contents length.
    bytes.extend_from_slice(b"Xcur");
    push(&mut bytes, 16);
    push(&mut bytes, 0x0001_0000);
    push(&mut bytes, 1);
    // One table-of-contents entry: an image of the nominal size, at offset 28.
    push(&mut bytes, 0xfffd_0002);
    push(&mut bytes, size);
    push(&mut bytes, 28);
    // Image chunk: header length, type, subtype, version, width, height, hotspot, delay.
    push(&mut bytes, 36);
    push(&mut bytes, 0xfffd_0002);
    push(&mut bytes, size);
    push(&mut bytes, 1);
    push(&mut bytes, size);
    push(&mut bytes, size);
    push(&mut bytes, 0);
    push(&mut bytes, 0);
    push(&mut bytes, 0);
    for _ in 0..size * size {
        push(&mut bytes, colour);
    }
    File::create(directory.join(name))
        .and_then(|mut file| file.write_all(&bytes))
        .expect("a cursor file");
}

/// A `wl_shm` buffer filled with a solid colour, read back through the file it lives in.
struct Shm {
    file: File,
    buffer: wl_buffer::WlBuffer,
    width: u32,
    height: u32,
    stride: u32,
}

impl Shm {
    fn new(client: &Client, width: u32, height: u32, colour: u32) -> Self {
        let stride = width * 4;
        let length = (stride * height) as usize;
        let mut file = tempfile::tempfile().expect("a shared memory file");
        let mut bytes = Vec::with_capacity(length);
        for _ in 0..width * height {
            bytes.extend_from_slice(&colour.to_ne_bytes());
        }
        file.write_all(&bytes).expect("the pixels");
        let shm = client.shm.as_ref().expect("wl_shm");
        let pool: wl_shm_pool::WlShmPool = shm.create_pool(file.as_fd(), length as i32, &client.qh, ());
        let buffer = pool.create_buffer(
            0,
            width as i32,
            height as i32,
            stride as i32,
            wl_shm::Format::Argb8888,
            &client.qh,
            (),
        );
        Self {
            file,
            buffer,
            width,
            height,
            stride,
        }
    }

    /// One pixel of the buffer, as a native-endian `argb8888` word.
    fn pixel(&self, x: u32, y: u32) -> u32 {
        let mut bytes = [0u8; 4];
        let offset = u64::from(y) * u64::from(self.stride) + u64::from(x) * 4;
        self.file.read_exact_at(&mut bytes, offset).expect("a pixel");
        u32::from_ne_bytes(bytes)
    }
}

/// The events one client records.
#[derive(Default)]
struct App {
    pointer: Option<wl_pointer::WlPointer>,
    enter_serial: Option<u32>,
    button_serial: Option<u32>,
    seat: Option<wl_seat::WlSeat>,
    screencopy_size: Option<(u32, u32, u32)>,
    screencopy_ready: u32,
    screencopy_failed: u32,
    /// The frame callbacks answered.
    frames_done: u32,
}

/// One client connection and the globals it bound.
struct Client {
    _connection: Connection,
    queue: EventQueue<App>,
    qh: QueueHandle<App>,
    state: App,
    shm: Option<wl_shm::WlShm>,
    compositor: Option<wl_compositor::WlCompositor>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    shapes: Option<wp_cursor_shape_manager_v1::WpCursorShapeManagerV1>,
    screens: Option<zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1>,
    output: Option<wl_output::WlOutput>,
    toplevel: Option<xdg_toplevel::XdgToplevel>,
}

impl Client {
    fn connect(socket: &Path) -> (Connection, EventQueue<App>, GlobalList) {
        let stream = UnixStream::connect(socket).expect("the session's socket");
        let connection = Connection::from_socket(stream).expect("a connection");
        let (globals, queue) = registry_queue_init::<App>(&connection).expect("the globals");
        (connection, queue, globals)
    }

    /// An application connection: a window, a seat with a pointer, and the shape manager.
    fn app(socket: &Path) -> Self {
        let (connection, mut queue, globals) = Self::connect(socket);
        let qh = queue.handle();
        let compositor = globals.bind(&qh, 1..=6, ()).expect("wl_compositor");
        let wm_base = globals.bind(&qh, 1..=6, ()).expect("xdg_wm_base");
        let shapes = globals.bind(&qh, 1..=1, ()).expect("wp_cursor_shape_manager_v1");
        let shm = globals.bind(&qh, 1..=1, ()).expect("wl_shm");
        let _seat: wl_seat::WlSeat = globals.bind(&qh, 1..=9, ()).expect("wl_seat");
        let mut state = App::default();
        queue.roundtrip(&mut state).expect("a roundtrip");
        Self {
            _connection: connection,
            queue,
            qh,
            state,
            shm: Some(shm),
            compositor: Some(compositor),
            wm_base: Some(wm_base),
            shapes: Some(shapes),
            screens: None,
            output: None,
            toplevel: None,
        }
    }

    /// A capture connection: screencopy and the output, on the session socket.
    fn capturer(socket: &Path) -> Self {
        let (connection, mut queue, globals) = Self::connect(socket);
        let qh = queue.handle();
        let shm = globals.bind(&qh, 1..=1, ()).expect("wl_shm");
        let screens = globals.bind(&qh, 1..=3, ()).expect("zwlr_screencopy_manager_v1");
        let output = globals.bind(&qh, 1..=4, ()).expect("wl_output");
        let mut state = App::default();
        queue.roundtrip(&mut state).expect("a roundtrip");
        Self {
            _connection: connection,
            queue,
            qh,
            state,
            shm: Some(shm),
            compositor: None,
            wm_base: None,
            shapes: None,
            screens: Some(screens),
            output: Some(output),
            toplevel: None,
        }
    }

    fn roundtrip(&mut self) {
        self.queue.roundtrip(&mut self.state).expect("a roundtrip");
    }

    /// Reads events until `predicate` holds for this client's state.
    fn wait_until(&mut self, predicate: impl Fn(&App) -> bool, what: &str) {
        let deadline = Instant::now() + TIMEOUT;
        while !predicate(&self.state) {
            assert!(Instant::now() < deadline, "the client never saw {what}");
            self.roundtrip();
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Maps a red window of the given size and leaves it mapped for the test.
    fn map_red_window(&mut self, width: u32, height: u32) {
        self.map_window("org.gnoblin.Red", width, height, RED);
    }

    /// Maps a window of `app_id` filled with `colour` and leaves it mapped for the test.
    fn map_window(&mut self, app_id: &str, width: u32, height: u32, colour: u32) {
        let compositor = self.compositor.clone().expect("wl_compositor");
        let wm_base = self.wm_base.clone().expect("xdg_wm_base");
        let surface = compositor.create_surface(&self.qh, ());
        let xdg = wm_base.get_xdg_surface(&surface, &self.qh, ());
        let toplevel = xdg.get_toplevel(&self.qh, ());
        toplevel.set_app_id(app_id.to_owned());
        toplevel.set_title(app_id.to_owned());
        surface.commit();
        self.roundtrip();
        let shm = Shm::new(self, width, height, colour);
        surface.attach(Some(&shm.buffer), 0, 0);
        surface.damage(0, 0, width as i32, height as i32);
        surface.commit();
        self.roundtrip();
        // The window and its buffer stay alive for the rest of the test.
        self.toplevel = Some(toplevel.clone());
        std::mem::forget((surface, xdg, toplevel, shm));
    }

    /// Asks the compositor to resize the window from its bottom-right corner, naming the press the client last saw.
    fn request_resize(&mut self) {
        self.wait_until(|state| state.button_serial.is_some(), "the button press");
        let serial = self.state.button_serial.expect("a press serial");
        let seat = self.state.seat.clone().expect("the seat");
        let toplevel = self.toplevel.clone().expect("a mapped window");
        toplevel.resize(&seat, serial, xdg_toplevel::ResizeEdge::BottomRight);
        self.roundtrip();
    }

    /// Names `shape` for the pointer over the window, once the pointer has entered it.
    fn set_pointer_shape(&mut self, shape: wp_cursor_shape_device_v1::Shape) {
        self.wait_until(|state| state.enter_serial.is_some(), "the pointer enter");
        let serial = self.state.enter_serial.expect("an enter serial");
        let pointer = self.state.pointer.clone().expect("a pointer");
        let shapes = self.shapes.clone().expect("the shape manager");
        let device = shapes.get_pointer(&pointer, &self.qh, ());
        device.set_shape(serial, shape);
        self.roundtrip();
        device.destroy();
    }

    /// A screencopy of the whole output, with the cursor when `overlay` is 1.
    fn capture(&mut self, overlay: i32) -> Shm {
        let screens = self.screens.clone().expect("the screencopy manager");
        let output = self.output.clone().expect("an output");
        self.state.screencopy_size = None;
        let frame: zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1 =
            screens.capture_output(overlay, &output, &self.qh, ());
        self.wait_until(|state| state.screencopy_size.is_some(), "the screencopy buffer size");
        let (width, height, _stride) = self.state.screencopy_size.expect("a buffer size");
        let shm = Shm::new(self, width, height, BLACK);
        let ready_before = self.state.screencopy_ready;
        frame.copy(&shm.buffer);
        self.wait_until(
            |state| state.screencopy_ready > ready_before || state.screencopy_failed > 0,
            "the screencopy frame ready",
        );
        assert_eq!(self.state.screencopy_failed, 0, "the screencopy failed");
        frame.destroy();
        shm
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for App {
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

impl Dispatch<wl_seat::WlSeat, ()> for App {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
            && capabilities.contains(wl_seat::Capability::Pointer)
            && state.pointer.is_none()
        {
            state.pointer = Some(seat.get_pointer(qh, ()));
            state.seat = Some(seat.clone());
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter { serial, .. } => state.enter_serial = Some(serial),
            wl_pointer::Event::Button { serial, .. } => state.button_serial = Some(serial),
            _ => {}
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for App {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for App {
    fn event(
        _: &mut Self,
        surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
        }
    }
}

impl Dispatch<zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer {
                format: WEnum::Value(_),
                width,
                height,
                stride,
            } => state.screencopy_size = Some((width, height, stride)),
            zwlr_screencopy_frame_v1::Event::Ready { .. } => state.screencopy_ready += 1,
            zwlr_screencopy_frame_v1::Event::Failed => state.screencopy_failed += 1,
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.frames_done += 1;
        }
    }
}

wayland_client::delegate_noop!(App: ignore wl_compositor::WlCompositor);
wayland_client::delegate_noop!(App: ignore wl_shm::WlShm);
wayland_client::delegate_noop!(App: ignore wl_shm_pool::WlShmPool);
wayland_client::delegate_noop!(App: ignore wl_buffer::WlBuffer);
wayland_client::delegate_noop!(App: ignore wl_surface::WlSurface);
wayland_client::delegate_noop!(App: ignore wl_output::WlOutput);
wayland_client::delegate_noop!(App: ignore xdg_toplevel::XdgToplevel);
wayland_client::delegate_noop!(App: ignore wp_cursor_shape_manager_v1::WpCursorShapeManagerV1);
wayland_client::delegate_noop!(App: ignore wp_cursor_shape_device_v1::WpCursorShapeDeviceV1);
wayland_client::delegate_noop!(App: ignore zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1);

/// A point a little inside the cursor image, so the same sample lands on the cursor
/// whatever its hotspot.
fn tip_sample(at: Point) -> (u32, u32) {
    ((at.x + 2) as u32, (at.y + 2) as u32)
}

/// Screencopies with the cursor until `done` accepts one. The pointer's motion is
/// queued on the compositor, so the first frame may still show the cursor at its old
/// place; this waits, bounded by `TIMEOUT`, for the frame to show the new one.
fn capture_until(capture: &mut Client, done: impl Fn(&Shm) -> bool) -> Shm {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let frame = capture.capture(1);
        if done(&frame) {
            return frame;
        }
        assert!(Instant::now() < deadline, "the frame never showed the expected cursor");
        thread::sleep(Duration::from_millis(10));
    }
}

/// Whether `frame` differs from `bare` in the cursor's box at `at`.
fn differs_near(frame: &Shm, bare: &Shm, at: Point) -> bool {
    let (x0, y0) = (at.x as u32, at.y as u32);
    (y0..y0 + 26).any(|y| (x0..x0 + 26).any(|x| frame.pixel(x, y) != bare.pixel(x, y)))
}

/// A pointer position inside the window, away from its edges.
fn pointer_inside(window: Rect) -> Point {
    Point::new(window.x + 50, window.y + 50)
}

/// Maps the red window, places the pointer over it and names `shape` for it.
fn pointer_over_window(app: &mut Client, session: &Handle, shape: wp_cursor_shape_device_v1::Shape) -> Point {
    app.map_red_window(200, 150);
    let at = pointer_inside(session.only_window());
    session.move_pointer(at);
    app.set_pointer_shape(shape);
    at
}

#[test]
fn a_pointer_shape_is_drawn_by_the_screencopy_overlay_and_not_without_it() {
    with_theme(
        "a_pointer_shape_is_drawn_by_the_screencopy_overlay_and_not_without_it",
        THEME,
        &[("default", GREEN)],
        |session| {
            let mut app = Client::app(&session.socket);
            let at = pointer_over_window(&mut app, session, wp_cursor_shape_device_v1::Shape::Default);
            let mut capture = Client::capturer(&session.socket);
            let (x, y) = tip_sample(at);
            let with_cursor = capture_until(&mut capture, |frame| frame.pixel(x, y) == GREEN);
            assert_eq!(
                with_cursor.pixel(x, y),
                GREEN,
                "the overlay draws the themed cursor at the pointer"
            );
            let without_cursor = capture.capture(0);
            assert_eq!(
                without_cursor.pixel(x, y),
                RED,
                "without the overlay the window shows through"
            );
        },
    );
}

#[test]
fn a_missing_theme_falls_back_to_the_built_in_arrow_with_its_tip_at_the_pointer() {
    with_theme(
        "a_missing_theme_falls_back_to_the_built_in_arrow_with_its_tip_at_the_pointer",
        "gnoblin-missing",
        &[],
        |session| {
            let mut app = Client::app(&session.socket);
            let at = pointer_over_window(&mut app, session, wp_cursor_shape_device_v1::Shape::Default);
            let mut capture = Client::capturer(&session.socket);
            let without_cursor = capture.capture(0);
            let with_cursor = capture_until(&mut capture, |frame| differs_near(frame, &without_cursor, at));

            // The built-in arrow is drawn: some pixels differ from the bare frame. The
            // first differing pixel in reading order is the arrow's top row, which sits at
            // the pointer's tip.
            let first = (0..without_cursor.height)
                .flat_map(|y| (0..without_cursor.width).map(move |x| (x, y)))
                .find(|&(x, y)| with_cursor.pixel(x, y) != without_cursor.pixel(x, y))
                .expect("the built-in arrow draws over the window");
            let (fx, fy) = (i64::from(first.0), i64::from(first.1));
            assert!(
                (fx - i64::from(at.x)).abs() <= 2 && (fy - i64::from(at.y)).abs() <= 2,
                "the arrow's tip sits at the pointer: first changed pixel {first:?}, pointer {at:?}"
            );
        },
    );
}

#[test]
fn the_default_and_text_shapes_draw_different_cursors_at_the_same_size() {
    with_theme(
        "the_default_and_text_shapes_draw_different_cursors_at_the_same_size",
        THEME,
        &[("default", GREEN), ("text", BLUE)],
        |session| {
            let mut app = Client::app(&session.socket);
            let at = pointer_over_window(&mut app, session, wp_cursor_shape_device_v1::Shape::Default);
            let (x, y) = tip_sample(at);
            let mut capture = Client::capturer(&session.socket);
            let default = capture_until(&mut capture, |frame| frame.pixel(x, y) == GREEN);

            app.set_pointer_shape(wp_cursor_shape_device_v1::Shape::Text);
            let text = capture_until(&mut capture, |frame| frame.pixel(x, y) == BLUE);
            assert_ne!(
                default.pixel(x, y),
                text.pixel(x, y),
                "the text shape draws a different cursor"
            );
        },
    );
}

#[test]
fn a_committed_cursor_theme_replaces_the_one_in_force() {
    with_theme(
        "a_committed_cursor_theme_replaces_the_one_in_force",
        THEME,
        &[("default", GREEN)],
        |session| {
            // The child's XCURSOR_PATH holds the first theme; a second one is written beside it.
            let themes = std::env::var_os("XCURSOR_PATH").expect("the theme directory");
            install_cursor(Path::new(&themes), LIVE_THEME, "default", BLUE);
            let mut app = Client::app(&session.socket);
            let at = pointer_over_window(&mut app, session, wp_cursor_shape_device_v1::Shape::Default);
            let (x, y) = tip_sample(at);
            let mut capture = Client::capturer(&session.socket);
            capture_until(&mut capture, |frame| frame.pixel(x, y) == GREEN);

            session.control.set_cursor_settings(CursorSettings {
                theme: LIVE_THEME.to_owned(),
                size: CURSOR_SIZE,
                providers: vec![ProviderKind::Xcursor],
            });
            capture_until(&mut capture, |frame| frame.pixel(x, y) == BLUE);
        },
    );
}

// ---- The cursor a plugin chooses ----------------------------------------------------------------------------------

/// The solid colour of the image a plugin draws as the cursor: opaque magenta.
const MAGENTA: u32 = 0xFFFF_00FF;

/// The schema the plugin is served: the main seat, the values of it that make up the cursor, its grab, and a plain node
/// to hold one.
struct SeatClasses;

impl ClassInfo for SeatClasses {
    fn has_class(&self, class: &str) -> bool {
        matches!(class, "seat" | "node")
    }

    fn property(&self, class: &str, key: &str) -> Option<PropertyInfo> {
        let kind = match (class, key) {
            ("node", "x" | "y" | "width" | "height") => ValueType::Double,
            ("seat", "cursor_shape") => ValueType::Text,
            ("seat", "cursor_image") => ValueType::Bytes,
            ("seat", "cursor_hotspot_x" | "cursor_hotspot_y") => ValueType::Int,
            ("seat", "cursor_hidden") => ValueType::Bool,
            _ => return None,
        };
        Some(PropertyInfo {
            kind,
            readonly: false,
            animated: false,
        })
    }

    fn has_method(&self, class: &str, method: &str) -> bool {
        class == "seat" && matches!(method, "grab" | "ungrab")
    }
}

/// The plugin's side of the session: the tree it holds and everything the compositor published to it.
#[derive(Clone)]
struct Plugin {
    queue: TreeQueue,
    batches: Arc<Mutex<Vec<TreeBatch>>>,
}

impl Plugin {
    fn new() -> (Self, TreeHooks) {
        let queue = TreeQueue::default();
        let batches: Arc<Mutex<Vec<TreeBatch>>> = Arc::default();
        let hooks = TreeHooks {
            queue: queue.clone(),
            classes: Arc::new(SeatClasses),
            publish: {
                let batches = Arc::clone(&batches);
                Arc::new(move |batch| batches.lock().expect("the batch lock").push(batch))
            },
            ..TreeHooks::default()
        };
        (Self { queue, batches }, hooks)
    }

    /// Takes the tree, as a connected plugin does.
    fn attach(&self) {
        self.queue.read(|scene, _| scene.set_holder_attached(true));
    }

    /// Lets go of the tree, as a plugin whose connection dropped does.
    fn detach(&self) {
        self.queue.read(|scene, _| scene.set_holder_attached(false));
    }

    /// The main seat's node, once the compositor announced it.
    fn seat(&self) -> NodeId {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let found = self.batches.lock().expect("the batch lock").iter().find_map(|batch| {
                batch.changes.iter().find_map(|change| match change {
                    TreeChange::Created { node, class, .. } if class == "seat" => Some(*node),
                    _ => None,
                })
            });
            if let Some(found) = found {
                return found;
            }
            assert!(Instant::now() < deadline, "the compositor never announced its seat");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// The last value the compositor published for the seat's `key`.
    fn published(&self, key: &str) -> Option<TreeValue> {
        let seat = self.seat();
        self.batches
            .lock()
            .expect("the batch lock")
            .iter()
            .flat_map(|batch| batch.changes.iter())
            .filter_map(|change| match change {
                TreeChange::Set { node, key: name, value } if *node == seat && name == key => Some(value.clone()),
                _ => None,
            })
            .next_back()
    }

    /// Writes `values` on the seat in one transaction, built again on the newest batch when the compositor published
    /// meanwhile.
    fn write(&self, values: &[(&str, TreeValue)]) {
        let seat = self.seat();
        self.run(
            values
                .iter()
                .map(|(key, value)| TreeOp::Set {
                    node: seat,
                    key: (*key).to_owned(),
                    value: value.clone(),
                    timing: None,
                })
                .collect(),
        );
    }

    /// Calls `method` on the seat with `args` and `text`.
    fn call(&self, method: &str, args: Vec<i64>, text: &str) {
        self.run(vec![TreeOp::TreeCall {
            node: self.seat(),
            method: method.to_owned(),
            args,
            token: 1,
            text: gnoblin_secret::SecretText::new(text),
        }]);
    }

    /// Applies `ops` as one transaction, built again on the newest batch when the compositor published meanwhile.
    fn run(&self, ops: Vec<TreeOp>) {
        for _ in 0..100 {
            let base = self
                .batches
                .lock()
                .expect("the batch lock")
                .last()
                .map_or(0, |batch| batch.serial);
            let (sender, receiver) = std::sync::mpsc::channel();
            self.queue.submit(
                base,
                TreeTransaction::new(ops.clone()),
                || true,
                move |_, result| {
                    let _ = sender.send(result.map_err(|refusal| refusal.code));
                },
            );
            match receiver.recv_timeout(TIMEOUT).expect("the plugin's write is answered") {
                Ok(_) => return,
                Err(Code::StaleBase) => thread::sleep(Duration::from_millis(10)),
                Err(code) => panic!("the plugin's write was refused: {code:?}"),
            }
        }
        panic!("the plugin's write stayed stale");
    }
}

/// The CRC-32 a PNG chunk ends in.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// The Adler-32 a zlib stream ends in.
fn adler32(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in bytes {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

/// A square PNG of `edge` pixels, all `rgba`, written with a stored deflate block so no encoder is needed.
fn solid_png(edge: u32, rgba: [u8; 4]) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend(data);
        out.extend(&body);
        out.extend(crc32(&body).to_be_bytes());
    }
    let mut raw = Vec::new();
    for _ in 0..edge {
        // Each scanline starts with its filter type, none.
        raw.extend([0]);
        for _ in 0..edge {
            raw.extend(rgba);
        }
    }
    let length = u16::try_from(raw.len()).expect("a small image");
    let mut zlib = vec![0x78, 0x01, 0x01];
    zlib.extend(length.to_le_bytes());
    zlib.extend((!length).to_le_bytes());
    zlib.extend(&raw);
    zlib.extend(adler32(&raw).to_be_bytes());
    let mut header = Vec::new();
    header.extend(edge.to_be_bytes());
    header.extend(edge.to_be_bytes());
    header.extend([8, 6, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &header);
    chunk(&mut out, b"IDAT", &zlib);
    chunk(&mut out, b"IEND", &[]);
    out
}

#[test]
fn a_plugins_cursor_shape_replaces_the_clients_until_the_plugin_clears_it() {
    with_plugin_theme(
        "a_plugins_cursor_shape_replaces_the_clients_until_the_plugin_clears_it",
        THEME,
        &[("default", GREEN), ("text", BLUE)],
        |session, plugin| {
            let mut app = Client::app(&session.socket);
            let at = pointer_over_window(&mut app, session, wp_cursor_shape_device_v1::Shape::Default);
            let (x, y) = tip_sample(at);
            let mut capture = Client::capturer(&session.socket);
            capture_until(&mut capture, |frame| frame.pixel(x, y) == GREEN);

            plugin.attach();
            plugin.write(&[("cursor_shape", TreeValue::Text("text".to_owned()))]);
            capture_until(&mut capture, |frame| frame.pixel(x, y) == BLUE);

            plugin.write(&[("cursor_shape", TreeValue::Text(String::new()))]);
            capture_until(&mut capture, |frame| frame.pixel(x, y) == GREEN);
        },
    );
}

#[test]
fn a_plugin_that_hides_the_cursor_shows_none_and_a_plugin_that_detaches_gives_it_back() {
    with_plugin_theme(
        "a_plugin_that_hides_the_cursor_shows_none_and_a_plugin_that_detaches_gives_it_back",
        THEME,
        &[("default", GREEN)],
        |session, plugin| {
            let mut app = Client::app(&session.socket);
            let at = pointer_over_window(&mut app, session, wp_cursor_shape_device_v1::Shape::Default);
            let (x, y) = tip_sample(at);
            let mut capture = Client::capturer(&session.socket);
            capture_until(&mut capture, |frame| frame.pixel(x, y) == GREEN);

            plugin.attach();
            plugin.write(&[("cursor_hidden", TreeValue::Bool(true))]);
            capture_until(&mut capture, |frame| frame.pixel(x, y) == RED);

            // The plugin goes with the cursor hidden: nobody is left to show it, so the compositor does.
            plugin.detach();
            capture_until(&mut capture, |frame| frame.pixel(x, y) == GREEN);
            let deadline = Instant::now() + TIMEOUT;
            while plugin.published("cursor_hidden") != Some(TreeValue::Bool(false)) {
                assert!(
                    Instant::now() < deadline,
                    "the compositor never cleared the plugin's hide"
                );
                thread::sleep(Duration::from_millis(5));
            }
        },
    );
}

#[test]
fn a_plugins_image_is_drawn_with_its_hotspot_on_the_pointer_and_wins_over_a_shape() {
    with_plugin_theme(
        "a_plugins_image_is_drawn_with_its_hotspot_on_the_pointer_and_wins_over_a_shape",
        THEME,
        &[("default", GREEN), ("text", BLUE)],
        |session, plugin| {
            let mut app = Client::app(&session.socket);
            let at = pointer_over_window(&mut app, session, wp_cursor_shape_device_v1::Shape::Default);
            let mut capture = Client::capturer(&session.socket);
            let (x, y) = (at.x as u32, at.y as u32);
            capture_until(&mut capture, |frame| frame.pixel(x + 2, y + 2) == GREEN);

            plugin.attach();
            plugin.write(&[
                ("cursor_shape", TreeValue::Text("text".to_owned())),
                ("cursor_image", TreeValue::Bytes(solid_png(4, [255, 0, 255, 255]))),
            ]);
            // The hotspot is the image's corner, so the image lies right and below the pointer.
            let frame = capture_until(&mut capture, |frame| frame.pixel(x + 1, y + 1) == MAGENTA);
            assert_ne!(
                frame.pixel(x - 1, y - 1),
                MAGENTA,
                "nothing is drawn up and left of the hotspot"
            );
            assert_eq!(frame.pixel(x + 3, y + 3), MAGENTA, "the image is four pixels square");
            assert_ne!(frame.pixel(x + 4, y + 4), MAGENTA);

            // The hotspot is the image's far corner, so the image lies up and left of the pointer.
            plugin.write(&[
                ("cursor_hotspot_x", TreeValue::Int(3)),
                ("cursor_hotspot_y", TreeValue::Int(3)),
            ]);
            let frame = capture_until(&mut capture, |frame| frame.pixel(x - 1, y - 1) == MAGENTA);
            assert_ne!(frame.pixel(x + 1, y + 1), MAGENTA);

            // Without the image the shape the plugin named is drawn.
            plugin.write(&[("cursor_image", TreeValue::Bytes(Vec::new()))]);
            capture_until(&mut capture, |frame| frame.pixel(x + 2, y + 2) == BLUE);
        },
    );
}

#[test]
fn an_image_that_is_not_a_png_draws_the_next_cursor() {
    with_plugin_theme(
        "an_image_that_is_not_a_png_draws_the_next_cursor",
        THEME,
        &[("default", GREEN), ("text", BLUE)],
        |session, plugin| {
            let mut app = Client::app(&session.socket);
            let at = pointer_over_window(&mut app, session, wp_cursor_shape_device_v1::Shape::Default);
            let (x, y) = tip_sample(at);
            let mut capture = Client::capturer(&session.socket);
            capture_until(&mut capture, |frame| frame.pixel(x, y) == GREEN);

            plugin.attach();
            plugin.write(&[
                ("cursor_image", TreeValue::Bytes(b"not a png".to_vec())),
                ("cursor_shape", TreeValue::Text("text".to_owned())),
            ]);
            capture_until(&mut capture, |frame| frame.pixel(x, y) == BLUE);

            // With no shape either, the client's cursor shows: a bad image never leaves no pointer.
            plugin.write(&[("cursor_shape", TreeValue::Text(String::new()))]);
            capture_until(&mut capture, |frame| frame.pixel(x, y) == GREEN);
        },
    );
}

#[test]
fn a_plugin_that_does_not_hold_the_tree_has_no_say_in_the_cursor() {
    with_plugin_theme(
        "a_plugin_that_does_not_hold_the_tree_has_no_say_in_the_cursor",
        THEME,
        &[("default", GREEN), ("text", BLUE)],
        |session, plugin| {
            let mut app = Client::app(&session.socket);
            let at = pointer_over_window(&mut app, session, wp_cursor_shape_device_v1::Shape::Default);
            let (x, y) = tip_sample(at);
            let mut capture = Client::capturer(&session.socket);
            capture_until(&mut capture, |frame| frame.pixel(x, y) == GREEN);

            // The write lands in the tree, but the plugin holds nothing: the compositor clears it the next frame.
            plugin.write(&[("cursor_shape", TreeValue::Text("text".to_owned()))]);
            thread::sleep(Duration::from_millis(200));
            let frame = capture.capture(1);
            assert_eq!(
                frame.pixel(x, y),
                GREEN,
                "a plugin that does not hold the tree chooses nothing"
            );
            assert_eq!(plugin.published("cursor_shape"), Some(TreeValue::Text(String::new())));
        },
    );
}

#[test]
fn a_pointer_grab_takes_the_clients_cursor_away_and_the_client_has_to_set_it_again() {
    with_plugin_theme(
        "a_pointer_grab_takes_the_clients_cursor_away_and_the_client_has_to_set_it_again",
        THEME,
        &[("default", GREEN), ("text", BLUE)],
        |session, plugin| {
            let mut app = Client::app(&session.socket);
            let at = pointer_over_window(&mut app, session, wp_cursor_shape_device_v1::Shape::Text);
            let (x, y) = tip_sample(at);
            let mut capture = Client::capturer(&session.socket);
            capture_until(&mut capture, |frame| frame.pixel(x, y) == BLUE);

            plugin.attach();
            let node = NodeId::new(0x7301);
            plugin.run(vec![TreeOp::New {
                class: "node".to_owned(),
                id: node,
            }]);
            // The client that had the pointer has left, so its cursor is not the pointer's: the arrow is.
            plugin.call("grab", vec![1, node.get() as i64], "pointer");
            capture_until(&mut capture, |frame| frame.pixel(x, y) == GREEN);

            // The pointer enters the client again when the grab ends, and the client sets its cursor as it enters.
            app.state.enter_serial = None;
            plugin.call("ungrab", vec![1], "");
            app.set_pointer_shape(wp_cursor_shape_device_v1::Shape::Text);
            capture_until(&mut capture, |frame| frame.pixel(x, y) == BLUE);
        },
    );
}

/// A drag a client's resize request started draws the resize arrow of its corner for the whole drag, whatever a plugin writes to the
/// cursor meanwhile: the window lags behind the pointer, which crosses the plugin's own nodes, and those must not turn the arrow back
/// into the plain one. A plugin that hides the cursor still hides it.
#[test]
fn a_resize_request_keeps_its_arrow_over_what_a_plugin_writes_to_the_cursor() {
    with_plugin_theme(
        "a_resize_request_keeps_its_arrow_over_what_a_plugin_writes_to_the_cursor",
        THEME,
        &[("default", GREEN), ("text", BLUE), ("se-resize", YELLOW)],
        |session, plugin| {
            let mut app = Client::app(&session.socket);
            let at = pointer_over_window(&mut app, session, wp_cursor_shape_device_v1::Shape::Text);
            let (x, y) = tip_sample(at);
            let mut capture = Client::capturer(&session.socket);
            capture_until(&mut capture, |frame| frame.pixel(x, y) == BLUE);

            plugin.attach();
            session.left_button(true);
            app.request_resize();
            capture_until(&mut capture, |frame| frame.pixel(x, y) == YELLOW);

            // The pointer crosses a node of the plugin's, which shows the plain arrow over it.
            plugin.write(&[("cursor_shape", TreeValue::Text("default".to_owned()))]);
            for _ in 0..5 {
                thread::sleep(Duration::from_millis(40));
                let frame = capture.capture(1);
                assert_eq!(
                    frame.pixel(x, y),
                    YELLOW,
                    "the drag draws {} where the arrow of its corner is {YELLOW:#x}",
                    colour(&frame, x as i32, y as i32)
                );
            }

            // A plugin that hides the cursor hides it, drag or not.
            plugin.write(&[("cursor_hidden", TreeValue::Bool(true))]);
            capture_until(&mut capture, |frame| frame.pixel(x, y) != YELLOW);

            // The release ends the drag: the plugin's shape is drawn again.
            plugin.write(&[("cursor_hidden", TreeValue::Bool(false))]);
            session.left_button(false);
            capture_until(&mut capture, |frame| frame.pixel(x, y) == GREEN);
        },
    );
}

// ---- A client's own cursor surface ---------------------------------------------------------------------------------

/// The first picture of the cursor surface: opaque yellow.
const YELLOW: u32 = 0xFFFF_FF00;
/// The picture a later commit of the cursor surface draws: opaque orange.
const ORANGE: u32 = 0xFFFF_8000;
/// The picture of a commit at buffer scale 2: opaque cyan.
const CYAN: u32 = 0xFF00_FFFF;
/// The second application's window: opaque grey.
const GREY: u32 = 0xFF80_8080;
/// The cursor surface's buffers are this many pixels on a side.
const CURSOR_EDGE: u32 = 16;

impl Client {
    /// Waits for the pointer to enter this client's window after `before`, the last enter serial it saw, and returns
    /// the new enter's serial.
    fn entered_after(&mut self, before: Option<u32>) -> u32 {
        self.wait_until(
            |state| state.enter_serial.is_some() && state.enter_serial != before,
            "the pointer enter",
        );
        self.state.enter_serial.expect("an enter serial")
    }

    /// Attaches a fresh `CURSOR_EDGE`-pixel square of `colour` to `surface`, commits it and returns the buffer, which
    /// the caller keeps alive while it is shown.
    fn draw_cursor(&mut self, surface: &wl_surface::WlSurface, colour: u32) -> Shm {
        let shm = Shm::new(self, CURSOR_EDGE, CURSOR_EDGE, colour);
        surface.attach(Some(&shm.buffer), 0, 0);
        surface.damage_buffer(0, 0, CURSOR_EDGE as i32, CURSOR_EDGE as i32);
        surface.commit();
        self.roundtrip();
        shm
    }

    /// Makes a cursor surface of `colour` and sets it as the pointer's with `hotspot`, under the enter `serial`.
    fn set_cursor_surface(&mut self, serial: u32, colour: u32, hotspot: (i32, i32)) -> (wl_surface::WlSurface, Shm) {
        let compositor = self.compositor.clone().expect("wl_compositor");
        let surface = compositor.create_surface(&self.qh, ());
        let shm = self.draw_cursor(&surface, colour);
        let pointer = self.state.pointer.clone().expect("a pointer");
        pointer.set_cursor(serial, Some(&surface), hotspot.0, hotspot.1);
        self.roundtrip();
        (surface, shm)
    }
}

/// A pixel position of a frame from a point that the test keeps inside the output.
fn pixel_at(x: i32, y: i32) -> (u32, u32) {
    (
        u32::try_from(x).expect("inside the output"),
        u32::try_from(y).expect("inside the output"),
    )
}

/// Whether `frame` shows `colour` at (`x`, `y`).
fn shows(frame: &Shm, x: i32, y: i32, colour: u32) -> bool {
    let (x, y) = pixel_at(x, y);
    frame.pixel(x, y) == colour
}

/// The colour at (`x`, `y`), for an assertion's message.
fn colour(frame: &Shm, x: i32, y: i32) -> String {
    let (x, y) = pixel_at(x, y);
    format!("{:#010x}", frame.pixel(x, y))
}

/// A point of `inside` a few pixels clear of `outside` and of its own edges, for a pointer to rest on: its
/// [`tip_sample`] is in `inside` alone.
fn only_in(inside: Rect, outside: Rect) -> Point {
    let reach = 6;
    let clear = |x: i32, y: i32| {
        x + reach < outside.x
            || y + reach < outside.y
            || x - reach > outside.x + outside.width as i32
            || y - reach > outside.y + outside.height as i32
    };
    (inside.y + reach..inside.y + inside.height as i32 - reach)
        .step_by(5)
        .flat_map(|y| {
            (inside.x + reach..inside.x + inside.width as i32 - reach)
                .step_by(5)
                .map(move |x| (x, y))
        })
        .find(|&(x, y)| clear(x, y))
        .map(|(x, y)| Point::new(x, y))
        .unwrap_or_else(|| panic!("no point of {inside:?} is clear of {outside:?}"))
}

/// A client sets a cursor surface over its window: the frame shows its pixels from the pointer minus its hotspot, a
/// later commit with an offset redraws it where the offset moved it and answers its frame callback, a buffer at scale
/// 2 is drawn at half its pixel size, and `set_cursor` with no surface hides it.
fn a_cursor_surface_is_drawn_at_the_pointer_minus_its_hotspot(session: &Handle) {
    let mut app = Client::app(&session.socket);
    app.map_red_window(200, 150);
    let at = pointer_inside(session.only_window());
    session.move_pointer(at);
    let serial = app.entered_after(None);
    let (cursor, _yellow) = app.set_cursor_surface(serial, YELLOW, (4, 6));
    let mut capture = Client::capturer(&session.socket);

    let (left, top) = (at.x - 4, at.y - 6);
    let edge = CURSOR_EDGE as i32;
    let frame = capture_until(&mut capture, |frame| shows(frame, left, top, YELLOW));
    for (x, y) in [
        (left + edge - 1, top),
        (left, top + edge - 1),
        (left + edge - 1, top + edge - 1),
    ] {
        assert!(
            shows(&frame, x, y, YELLOW),
            "the cursor's corner ({x}, {y}) is {}",
            colour(&frame, x, y)
        );
    }
    for (x, y) in [(left - 1, top), (left, top - 1), (left + edge, top), (left, top + edge)] {
        assert!(
            shows(&frame, x, y, RED),
            "outside the cursor ({x}, {y}) is {}",
            colour(&frame, x, y)
        );
    }
    let bare = capture.capture(0);
    assert!(
        shows(&bare, left, top, RED),
        "a capture without the cursor leaves it out"
    );

    // A later commit, as an animated cursor makes, moved by an offset: the hotspot stays on the same pixel of the
    // content, so the picture's corner moves from the pointer by the hotspot less the offset.
    let callback = cursor.frame(&app.qh, ());
    let done = app.state.frames_done;
    cursor.offset(2, 3);
    let _orange = app.draw_cursor(&cursor, ORANGE);
    let (left, top) = (at.x - 2, at.y - 3);
    let frame = capture_until(&mut capture, |frame| shows(frame, left, top, ORANGE));
    assert!(
        shows(&frame, at.x - 4, at.y - 6, RED),
        "where the cursor was shows the window again: {}",
        colour(&frame, at.x - 4, at.y - 6)
    );
    assert!(
        shows(&frame, left - 1, top, RED),
        "left of the moved cursor: {}",
        colour(&frame, left - 1, top)
    );
    app.wait_until(|state| state.frames_done > done, "the cursor surface's frame callback");
    drop(callback);

    // A buffer at scale 2 covers half its pixels in logical space.
    cursor.set_buffer_scale(2);
    let _cyan = app.draw_cursor(&cursor, CYAN);
    let half = edge / 2;
    let frame = capture_until(&mut capture, |frame| shows(frame, left, top, CYAN));
    assert!(
        shows(&frame, left + half - 1, top + half - 1, CYAN),
        "the scaled cursor's last pixel: {}",
        colour(&frame, left + half - 1, top + half - 1)
    );
    assert!(
        shows(&frame, left + half, top + half, RED),
        "past the scaled cursor: {}",
        colour(&frame, left + half, top + half)
    );

    // No surface: the pointer shows nothing.
    let pointer = app.state.pointer.clone().expect("a pointer");
    pointer.set_cursor(serial, None, 0, 0);
    app.roundtrip();
    let corner = Point::new(at.x - 8, at.y - 8);
    capture_until(&mut capture, |frame| !differs_near(frame, &bare, corner));
}

#[test]
fn a_cursor_surface_is_drawn_at_the_pointer_minus_its_hotspot_in_software() {
    with_theme_on(
        "a_cursor_surface_is_drawn_at_the_pointer_minus_its_hotspot_in_software",
        HeadlessConfig::new(),
        &[("default", GREEN)],
        a_cursor_surface_is_drawn_at_the_pointer_minus_its_hotspot,
    );
}

#[test]
fn a_cursor_surface_is_drawn_at_the_pointer_minus_its_hotspot_on_gles() {
    with_theme_on(
        "a_cursor_surface_is_drawn_at_the_pointer_minus_its_hotspot_on_gles",
        HeadlessConfig::gles(),
        &[("default", GREEN)],
        a_cursor_surface_is_drawn_at_the_pointer_minus_its_hotspot,
    );
}

#[test]
fn a_cursor_surface_is_drawn_at_the_pointer_minus_its_hotspot_on_vulkan() {
    with_theme_on(
        "a_cursor_surface_is_drawn_at_the_pointer_minus_its_hotspot_on_vulkan",
        HeadlessConfig::vulkan(),
        &[("default", GREEN)],
        a_cursor_surface_is_drawn_at_the_pointer_minus_its_hotspot,
    );
}

/// The pointer moves from a window whose client sets a cursor surface to another client's window that names a shape,
/// and back: each draws its own cursor, and the surface is drawn again once its client sets it on entering.
fn a_named_shape_from_another_client_follows_a_cursor_surface(session: &Handle) {
    let mut app = Client::app(&session.socket);
    app.map_window("org.gnoblin.Red", 200, 150, RED);
    let mut other = Client::app(&session.socket);
    other.map_window("org.gnoblin.Grey", 150, 200, GREY);
    let (red, grey) = (session.window("org.gnoblin.Red"), session.window("org.gnoblin.Grey"));
    let (on_red, on_grey) = (only_in(red, grey), only_in(grey, red));
    let mut capture = Client::capturer(&session.socket);

    session.move_pointer(on_red);
    let serial = app.entered_after(None);
    let (_cursor, _yellow) = app.set_cursor_surface(serial, YELLOW, (0, 0));
    let (x, y) = tip_sample(on_red);
    capture_until(&mut capture, |frame| frame.pixel(x, y) == YELLOW);

    session.move_pointer(on_grey);
    other.entered_after(None);
    other.set_pointer_shape(wp_cursor_shape_device_v1::Shape::Text);
    let (gx, gy) = tip_sample(on_grey);
    let frame = capture_until(&mut capture, |frame| frame.pixel(gx, gy) == BLUE);
    assert_eq!(
        frame.pixel(x, y),
        RED,
        "the cursor surface is not drawn where the pointer left it"
    );

    // Back on the first window: its client sets its cursor again as it is entered, as the protocol asks.
    session.move_pointer(on_red);
    let serial = app.entered_after(Some(serial));
    let (_again, _yellow_again) = app.set_cursor_surface(serial, YELLOW, (0, 0));
    let frame = capture_until(&mut capture, |frame| frame.pixel(x, y) == YELLOW);
    assert_eq!(
        frame.pixel(gx, gy),
        GREY,
        "the shape is not drawn where the pointer left it"
    );
}

#[test]
fn a_named_shape_from_another_client_follows_a_cursor_surface_in_software() {
    with_theme_on(
        "a_named_shape_from_another_client_follows_a_cursor_surface_in_software",
        HeadlessConfig::new(),
        &[("default", GREEN), ("text", BLUE)],
        a_named_shape_from_another_client_follows_a_cursor_surface,
    );
}

#[test]
fn a_named_shape_from_another_client_follows_a_cursor_surface_on_gles() {
    with_theme_on(
        "a_named_shape_from_another_client_follows_a_cursor_surface_on_gles",
        HeadlessConfig::gles(),
        &[("default", GREEN), ("text", BLUE)],
        a_named_shape_from_another_client_follows_a_cursor_surface,
    );
}

#[test]
fn a_named_shape_from_another_client_follows_a_cursor_surface_on_vulkan() {
    with_theme_on(
        "a_named_shape_from_another_client_follows_a_cursor_surface_on_vulkan",
        HeadlessConfig::vulkan(),
        &[("default", GREEN), ("text", BLUE)],
        a_named_shape_from_another_client_follows_a_cursor_surface,
    );
}

#[test]
fn a_plugins_cursor_shape_replaces_a_cursor_surface_until_the_plugin_clears_it() {
    with_plugin_theme(
        "a_plugins_cursor_shape_replaces_a_cursor_surface_until_the_plugin_clears_it",
        THEME,
        &[("default", GREEN), ("text", BLUE)],
        |session, plugin| {
            let mut app = Client::app(&session.socket);
            app.map_red_window(200, 150);
            let at = pointer_inside(session.only_window());
            session.move_pointer(at);
            let serial = app.entered_after(None);
            let (_cursor, _yellow) = app.set_cursor_surface(serial, YELLOW, (0, 0));
            let (x, y) = tip_sample(at);
            let mut capture = Client::capturer(&session.socket);
            capture_until(&mut capture, |frame| frame.pixel(x, y) == YELLOW);

            plugin.attach();
            plugin.write(&[("cursor_shape", TreeValue::Text("text".to_owned()))]);
            capture_until(&mut capture, |frame| frame.pixel(x, y) == BLUE);

            plugin.write(&[("cursor_shape", TreeValue::Text(String::new()))]);
            capture_until(&mut capture, |frame| frame.pixel(x, y) == YELLOW);
        },
    );
}
