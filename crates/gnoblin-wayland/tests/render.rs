//! The pixel round trip: a real client's buffer, the real compositor, real pixels.
//!
//! Everything here is end to end. A `wayland-client` connects over the session's own
//! socket, maps a toplevel, writes a solid colour into a `wl_shm` buffer and commits
//! it; the compositor's software renderer composes that buffer into its output's
//! offscreen buffer; and the test reads the result back through
//! [`ControlHandle::screenshot`]. No display, no GPU and no session of the machine's
//! own are involved.
//!
//! ## Why probes and not images
//!
//! The plan's rule for the renderer is "semantic pixel probes only across renderers;
//! full images only across candidate builds". So every assertion here samples a few
//! points and names what should be there: a red window's centre, the background where
//! the window is not, the blended value of a half-transparent window. A full-image
//! compare would pin the software path's rounding and make the GLES path's parity a
//! matter of tolerance arithmetic rather than of meaning.
//!
//! ## Both renderers, on purpose
//!
//! The tests that assert *pixels* run their body twice: once on the software path and once
//! on the GLES path (see [`for_each_renderer`]). That is the parity rule of the Renderer card
//! at the only layer that can prove it — a real client's buffer, imported and composited —
//! because the backend's own probes compare a synthetic frame, not a `wl_shm` one. A machine
//! with no surfaceless EGL context prints the reason and runs the software half only.
//!
//! ## Two threads, on purpose
//!
//! A calloop loop and the backend it drives are not `Send`, so the session runs on the
//! test's thread and the client choreography runs on a worker. That is also the real
//! arrangement: the compositor is one process and the client is another. The worker
//! talks to the session through the control handle, which is `Send`, exactly as a
//! test kit would.

use gnoblin_wayland_testkit::stock;

use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use gnoblin_backend::headless::{Headless, HeadlessConfig};
use gnoblin_types::{DeviceId, OutputId, Rect, WindowId};
use gnoblin_wayland::{
    Config, ControlHandle, FrameStats, LoopError, ManualClock, ObservedWindow, Server, SessionSnapshot, Setting,
};
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_buffer, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::wp::alpha_modifier::v1::client::{wp_alpha_modifier_surface_v1, wp_alpha_modifier_v1};
use wayland_protocols::wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1;
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

/// How long a test waits for the session to reach a state before failing.
const TIMEOUT: Duration = Duration::from_secs(10);

/// `BTN_LEFT` from `linux/input-event-codes.h`.
const BTN_LEFT: u32 = 0x110;

/// Red, in the RGBA order a probe reports.
const RED: [u8; 4] = [255, 0, 0, 255];
/// Blue, the second window's colour.
const BLUE: [u8; 4] = [0, 0, 255, 255];
/// Opaque black, the desktop background.
const BACKGROUND: [u8; 4] = [0, 0, 0, 255];

/// What a worker thread can reach of a running session.
#[derive(Clone)]
struct Handle {
    socket: PathBuf,
    control: ControlHandle,
    observation: Arc<Mutex<SessionSnapshot>>,
    frames: Arc<Mutex<FrameStats>>,
}

impl Handle {
    fn socket(&self) -> &Path {
        &self.socket
    }

    /// The window state right now.
    fn windows(&self) -> SessionSnapshot {
        self.observation.lock().expect("the observation lock").clone()
    }

    /// Waits for the window state to satisfy `predicate`, or fails with the last one.
    fn wait_for(&self, predicate: impl Fn(&SessionSnapshot) -> bool) -> SessionSnapshot {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let observation = self.windows();
            if predicate(&observation) {
                return observation;
            }
            assert!(
                Instant::now() < deadline,
                "the session never reached the expected state; last state: {observation:#?}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// The frame accounting right now.
    fn stats(&self) -> FrameStats {
        self.frames.lock().expect("the frame stats lock").clone()
    }

    /// The only output's identity.
    fn output(&self) -> OutputId {
        *self
            .windows()
            .outputs()
            .first()
            .expect("a headless session starts with one output")
    }

    /// The pixels the output currently shows.
    fn screenshot(&self) -> gnoblin_render_frame::image::Image {
        self.control
            .screenshot(self.output())
            .expect("the loop answers a screenshot request")
    }

    /// The colour at one point of the output.
    fn probe(&self, x: i32, y: i32) -> [u8; 4] {
        self.screenshot()
            .colour_at(x, y)
            .unwrap_or_else(|| panic!("the probe at ({x}, {y}) is inside the output"))
    }

    /// The colour at one point of the output once the session's clock has moved on by `milliseconds`.
    ///
    /// The loop reads the clock at the start of an iteration and answers a screenshot at its end, so an iteration
    /// already running when the clock moves would answer from a frame drawn before the move. The first screenshot is
    /// thrown away: the iteration that answers the second one began after the clock moved.
    fn probe_after(&self, clock: &ManualClock, milliseconds: u64, at: gnoblin_types::Point) -> [u8; 4] {
        clock.advance(Duration::from_millis(milliseconds));
        let _stale = self.screenshot();
        self.probe(at.x, at.y)
    }
}

/// Stops the session when the worker finishes, including when it panics: without this
/// a failing assertion would leave the loop running and hang the test.
struct StopOnDrop(ControlHandle);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// A session that has been created but is not running yet.
struct Session {
    /// Kept alive for the session's lifetime: dropping it would unlink the socket.
    #[allow(dead_code)]
    directory: tempfile::TempDir,
    server: Server,
    handle: Handle,
}

impl Session {
    /// Creates a session with motion off. Pixel tests read what a window looks like once it
    /// has landed, not how it gets there; the loop's motion runs on real elapsed time, so
    /// without this a window that maps would still be fading in when the probe reads it.
    fn start(backend: Headless) -> Self {
        let session = Self::start_live(backend);
        session.handle.control.set_reduced_motion(true);
        session
    }

    /// Creates a session whose motion runs on real elapsed time, so a window whose content
    /// arrives fades in over the open duration as it does on screen.
    fn start_live(backend: Headless) -> Self {
        Self::start_with(backend, Vec::new())
    }

    /// Creates a live session with the given compositor settings (the magnifier and the colour filter).
    fn start_with(backend: Headless, settings: Vec<Setting>) -> Self {
        Self::start_configured(
            backend,
            Config {
                settings,
                ..crate::stock::config()
            },
        )
    }

    /// Creates a session whose motion is live and runs on `clock`: an animation moves only when the test moves the
    /// clock, so a probe lands at a chosen instant of a fade and not at whatever time the loop happened to reach.
    fn start_on_clock(backend: Headless, clock: Arc<ManualClock>) -> Self {
        Self::start_configured(
            backend,
            Config {
                clock,
                ..crate::stock::config()
            },
        )
    }

    /// Creates a session from `config`, with a socket of its own.
    fn start_configured(backend: Headless, config: Config) -> Self {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let socket = directory.path().join("wayland-0.sock");
        let config = Config {
            socket_path: Some(socket.clone()),
            ..config
        };
        let server = Server::new(Box::new(backend), config).expect("the session starts");
        let handle = Handle {
            socket,
            control: server.control(),
            observation: server.observation(),
            frames: server.frames(),
        };
        Self {
            directory,
            server,
            handle,
        }
    }

    /// Runs the session on this thread and `body` on a worker, then joins both.
    fn run(self, body: impl FnOnce(&Handle) + Send + 'static) {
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
            // A failed assertion in the worker is the test's failure.
            std::panic::resume_unwind(payload);
        }
        outcome.expect("the loop stops cleanly");
    }
}

/// What the client records from the events it receives.
#[derive(Default)]
struct App {
    /// Whether to acknowledge configures. A window that stops acknowledging keeps the
    /// state it has, which is how a test gets one frame out of a move.
    ack: bool,
    acks: u32,
}

/// A real Wayland client for one connection.
struct Client {
    /// The client owns its connection so the socket closes when the client is
    /// dropped.
    #[allow(dead_code)]
    connection: Connection,
    queue: EventQueue<App>,
    state: App,
    qh: QueueHandle<App>,
    compositor: wl_compositor::WlCompositor,
    shm: wl_shm::WlShm,
    wm_base: xdg_wm_base::XdgWmBase,
    /// The buffers the client has attached, kept so the file stays mapped.
    #[allow(dead_code)]
    buffers: Vec<(wl_buffer::WlBuffer, wl_shm_pool::WlShmPool)>,
    /// The global list the client bound its globals from, kept so a test can bind more.
    globals: GlobalList,
}

/// The objects of one toplevel.
struct Window {
    surface: wl_surface::WlSurface,
    xdg_surface: xdg_surface::XdgSurface,
    #[allow(dead_code)]
    toplevel: xdg_toplevel::XdgToplevel,
}

impl Client {
    /// Connects and binds the globals this test writes into.
    fn connect(socket: &Path) -> Self {
        let stream = UnixStream::connect(socket).expect("the session is listening");
        let connection = Connection::from_socket(stream).expect("a client connection");
        let (globals, queue) = registry_queue_init::<App>(&connection).expect("the global list");
        let qh = queue.handle();
        let compositor: wl_compositor::WlCompositor = globals
            .bind(&qh, 1..=1, ())
            .expect("the session advertises wl_compositor");
        let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).expect("the session advertises wl_shm");
        let wm_base: xdg_wm_base::XdgWmBase = globals
            .bind(&qh, 1..=1, ())
            .expect("the session advertises xdg_wm_base");
        Self {
            connection,
            queue,
            state: App {
                ack: true,
                ..App::default()
            },
            qh,
            compositor,
            shm,
            wm_base,
            buffers: Vec::new(),
            globals,
        }
    }

    /// Processes every event the server has sent.
    fn roundtrip(&mut self) {
        self.queue.roundtrip(&mut self.state).expect("a round trip");
    }

    /// Creates a toplevel and commits it once, which asks for a configure.
    fn create_window(&mut self, title: &str) -> Window {
        let surface = self.compositor.create_surface(&self.qh, ());
        let xdg_surface = self.wm_base.get_xdg_surface(&surface, &self.qh, ());
        let toplevel = xdg_surface.get_toplevel(&self.qh, ());
        toplevel.set_app_id("org.gnoblin.Render".to_owned());
        toplevel.set_title(title.to_owned());
        surface.commit();
        self.roundtrip();
        Window {
            surface,
            xdg_surface,
            toplevel,
        }
    }

    /// Attaches a `width` by `height` buffer filled with `colour` and commits.
    ///
    /// The pixels are written in the buffer's own ARGB8888 order, which is the format
    /// every client uses on a little-endian machine: blue, green, red, alpha.
    fn attach_solid(&mut self, window: &Window, width: i32, height: i32, colour: [u8; 4]) {
        self.attach_with_stride(window, width, height, width * 4, colour);
    }

    /// Attaches a buffer whose rows are `stride` bytes apart.
    ///
    /// A stride wider than the packed width is what a real toolkit produces when it
    /// aligns rows, and it is the case a renderer that assumes `width * 4` reads as
    /// diagonal garbage.
    fn attach_with_stride(&mut self, window: &Window, width: i32, height: i32, stride: i32, colour: [u8; 4]) {
        let [red, green, blue, alpha] = colour;
        let pixel = [blue, green, red, alpha];
        self.attach_pixels(window, (width, height), stride, wl_shm::Format::Argb8888, pixel);
    }

    /// Attaches an `abgr2101010` buffer every pixel of which is `word`: ten bits of red (lowest), green and blue and two
    /// of alpha.
    fn attach_ten_bit(&mut self, window: &Window, width: i32, height: i32, word: u32) {
        let pixel = word.to_ne_bytes();
        self.attach_pixels(window, (width, height), width * 4, wl_shm::Format::Abgr2101010, pixel);
    }

    /// Attaches a buffer of `format` every pixel of which is the four bytes `pixel`, rows `stride` bytes apart.
    fn attach_pixels(
        &mut self,
        window: &Window,
        size: (i32, i32),
        stride: i32,
        format: wl_shm::Format,
        pixel: [u8; 4],
    ) {
        let (width, height) = size;
        let length = stride * height;
        let mut file = tempfile::tempfile().expect("a shared memory file");
        file.set_len(length as u64).expect("a buffer that big");
        let mut pixels = vec![0u8; length as usize];
        for row in 0..height as usize {
            for column in 0..width as usize {
                let start = row * stride as usize + column * 4;
                pixels[start..start + 4].copy_from_slice(&pixel);
            }
        }
        file.write_all(&pixels).expect("the buffer's pixels");
        let pool = self.shm.create_pool(file.as_fd(), length, &self.qh, ());
        let buffer = pool.create_buffer(0, width, height, stride, format, &self.qh, ());
        window.surface.attach(Some(&buffer), 0, 0);
        window.surface.damage(0, 0, width, height);
        window.surface.commit();
        self.roundtrip();
        self.buffers.push((buffer, pool));
    }

    /// Destroys the first buffer the client attached, which a client may do at any
    /// time and which must not stop the compositor's frame.
    fn destroy_first_buffer(&mut self) {
        if self.buffers.is_empty() {
            return;
        }
        let (buffer, pool) = self.buffers.remove(0);
        buffer.destroy();
        pool.destroy();
        self.roundtrip();
    }

    /// Destroys a toplevel the way a well-behaved client does: the role, then the plugin surface, then the surface.
    fn destroy(&mut self, window: Window) {
        window.toplevel.destroy();
        window.xdg_surface.destroy();
        window.surface.destroy();
        self.roundtrip();
    }

    /// Takes a toplevel off the screen the way a toolkit hides a window: it commits no buffer.
    fn unmap(&mut self, window: &Window) {
        window.surface.attach(None, 0, 0);
        window.surface.commit();
        self.roundtrip();
    }

    /// Sends a pointer press at a global position, as the backend would.
    fn click(&mut self, session: &Handle, at: gnoblin_types::Point) {
        let output = session.output();
        session
            .control
            .inject_input(gnoblin_backend::InputEvent::PointerMotion {
                device: DeviceId::VIRTUAL,
                output,
                position: at,
            });
        session
            .control
            .inject_input(gnoblin_backend::InputEvent::PointerButton {
                device: DeviceId::VIRTUAL,
                button: BTN_LEFT,
                pressed: true,
            });
        session
            .control
            .inject_input(gnoblin_backend::InputEvent::PointerButton {
                device: DeviceId::VIRTUAL,
                button: BTN_LEFT,
                pressed: false,
            });
        self.roundtrip();
    }
}

/// The centre of a rectangle, in global logical coordinates.
/// Runs `body` against every renderer this machine offers.
///
/// The software path always runs; the GLES path runs when a surfaceless EGL context can be
/// made, and prints why it did not otherwise. The same body serving both is what makes a
/// difference between them a bug in one of them rather than a difference between two probes.
fn for_each_renderer(body: impl Fn(Headless)) {
    body(Headless::new());
    match Headless::with_config(HeadlessConfig::gles()) {
        Ok(backend) => body(backend),
        Err(error) => println!("skipping the GLES half: {error} (no surfaceless EGL context on this machine)"),
    }
}

fn centre(rect: Rect) -> gnoblin_types::Point {
    gnoblin_types::Point::new(rect.x + (rect.width / 2) as i32, rect.y + (rect.height / 2) as i32)
}

/// The fallback size of the headless output, which no test changes.
fn screen() -> (i32, i32) {
    (
        gnoblin_backend::headless::DEFAULT_MODE.width as i32,
        gnoblin_backend::headless::DEFAULT_MODE.height as i32,
    )
}

/// Waits for the window's frame rectangle to be the one the test asked for.
fn wait_for_rect(session: &Handle, title: &str, rect: Rect) -> ObservedWindow {
    let observation =
        session.wait_for(|observation| observation.titled(title).is_some_and(|window| window.geometry == rect));
    observation.titled(title).expect("the window").clone()
}

/// A window must be drawn once its open fade finishes. Every other pixel test runs
/// with motion off, so none of them reaches a window that opens on real time.
#[test]
fn a_mapped_window_is_drawn_once_its_open_fade_finishes() {
    for_each_renderer(|backend| {
        let session = Session::start_live(backend);
        session.run(|session| {
            let mut client = Client::connect(session.socket());
            let window = client.create_window("Floating");
            let before = session.stats().frames;
            client.attach_solid(&window, 100, 100, RED);

            // The centre of the window reads red only once its fade has finished: while the
            // fade runs, the centre is a blend with the background.
            let deadline = Instant::now() + TIMEOUT;
            loop {
                let observation =
                    session.wait_for(|observation| observation.only().is_some_and(|window| window.mapped));
                let geometry = observation.only().expect("one window").geometry;
                let inside = centre(Rect::new(
                    geometry.x,
                    geometry.y,
                    geometry.width.min(100),
                    geometry.height.min(100),
                ));
                if session.probe(inside.x, inside.y) == RED {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "the floating window never reached full opacity; last geometry {geometry:?}"
                );
                thread::sleep(Duration::from_millis(10));
            }
            assert!(
                session.stats().frames > before,
                "the window's content and its fade were drawn as frames"
            );

            // Once the fade has settled, nothing requests another frame.
            thread::sleep(Duration::from_millis(200));
            let settled = session.stats().frames;
            thread::sleep(Duration::from_millis(400));
            assert_eq!(
                session.stats().frames,
                settled,
                "a settled floating window draws no further frames"
            );
        });
    });
}

#[test]
fn a_committed_buffer_is_drawn_where_the_window_is() {
    for_each_renderer(|backend| {
        let session = Session::start(backend);
        session.run(|session| {
            let mut client = Client::connect(session.socket());
            let window = client.create_window("Red");
            client.attach_solid(&window, 100, 100, RED);
            let observation = session.wait_for(|observation| {
                observation
                    .only()
                    .is_some_and(|window| window.mapped && window.geometry.width >= 100)
            });
            let geometry = observation.only().expect("one window").geometry;

            // The probe is the centre of the window's frame rectangle, which the 100x100
            // buffer fills from the window's origin.
            let inside = centre(Rect::new(
                geometry.x,
                geometry.y,
                geometry.width.min(100),
                geometry.height.min(100),
            ));
            assert_eq!(
                session.probe(inside.x, inside.y),
                RED,
                "the window's own pixels are drawn at the window's position"
            );

            // The far corner of the output is not covered by the window.
            let (width, height) = screen();
            assert_eq!(
                session.probe(width - 1, height - 1),
                BACKGROUND,
                "the desktop background is drawn where no window is"
            );
        });
    });
}

/// The centre of the 100x100 red buffer, which fills the window's frame from its origin.
/// The frame rectangle can be larger than the buffer, so its own centre is not red.
fn red_window_centre(session: &Handle) -> gnoblin_types::Point {
    let observation = session.wait_for(|observation| observation.only().is_some_and(|window| window.mapped));
    let geometry = observation.only().expect("one window").geometry;
    centre(Rect::new(
        geometry.x,
        geometry.y,
        geometry.width.min(100),
        geometry.height.min(100),
    ))
}

/// Green, white and the other two quadrant colours of the turned buffer below.
const GREEN: [u8; 4] = [0, 255, 0, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];

/// Waits for the pixel at `(x, y)` to be `want`, or fails naming what it was.
fn wait_for_pixel(session: &Handle, x: i32, y: i32, want: [u8; 4], what: &str) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let got = session.probe(x, y);
        if got == want {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{what}: ({x}, {y}) is {got:?}, want {want:?}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// A buffer turned a quarter (`wl_surface.set_buffer_transform(90)`) is drawn turned back as the protocol defines it
/// (the client turned its content a quarter counter-clockwise; Weston, Mutter and Smithay's renderer agree), and a
/// `wp_viewport` source rectangle, which is stated on the surface after the turn, crops the part of the buffer that
/// holds it. The buffer is 80x40 in four 40x20 quadrants (red, green / blue, white), so the surface is 40x80: its
/// top-left quarter shows the buffer's bottom-left (blue), its top-right the top-left (red), its bottom-left the
/// bottom-right (white) and its bottom-right the top-right (green).
#[test]
fn a_turned_buffer_and_its_viewport_crop_are_drawn_as_the_protocol_defines_them() {
    for_each_renderer(|backend| {
        let session = Session::start(backend);
        session.run(|session| {
            let mut client = Client::connect(session.socket());
            let compositor: wl_compositor::WlCompositor = client
                .globals
                .bind(&client.qh, 2..=4, ())
                .expect("wl_compositor at version 2 or later, for set_buffer_transform");
            let viewporter: wp_viewporter::WpViewporter = client
                .globals
                .bind(&client.qh, 1..=1, ())
                .expect("the session advertises wp_viewporter");
            let surface = compositor.create_surface(&client.qh, ());
            let xdg_surface = client.wm_base.get_xdg_surface(&surface, &client.qh, ());
            let toplevel = xdg_surface.get_toplevel(&client.qh, ());
            toplevel.set_title("Turned".to_owned());
            surface.commit();
            client.roundtrip();
            let viewport = viewporter.get_viewport(&surface, &client.qh, ());

            let (width, height) = (80usize, 40usize);
            let mut pixels = vec![0u8; width * height * 4];
            for row in 0..height {
                for column in 0..width {
                    let [red, green, blue, alpha] = match (column < 40, row < 20) {
                        (true, true) => RED,
                        (false, true) => GREEN,
                        (true, false) => BLUE,
                        (false, false) => WHITE,
                    };
                    let start = (row * width + column) * 4;
                    pixels[start..start + 4].copy_from_slice(&[blue, green, red, alpha]);
                }
            }
            let mut file = tempfile::tempfile().expect("a shared memory file");
            file.write_all(&pixels).expect("the buffer's pixels");
            let length = i32::try_from(pixels.len()).expect("a small buffer");
            let pool = client.shm.create_pool(file.as_fd(), length, &client.qh, ());
            let buffer = pool.create_buffer(0, 80, 40, 80 * 4, wl_shm::Format::Argb8888, &client.qh, ());
            surface.set_buffer_transform(wayland_client::protocol::wl_output::Transform::_90);
            surface.attach(Some(&buffer), 0, 0);
            surface.damage(0, 0, i32::MAX, i32::MAX);
            surface.commit();
            client.roundtrip();

            let observation = session.wait_for(|observation| {
                observation
                    .titled("Turned")
                    .is_some_and(|window| window.mapped && window.geometry.width >= 40 && window.geometry.height >= 80)
            });
            let origin = observation.titled("Turned").expect("the window").geometry;
            let at = |x: i32, y: i32| (origin.x + x, origin.y + y);
            for ((x, y), want, what) in [
                (at(10, 20), BLUE, "the surface's top-left shows the buffer's bottom-left"),
                (at(30, 20), RED, "its top-right the buffer's top-left"),
                (at(10, 60), WHITE, "its bottom-left the buffer's bottom-right"),
                (at(30, 60), GREEN, "its bottom-right the buffer's top-right"),
            ] {
                wait_for_pixel(session, x, y, want, what);
            }

            // The surface's bottom-left 20x40 alone: white, the buffer's bottom-right (Smithay's `to_buffer` would
            // crop the buffer's top-left, red).
            viewport.set_source(0.0, 40.0, 20.0, 40.0);
            surface.commit();
            client.roundtrip();
            // The window's content starts at its origin, which a new size may move: it is read again each time.
            let deadline = Instant::now() + TIMEOUT;
            loop {
                let origin = session.windows().titled("Turned").expect("the window").geometry;
                let probes: Vec<[u8; 4]> = [(2, 2), (17, 2), (2, 37), (17, 37), (10, 20)]
                    .into_iter()
                    .map(|(x, y)| session.probe(origin.x + x, origin.y + y))
                    .collect();
                if probes.iter().all(|pixel| *pixel == WHITE) {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "the crop of the surface's bottom-left is the buffer's bottom-right (white): {probes:?} at {origin:?}"
                );
                thread::sleep(Duration::from_millis(5));
            }
            client.buffers.push((buffer, pool));
        });
    });
}

/// The magnifier is drawn into the frame the output shows. With the pointer at the output's
/// origin the magnifier centres on the output's quarter point, so at zoom 2 a display point
/// `p` shows the source at `p / 2`: the red window, which is drawn at its own place in the
/// unmagnified frame, must appear at twice its distance from that point.
#[test]
fn the_magnifier_is_drawn_into_the_frame_the_output_shows() {
    for_each_renderer(|backend| {
        let session = Session::start_with(backend, vec![Setting::Zoom(Some(2.0))]);
        session.handle.control.set_reduced_motion(true);
        session.run(|session| {
            let mut client = Client::connect(session.socket());
            let window = client.create_window("Red");
            client.attach_solid(&window, 100, 100, RED);
            let source = red_window_centre(session);
            let (width, height) = screen();
            let display = gnoblin_types::Point::new(
                width / 2 + 2 * (source.x - width / 4),
                height / 2 + 2 * (source.y - height / 4),
            );
            assert_eq!(
                session.probe(display.x, display.y),
                RED,
                "the magnified window is drawn in the displayed frame at twice its distance from the magnifier centre"
            );
        });
    });
}

/// The colour matrix is drawn into the frame the output shows: an inverting matrix turns the
/// red window cyan in the displayed frame.
#[test]
fn the_colour_matrix_is_drawn_into_the_frame_the_output_shows() {
    const INVERT: [[f32; 5]; 4] = [
        [-1.0, 0.0, 0.0, 0.0, 1.0],
        [0.0, -1.0, 0.0, 0.0, 1.0],
        [0.0, 0.0, -1.0, 0.0, 1.0],
        [0.0, 0.0, 0.0, 1.0, 0.0],
    ];
    for_each_renderer(|backend| {
        let session = Session::start_with(backend, vec![Setting::ColourFilter(Some(INVERT))]);
        session.handle.control.set_reduced_motion(true);
        session.run(|session| {
            let mut client = Client::connect(session.socket());
            let window = client.create_window("Red");
            client.attach_solid(&window, 100, 100, RED);
            let inside = red_window_centre(session);
            let [r, g, b, _] = session.probe(inside.x, inside.y);
            assert!(
                r <= 8 && g >= 247 && b >= 247,
                "the inverted red window is cyan in the displayed frame, got [{r}, {g}, {b}]"
            );
        });
    });
}

#[test]
fn a_stride_padded_buffer_is_read_from_the_right_offsets() {
    let session = Session::start(Headless::new());
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let window = client.create_window("Padded");
        // 100 pixels of content in a 416-byte row: a renderer that read the buffer as
        // 400 bytes per row would show the damage as a diagonal smear.
        client.attach_with_stride(&window, 100, 100, 416, RED);
        let observation = session.wait_for(|observation| {
            observation
                .only()
                .is_some_and(|window| window.mapped && window.geometry.width >= 100)
        });
        let geometry = observation.only().expect("one window").geometry;
        let left = geometry.x + 1;
        let top = geometry.y + 1;
        let right = geometry.x + 99;
        let bottom = geometry.y + 99;
        assert_eq!(session.probe(left, top), RED, "the first pixel of the buffer");
        assert_eq!(session.probe(right, bottom), RED, "the last pixel of the buffer");
    });
}

/// `wl_shm` offers `abgr2101010` (`gnoblin_render_frame::shm::EXTRA_FORMATS`) and every renderer draws it: a client that
/// creates a ten-bit buffer is not disconnected for an unoffered format, and its window shows the colour.
#[test]
fn a_ten_bit_buffer_is_offered_and_drawn() {
    for_each_renderer(|backend| {
        let session = Session::start(backend);
        session.run(|session| {
            let mut client = Client::connect(session.socket());
            let window = client.create_window("Ten bits");
            // Opaque red: red 1023, green and blue 0, alpha 3.
            client.attach_ten_bit(&window, 100, 100, 3 << 30 | 1023);
            let inside = red_window_centre(session);
            assert_eq!(session.probe(inside.x, inside.y), RED, "the ten-bit window is red");
        });
    });
}

/// A `wp_single_pixel_buffer_v1` buffer stretched by a viewport is drawn as its colour (gnoblin-7ibn). mpv's
/// `dmabuf-wayland` output paints its window's background this way; every renderer used to refuse the buffer as
/// unreadable shared memory, skip the layer and log a warning on every frame.
#[test]
fn a_single_pixel_buffer_is_drawn_as_its_colour_on_every_renderer() {
    for_each_renderer(single_pixel_window_is_drawn);
    match Headless::with_config(HeadlessConfig::vulkan()) {
        Ok(backend) => single_pixel_window_is_drawn(backend),
        Err(error) => println!("skipping the Vulkan half: {error} (no Vulkan device on this machine)"),
    }
}

/// A 100x100 window whose buffer is one opaque red pixel shows red at its centre.
fn single_pixel_window_is_drawn(backend: Headless) {
    let session = Session::start(backend);
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let window = client.create_window("One pixel");
        let manager: wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1 = client
            .globals
            .bind(&client.qh, 1..=1, ())
            .expect("the session advertises wp_single_pixel_buffer_manager_v1");
        let viewporter: wp_viewporter::WpViewporter = client
            .globals
            .bind(&client.qh, 1..=1, ())
            .expect("the session advertises wp_viewporter");
        let viewport = viewporter.get_viewport(&window.surface, &client.qh, ());
        viewport.set_destination(100, 100);
        // The protocol's colour is premultiplied, each channel the whole range of a u32.
        let buffer = manager.create_u32_rgba_buffer(u32::MAX, 0, 0, u32::MAX, &client.qh, ());
        window.surface.attach(Some(&buffer), 0, 0);
        window.surface.damage(0, 0, i32::MAX, i32::MAX);
        window.surface.commit();
        client.roundtrip();
        let inside = red_window_centre(session);
        wait_for_pixel(session, inside.x, inside.y, RED, "the single-pixel window's centre");
    });
}

#[test]
fn moving_a_window_moves_its_pixels_and_clears_the_old_rectangle() {
    for_each_renderer(|backend| {
        let session = Session::start(backend);
        session.run(|session| {
            let mut client = Client::connect(session.socket());
            let window = client.create_window("Moving");
            client.attach_solid(&window, 100, 100, RED);
            let observation = session.wait_for(|observation| {
                observation
                    .only()
                    .is_some_and(|window| window.mapped && window.geometry.width >= 100)
            });
            let id = observation.only().expect("one window").id;
            // A client that stops acknowledging keeps the state it has, so the move
            // produces exactly one frame: the one the test measures.
            client.state.ack = false;

            let before = Rect::new(40, 40, 120, 90);
            session.control.move_window(id, before);
            wait_for_rect(session, "Moving", before);
            assert_eq!(
                session.probe(centre(before).x, centre(before).y),
                RED,
                "the window is drawn at its new rectangle"
            );

            let after = Rect::new(300, 260, 120, 90);
            session.control.move_window(id, after);
            wait_for_rect(session, "Moving", after);
            assert_eq!(
                session.probe(centre(after).x, centre(after).y),
                RED,
                "the pixels moved with the window"
            );
            assert_eq!(
                session.probe(centre(before).x, centre(before).y),
                BACKGROUND,
                "the rectangle the window left is repainted with the background"
            );

            // The damage of the frame the move drew covers both rectangles and nothing
            // else, which is what "only the changed pixels are repainted" means.
            let stats = session.stats();
            let damage = stats.damage;
            assert_eq!(damage.len(), 2, "the old and the new rectangle: {damage:?}");
            for rect in [before, after] {
                assert!(
                    damage
                        .iter()
                        .any(|damaged| damaged.contains(gnoblin_types::Point::new(rect.x, rect.y))),
                    "the damage covers {rect:?}: {damage:?}"
                );
            }
        });
    });
}

#[test]
fn a_half_transparent_window_blends_with_the_background() {
    for_each_renderer(|backend| {
        let session = Session::start(backend);
        session.run(|session| {
            let mut client = Client::connect(session.socket());
            let window = client.create_window("Faded");
            client.attach_solid(&window, 100, 100, RED);
            let observation = session.wait_for(|observation| {
                observation
                    .only()
                    .is_some_and(|window| window.mapped && window.geometry.width >= 100)
            });
            let id = observation.only().expect("one window").id;
            let geometry = observation.only().expect("one window").geometry;
            let inside = centre(Rect::new(
                geometry.x,
                geometry.y,
                geometry.width.min(100),
                geometry.height.min(100),
            ));
            assert_eq!(session.probe(inside.x, inside.y), RED, "the window starts opaque");

            session.control.set_window_opacity(id, 0.5);
            // Red at half alpha over an opaque black background is half red: the blue and
            // green channels stay dark and red lands at half intensity.
            let deadline = Instant::now() + TIMEOUT;
            loop {
                let [red, green, blue, alpha] = session.probe(inside.x, inside.y);
                if red.abs_diff(128) <= 2 && green == 0 && blue == 0 && alpha == 255 {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "half opacity never blended: the probe is {red} {green} {blue} {alpha}"
                );
                thread::sleep(Duration::from_millis(5));
            }
        });
    });
}

#[test]
fn a_surface_alpha_factor_blends_with_the_background() {
    for_each_renderer(|backend| {
        let session = Session::start(backend);
        session.run(|session| {
            let mut client = Client::connect(session.socket());
            let window = client.create_window("Alpha");
            let manager: wp_alpha_modifier_v1::WpAlphaModifierV1 = client
                .globals
                .bind(&client.qh, 1..=1, ())
                .expect("the session advertises wp_alpha_modifier_v1");
            let modifier = manager.get_surface(&window.surface, &client.qh, ());
            // The factor is a fraction of the full u32 range. It is committed with the
            // buffer below, so the first frame that shows the window already blends it.
            modifier.set_multiplier(u32::MAX / 2);
            client.attach_solid(&window, 100, 100, RED);
            let observation = session.wait_for(|observation| {
                observation
                    .only()
                    .is_some_and(|window| window.mapped && window.geometry.width >= 100)
            });
            let geometry = observation.only().expect("one window").geometry;
            let inside = centre(Rect::new(
                geometry.x,
                geometry.y,
                geometry.width.min(100),
                geometry.height.min(100),
            ));
            // Red at half alpha over an opaque black background is half red.
            let deadline = Instant::now() + TIMEOUT;
            loop {
                let [red, green, blue, alpha] = session.probe(inside.x, inside.y);
                if red.abs_diff(128) <= 2 && green == 0 && blue == 0 && alpha == 255 {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "the surface factor never blended: the probe is {red} {green} {blue} {alpha}"
                );
                thread::sleep(Duration::from_millis(5));
            }
        });
    });
}

// Windows cascade from (32, 32) under the stock window manager; `NullWm` puts them at the origin.
#[test]
fn overlapping_windows_are_drawn_in_stacking_order() {
    for_each_renderer(|backend| {
        let session = Session::start(backend);
        session.run(|session| {
            let mut first = Client::connect(session.socket());
            let red_window = first.create_window("Red");
            first.attach_solid(&red_window, 100, 100, RED);
            let observation = session.wait_for(|observation| {
                observation
                    .only()
                    .is_some_and(|window| window.mapped && window.geometry.width >= 100)
            });
            let red_id = observation.only().expect("the first window").id;

            let mut second = Client::connect(session.socket());
            let blue_window = second.create_window("Blue");
            second.attach_solid(&blue_window, 100, 100, BLUE);
            let observation = session.wait_for(|observation| observation.len() == 2);
            let blue_id = observation.titled("Blue").expect("the second window").id;

            // Two overlapping rectangles, the second window on top and raised by its own
            // map. The overlap is where stacking is visible.
            let red = Rect::new(40, 40, 100, 100);
            let blue = Rect::new(80, 80, 100, 100);
            session.control.move_window(red_id, red);
            session.control.move_window(blue_id, blue);
            wait_for_rect(session, "Red", red);
            wait_for_rect(session, "Blue", blue);
            assert_eq!(session.probe(120, 120), BLUE, "the topmost window owns the overlap");
            assert_eq!(session.probe(60, 60), RED, "the lower window shows where it is alone");

            // A press on the lower window's exposed part is an activation request, and the
            // window manager raises it.
            first.click(session, gnoblin_types::Point::new(60, 60));
            let deadline = Instant::now() + TIMEOUT;
            loop {
                if session.probe(120, 120) == RED {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "the clicked window was never raised above the other"
                );
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(
                session.probe(140, 140),
                BLUE,
                "the other window still shows where the raised one does not cover it"
            );
        });
    });
}

#[test]
fn a_window_without_a_buffer_is_not_drawn() {
    let session = Session::start(Headless::new());
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let window = client.create_window("Empty");
        let observation = session.wait_for(|observation| observation.only().is_some());
        let managed = observation.only().expect("one window");
        assert!(!managed.mapped, "a window with no buffer is not mapped");
        let geometry = managed.geometry;
        let probe = centre(Rect::new(
            geometry.x,
            geometry.y,
            geometry.width.min(100),
            geometry.height.min(100),
        ));
        assert_eq!(
            session.probe(probe.x, probe.y),
            BACKGROUND,
            "nothing is drawn for a window that has attached nothing"
        );
        // The session still serves the client: it can attach a buffer afterwards.
        client.attach_solid(&window, 100, 100, RED);
        session.wait_for(|observation| observation.only().is_some_and(|window| window.mapped));
        assert_eq!(
            session.probe(probe.x, probe.y),
            RED,
            "and the window is drawn once it has one"
        );
    });
}

#[test]
fn a_client_that_destroys_its_buffer_does_not_stop_the_frame() {
    let session = Session::start(Headless::new());
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let window = client.create_window("Gone");
        client.attach_solid(&window, 100, 100, RED);
        let observation = session.wait_for(|observation| {
            observation
                .only()
                .is_some_and(|window| window.mapped && window.geometry.width >= 100)
        });
        let geometry = observation.only().expect("one window").geometry;
        let probe = centre(Rect::new(
            geometry.x,
            geometry.y,
            geometry.width.min(100),
            geometry.height.min(100),
        ));
        assert_eq!(session.probe(probe.x, probe.y), RED);

        // A client may destroy the buffer the compositor still holds. The reference
        // the compositor keeps is what makes the memory stay mapped, so the frame is
        // still drawn from it: nothing reads freed memory and nothing goes stale.
        let id = session.windows().only().expect("the window").id;
        client.state.ack = false;
        let moved = Rect::new(200, 160, 120, 90);
        session.control.move_window(id, moved);
        wait_for_rect(session, "Gone", moved);
        assert_eq!(
            session.probe(centre(moved).x, centre(moved).y),
            RED,
            "the frame is still drawn from the buffer the client released"
        );
        assert_eq!(
            session.probe(probe.x, probe.y),
            BACKGROUND,
            "the rectangle the window left is repainted"
        );

        // A new buffer replaces it, and the destroyed one is not read again: buffers
        // are imported per frame rather than cached across commits.
        client.attach_solid(&window, 100, 100, BLUE);
        client.destroy_first_buffer();
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if session.probe(centre(moved).x, centre(moved).y) == BLUE {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the second buffer was never drawn: the first one is still being read"
            );
            thread::sleep(Duration::from_millis(5));
        }
        let (width, height) = screen();
        assert_eq!(
            session.probe(width - 1, height - 1),
            BACKGROUND,
            "the rest of the output is unchanged"
        );
    });
}

#[test]
fn an_idle_session_draws_no_frames() {
    let session = Session::start(Headless::new());
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let window = client.create_window("Still");
        client.attach_solid(&window, 100, 100, RED);
        session.wait_for(|observation| observation.only().is_some_and(|window| window.mapped));
        // Let the map settle: the assertion is about the iterations after it.
        thread::sleep(Duration::from_millis(200));
        let settled = session.stats();
        thread::sleep(Duration::from_millis(400));
        let idle = session.stats();
        assert!(
            idle.iterations > settled.iterations,
            "the loop kept iterating: {} then {}",
            settled.iterations,
            idle.iterations
        );
        assert_eq!(
            idle.frames, settled.frames,
            "no iteration drew a frame while nothing changed"
        );
        assert_eq!(
            idle.damage, settled.damage,
            "an idle iteration keeps the last frame's damage and adds none"
        );
    });
}

#[test]
fn a_second_output_draws_its_own_extent() {
    let mut backend = Headless::new();
    backend.push_output(
        "HEADLESS-2",
        gnoblin_backend::headless::DEFAULT_MODE,
        gnoblin_types::Scale::integral(1),
    );
    let session = Session::start(backend);
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let window = client.create_window("Two");
        client.attach_solid(&window, 100, 100, RED);
        session.wait_for(|observation| observation.only().is_some_and(|window| window.mapped));
        let outputs = session.windows().outputs().to_vec();
        assert_eq!(outputs.len(), 2, "the session publishes two outputs");
        // The window is placed on the first output, so the second's buffer holds the
        // background only: each output composes its own extent.
        let second = session
            .control
            .screenshot(outputs[1])
            .expect("the loop answers a screenshot request");
        assert_eq!(
            second.colour_at(0, 0),
            Some(BACKGROUND),
            "the second output paints its own background"
        );
        let first = session
            .control
            .screenshot(outputs[0])
            .expect("the loop answers a screenshot request");
        let (pixels, _) = first.data().as_chunks::<4>();
        assert!(pixels.contains(&RED), "the window is drawn on the first output");
    });
}

// The interfaces this client binds but only ever listens to.

wayland_client::delegate_noop!(App: ignore wl_compositor::WlCompositor);
wayland_client::delegate_noop!(App: ignore wl_surface::WlSurface);
wayland_client::delegate_noop!(App: ignore wl_shm::WlShm);
wayland_client::delegate_noop!(App: ignore wl_shm_pool::WlShmPool);
wayland_client::delegate_noop!(App: ignore wl_buffer::WlBuffer);
wayland_client::delegate_noop!(App: ignore wp_alpha_modifier_v1::WpAlphaModifierV1);
wayland_client::delegate_noop!(App: ignore wp_alpha_modifier_surface_v1::WpAlphaModifierSurfaceV1);
wayland_client::delegate_noop!(App: ignore wp_viewporter::WpViewporter);
wayland_client::delegate_noop!(App: ignore wp_viewport::WpViewport);
wayland_client::delegate_noop!(App: ignore wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for App {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: <wl_registry::WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // `registry_queue_init` keeps the global list in the object data.
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for App {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: <xdg_wm_base::XdgWmBase as Proxy>::Event,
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
        state: &mut Self,
        xdg_surface: &xdg_surface::XdgSurface,
        event: <xdg_surface::XdgSurface as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event
            && state.ack
        {
            xdg_surface.ack_configure(serial);
            state.acks += 1;
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for App {
    fn event(
        _: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        _: <xdg_toplevel::XdgToplevel as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // The toplevel's configure size and state are not what these tests assert on:
        // the compositor's own observation is.
    }
}

#[test]
fn a_window_id_is_never_reused_for_a_different_window() {
    // A window id names a scene node in the composer, so a reused id would move a new
    // window's node onto the old one's pixels. The session hands out a fresh id for
    // every toplevel, which this asserts while two clients come and go.
    let session = Session::start(Headless::new());
    session.run(|session| {
        let mut first = Client::connect(session.socket());
        let window = first.create_window("First");
        first.attach_solid(&window, 100, 100, RED);
        let observation = session.wait_for(|observation| observation.only().is_some_and(|window| window.mapped));
        let first_id: WindowId = observation.only().expect("the first window").id;
        window.toplevel.destroy();
        window.xdg_surface.destroy();
        window.surface.destroy();
        first.roundtrip();
        session.wait_for(|observation| observation.is_empty());

        let mut second = Client::connect(session.socket());
        let window = second.create_window("Second");
        second.attach_solid(&window, 100, 100, BLUE);
        let observation = session.wait_for(|observation| observation.only().is_some_and(|window| window.mapped));
        let second_id = observation.only().expect("the second window").id;
        assert_ne!(
            first_id, second_id,
            "a closed window's identity is not handed out again"
        );
        let geometry = observation.only().expect("the second window").geometry;
        let inside = centre(Rect::new(
            geometry.x,
            geometry.y,
            geometry.width.min(100),
            geometry.height.min(100),
        ));
        assert_eq!(
            session.probe(inside.x, inside.y),
            BLUE,
            "the new window is drawn, not the old one's pixels"
        );
    });
}

/// How long the compositor fades a window in and out, which `docs/guides/animations.md` gives as 200 ms.
const FADE_MS: u64 = 200;

/// Steps the clock through the fade of the window at `at`, which began at this instant, and fails unless the window is
/// drawn at every step until the fade's duration has passed and is gone after it.
///
/// A fade of the red window over the black background reads as its opacity times 255, so the red channel is the opacity
/// the output shows. `fading_out` says which way the opacity moves: each step must be fainter (out) or stronger (in)
/// than the one before it, and a step is not allowed to jump to the end. The steps stop at 140 ms, where the ease-out
/// curve is still a few levels from its target: past that a step is within a rounding error of the end.
fn assert_fade(session: &Handle, clock: &ManualClock, at: gnoblin_types::Point, fading_out: bool) {
    let first = session.probe_after(clock, 0, at)[0];
    if fading_out {
        assert!(
            first >= 250,
            "a fade out begins with the window as the client left it, got red {first}"
        );
    } else {
        assert!(
            first <= 5,
            "a fade in begins with the window not yet drawn, got red {first}"
        );
    }
    let mut previous = first;
    for elapsed in (20..=140).step_by(20) {
        let red = session.probe_after(clock, 20, at)[0];
        if fading_out {
            assert!(
                0 < red && red < previous,
                "{elapsed} ms into a {FADE_MS} ms fade out the window is still drawn and fainter than before: \
                 red {red} after {previous} at {at:?}; {}",
                red_report(session)
            );
        } else {
            assert!(
                previous < red && red < 255,
                "{elapsed} ms into a {FADE_MS} ms fade in the window is stronger than before and not yet opaque: \
                 red {red} after {previous} at {at:?}; {}",
                red_report(session)
            );
        }
        previous = red;
    }
    let settled = session.probe_after(clock, 2 * FADE_MS, at);
    assert_eq!(
        settled,
        if fading_out { BACKGROUND } else { RED },
        "the fade has run out"
    );
}

/// Runs `body` on a session whose motion is live and follows a clock the body moves, once for every renderer.
fn on_each_renderer_with_a_clock(body: impl Fn(&Handle, &ManualClock) + Clone + Send + 'static) {
    for_each_renderer(|backend| {
        let clock = Arc::new(ManualClock::new());
        let body = body.clone();
        Session::start_on_clock(backend, Arc::clone(&clock)).run(move |session| body(session, &clock));
    });
}

/// Maps a red window and lets its open fade run out, so the window is opaque on screen at the point returned.
fn map_opaque(session: &Handle, clock: &ManualClock, title: &str) -> (Client, Window, gnoblin_types::Point) {
    let mut client = Client::connect(session.socket());
    let window = client.create_window(title);
    client.attach_solid(&window, 100, 100, RED);
    let at = red_window_centre(session);
    let probed = session.probe_after(clock, 2 * FADE_MS, at);
    assert_eq!(
        probed,
        RED,
        "the open fade has run out, so the window is opaque before anything else happens to it (probed at {at:?}; {})",
        red_report(session)
    );
    (client, window, at)
}

/// What a failed probe of the red window saw: where the output shows any red now, and the windows the session
/// publishes, so a window drawn elsewhere and a window not drawn at all read differently.
fn red_report(session: &Handle) -> String {
    let shot = session.screenshot();
    let size = shot.size();
    let (width, height) = (
        i32::try_from(size.width).unwrap_or(0),
        i32::try_from(size.height).unwrap_or(0),
    );
    let mut found: Option<(i32, i32, i32, i32)> = None;
    for y in 0..height {
        for x in 0..width {
            if shot.colour_at(x, y).is_some_and(|colour| colour[0] > 0) {
                found = Some(found.map_or((x, y, x, y), |(x0, y0, x1, y1)| {
                    (x0.min(x), y0.min(y), x1.max(x), y1.max(y))
                }));
            }
        }
    }
    let red = found.map_or_else(
        || "no red pixel on the output".to_owned(),
        |(x0, y0, x1, y1)| format!("red from ({x0}, {y0}) to ({x1}, {y1})"),
    );
    format!("{red}; windows {:?}", session.windows())
}

/// A mapped window fades in over the open duration: the first frame it is in does not show it, and the frames after
/// show it stronger step by step. `gnoblin-cyjm` reported frames that showed the window fully opaque from the first
/// one, although the animation events said the fade was running.
#[test]
fn a_mapped_window_fades_in_over_the_open_duration() {
    on_each_renderer_with_a_clock(|session, clock| {
        let mut client = Client::connect(session.socket());
        let window = client.create_window("Opening");
        client.attach_solid(&window, 100, 100, RED);
        assert_fade(session, clock, red_window_centre(session), false);
    });
}

/// A window the client destroys keeps its last picture on screen and fades it out over the close duration.
/// `gnoblin-cyjm` saw the close animation cancelled about 6 ms after it started, so a closed window vanished at once.
#[test]
fn a_destroyed_window_fades_out_over_the_whole_close_duration() {
    on_each_renderer_with_a_clock(|session, clock| {
        let (mut client, window, at) = map_opaque(session, clock, "Closing");
        client.destroy(window);
        session.wait_for(|observation| observation.is_empty());
        assert_fade(session, clock, at, true);
    });
}

/// A client frees its buffers before its window, which is what a toolkit does as it tears down. The window fades out
/// from the picture the compositor reads from the buffer the client destroyed, which the protocol lets it keep
/// showing until the storage is reused.
#[test]
fn a_window_whose_buffer_is_destroyed_first_fades_out_over_the_whole_close_duration() {
    on_each_renderer_with_a_clock(|session, clock| {
        let (mut client, window, at) = map_opaque(session, clock, "Freed");
        client.destroy_first_buffer();
        client.destroy(window);
        session.wait_for(|observation| observation.is_empty());
        assert_fade(session, clock, at, true);
    });
}

/// A client that exits without destroying anything closes its window the same way: its connection ends, every object
/// it made is dead by the time the compositor hears the toplevel is, and the window fades out all the same.
/// `gnoblin-cyjm` named a client exit among the closes whose animation never showed.
#[test]
fn a_window_whose_client_exits_fades_out_over_the_whole_close_duration() {
    on_each_renderer_with_a_clock(|session, clock| {
        let (client, window, at) = map_opaque(session, clock, "Exiting");
        drop(window);
        drop(client);
        session.wait_for(|observation| observation.is_empty());
        assert_fade(session, clock, at, true);
    });
}

/// A client takes its window off the screen before it destroys it, which is how a terminal or a toolkit closes one: it
/// commits no buffer, waits for the compositor, then destroys the role and the surface. The fade of the unmap carries on
/// to the destroy, so the window fades out over the whole close duration all the same.
#[test]
fn a_window_whose_client_unmaps_it_before_destroying_it_fades_out_over_the_whole_close_duration() {
    on_each_renderer_with_a_clock(|session, clock| {
        let (mut client, window, at) = map_opaque(session, clock, "Unmapping");
        client.unmap(&window);
        client.destroy(window);
        session.wait_for(|observation| observation.is_empty());
        assert_fade(session, clock, at, true);
    });
}

/// The same client, exiting at once after the unmap, destroys nothing: the connection ends with the window unmapped.
#[test]
fn a_window_whose_client_unmaps_it_and_exits_fades_out_over_the_whole_close_duration() {
    on_each_renderer_with_a_clock(|session, clock| {
        let (mut client, window, at) = map_opaque(session, clock, "Unmapped and gone");
        client.unmap(&window);
        drop(window);
        drop(client);
        session.wait_for(|observation| observation.is_empty());
        assert_fade(session, clock, at, true);
    });
}
