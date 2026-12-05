//! The real-client round trip: a wayland-client connection against the server.
//!
//! Each test starts a session on a socket in its own temporary directory, connects a
//! real `wayland-client`, binds the globals, creates an `xdg_toplevel`, receives a
//! configure, acknowledges it, commits a `wl_shm` buffer and then reads the window
//! state the server published. Nothing here needs a display, a seat device or a
//! compositor from the environment: the socket, the buffers and the input are all
//! the test's own.
//!
//! ## Two threads, on purpose
//!
//! A calloop loop is not `Send` and neither is the backend it drives, so the session
//! runs on the test's own thread and the client choreography runs on a worker. That
//! is also closer to the real arrangement: the compositor is one process, the client
//! is the other one.
//!
//! The tests below are the crate's "failure modes first" list, one to an item; the
//! crate documentation names which test covers which mode.

use gnoblin_wayland_testkit::stock;

use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use gnoblin_backend::InputEvent;
use gnoblin_backend::headless::Headless;
use gnoblin_render_frame::frame::Overlay;
use gnoblin_render_frame::image::Image;
use gnoblin_types::{DeviceId, Point, Rect, WindowId};
use gnoblin_wayland::{
    Clock, Config, ControlHandle, LoopError, ManualClock, Modal, ModalEvent, Server, SessionSnapshot, SystemClock,
};
use gnoblin_wayland::{FocusMode, NewWindowFocus, WmOptions};
use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::text_input::zv3::client::{zwp_text_input_manager_v3, zwp_text_input_v3};
use wayland_protocols::xdg::shell::client::{xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols_misc::zwp_input_method_v2::client::{zwp_input_method_manager_v2, zwp_input_method_v2};

/// How long a test waits for the session to reach a state before failing.
const TIMEOUT: Duration = Duration::from_secs(10);

/// `BTN_LEFT` from `linux/input-event-codes.h`.
const BTN_LEFT: u32 = 0x110;

/// What a worker thread can reach of a running session.
#[derive(Clone)]
struct Handle {
    socket: PathBuf,
    control: ControlHandle,
    observation: Arc<Mutex<SessionSnapshot>>,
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
}

/// Stops the session when the worker finishes, including when it panics: without
/// this a failing assertion would leave the loop running and hang the test.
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
    /// Creates a session on a socket of its own.
    fn start(backend: Headless) -> Self {
        Self::start_with_timeout(backend, Config::default().check_alive_timeout)
    }

    /// Creates a session whose clients must answer a ping within `timeout`.
    fn start_with_timeout(backend: Headless, timeout: Duration) -> Self {
        Self::start_configured(
            backend,
            Config {
                check_alive_timeout: timeout,
                ..crate::stock::config()
            },
        )
    }

    /// Creates a session where a new window takes focus, as `focus_new_windows = allow`
    /// configures it. The default session refuses that, which is the documented default.
    fn start_allowing_focus(backend: Headless) -> Self {
        Self::start_configured(
            backend,
            Config {
                wm: WmOptions {
                    new_window_focus: NewWindowFocus::Allow,
                    ..WmOptions::default()
                },
                ..crate::stock::config()
            },
        )
    }

    /// Creates a session on the socket described by `config`, with a socket of its own.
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
        };
        Self {
            directory,
            server,
            handle,
        }
    }

    /// Runs the session on this thread and `body` on a worker, then joins both.
    ///
    /// The socket is bound before `start` returns, so the worker may connect at
    /// once: a connection accepted before the loop runs waits in the backlog.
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

/// An event a test cares to see the order of, with the surface or `xdg_surface` it names.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Seen {
    /// `xdg_surface.configure` on an `xdg_surface`.
    Configure(ObjectId),
    /// `wl_keyboard.enter` on a surface.
    KeyboardEnter(ObjectId),
    /// `zwp_text_input_v3.enter` on a surface.
    TextEnter(ObjectId),
    /// `zwp_text_input_v3.leave` from a surface.
    TextLeave(ObjectId),
}

/// What a test's client records from the events it receives.
#[derive(Default)]
struct App {
    /// The events [`Seen`] names, in the order they arrived.
    seen: Vec<Seen>,
    /// How many `xdg_surface.configure` events arrived.
    configures: u32,
    /// How many of them the client acknowledged.
    acks: u32,
    /// The last serial the server sent, for a grab.
    last_serial: u32,
    /// Do not acknowledge a configure, which is the client that never acks.
    no_ack: bool,
    /// How many `xdg_toplevel.configure` events arrived.
    toplevel_configures: u32,
    /// The size the server last suggested.
    width: i32,
    height: i32,
    /// The `xdg_toplevel.states` of the last configure, as raw protocol values.
    states: Vec<xdg_toplevel::State>,
    /// The bounds from the last `xdg_toplevel.configure_bounds`, if one arrived.
    bounds: Option<(i32, i32)>,
    /// Whether the server asked the window to close.
    closed: bool,
    /// How many times the keyboard entered this client's surface.
    keyboard_enters: u32,
    /// The surface the keyboard entered last, cleared when it leaves.
    keyboard_surface: Option<wl_surface::WlSurface>,
    /// How many times the pointer entered this client's surface.
    pointer_enters: u32,
    /// How many times the pointer left this client's surface.
    pointer_leaves: u32,
    /// How many pointer button events the client received.
    pointer_buttons: u32,
    /// The surface point of the last pointer enter or motion, cleared when the pointer leaves.
    pointer_at: Option<(f64, f64)>,
    /// The surface the pointer is over, cleared when it leaves.
    pointer_surface: Option<wl_surface::WlSurface>,
    /// How many pings the server sent.
    pings: u32,
    /// How many popup configures arrived.
    popup_configures: u32,
    /// Whether the server dismissed a popup.
    popup_done: bool,
    /// The popups the server dismissed, in the order it said so.
    popups_done: Vec<xdg_popup::XdgPopup>,
    /// The position and size of the last popup configure, relative to the parent's window geometry.
    popup_placed: Option<(i32, i32, i32, i32)>,
    /// How many key edges the keyboard delivered.
    keys: u32,
    /// Whether the client holds its pings back instead of answering them.
    silent: bool,
    /// The pings held back while `silent`, with the `xdg_wm_base` that received each.
    held: Vec<(xdg_wm_base::XdgWmBase, u32)>,
}

/// A real Wayland client for one connection.
struct Client {
    /// The client owns its connection so the socket closes when the client is
    /// dropped, which is what the ghost-window test relies on.
    #[allow(dead_code)]
    connection: Connection,
    queue: EventQueue<App>,
    state: App,
    qh: QueueHandle<App>,
    compositor: wl_compositor::WlCompositor,
    shm: wl_shm::WlShm,
    wm_base: xdg_wm_base::XdgWmBase,
    seat: wl_seat::WlSeat,
    globals: GlobalList,
}

/// What a popup asks its positioner for.
struct Place {
    /// The anchor rectangle in the parent's window geometry: x, y, width, height.
    anchor_rect: (i32, i32, i32, i32),
    /// The popup's size.
    size: (i32, i32),
    anchor: xdg_positioner::Anchor,
    gravity: xdg_positioner::Gravity,
    /// How the compositor may move the popup to keep it on the output.
    constraint_adjustment: xdg_positioner::ConstraintAdjustment,
    /// Whether the popup follows its parent when it moves.
    reactive: bool,
    /// Whether the popup takes an explicit grab.
    grab: bool,
}

impl Place {
    /// A popup of `size` whose top left corner is at (`x`, `y`) in its parent's window geometry.
    fn at(x: i32, y: i32, size: (i32, i32)) -> Self {
        Self {
            anchor_rect: (x, y, 1, 1),
            size,
            anchor: xdg_positioner::Anchor::TopLeft,
            gravity: xdg_positioner::Gravity::BottomRight,
            constraint_adjustment: xdg_positioner::ConstraintAdjustment::None,
            reactive: false,
            grab: false,
        }
    }
}

/// The objects of one popup.
struct Popup {
    surface: wl_surface::WlSurface,
    xdg_surface: xdg_surface::XdgSurface,
    popup: xdg_popup::XdgPopup,
}

/// The objects of one toplevel.
struct Window {
    surface: wl_surface::WlSurface,
    xdg_surface: xdg_surface::XdgSurface,
    toplevel: xdg_toplevel::XdgToplevel,
}

impl Client {
    /// Connects and binds the globals the session advertises.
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
            .bind(&qh, 1..=6, ())
            .expect("the session advertises xdg_wm_base");
        let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ()).expect("the session advertises wl_seat");
        Self {
            connection,
            queue,
            state: App::default(),
            qh,
            compositor,
            shm,
            wm_base,
            seat,
            globals,
        }
    }

    /// Gives the seat a text input, which hears `enter` and `leave` as the keyboard focus moves between this client's
    /// surfaces.
    fn text_input(&mut self) -> zwp_text_input_v3::ZwpTextInputV3 {
        let manager: zwp_text_input_manager_v3::ZwpTextInputManagerV3 = self
            .globals
            .bind(&self.qh, 1..=1, ())
            .expect("the session advertises zwp_text_input_manager_v3");
        manager.get_text_input(&self.seat, &self.qh, ())
    }

    /// Makes this client the seat's input method, as an on-screen keyboard or an IME is.
    fn input_method(&mut self) -> zwp_input_method_v2::ZwpInputMethodV2 {
        let manager: zwp_input_method_manager_v2::ZwpInputMethodManagerV2 = self
            .globals
            .bind(&self.qh, 1..=1, ())
            .expect("the session advertises zwp_input_method_manager_v2");
        manager.get_input_method(&self.seat, &self.qh, ())
    }

    /// Processes every event the server has sent.
    fn roundtrip(&mut self) {
        self.queue.roundtrip(&mut self.state).expect("a round trip");
    }

    /// Creates a toplevel and commits it once, which is what asks for a configure.
    fn create_window(&mut self, app_id: &str, title: &str) -> Window {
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
    fn attach_buffer(&mut self, window: &Window, width: i32, height: i32) {
        self.attach_to(&window.surface, width, height);
    }

    /// Attaches a shared-memory buffer to any surface and commits.
    fn attach_to(&mut self, surface: &wl_surface::WlSurface, width: i32, height: i32) {
        let stride = width * 4;
        let length = stride * height;
        let file = tempfile::tempfile().expect("a shared memory file");
        file.set_len(length as u64).expect("a buffer that big");
        let pool = self.shm.create_pool(file.as_fd(), length, &self.qh, ());
        let buffer = pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, &self.qh, ());
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, width, height);
        surface.commit();
        self.roundtrip();
    }

    /// Creates a popup of `parent`, takes the initial configure and maps it with a buffer of the size it asked for.
    fn map_popup(&mut self, parent: &xdg_surface::XdgSurface, place: &Place) -> Popup {
        let surface = self.compositor.create_surface(&self.qh, ());
        let xdg_surface = self.wm_base.get_xdg_surface(&surface, &self.qh, ());
        let positioner = self.wm_base.create_positioner(&self.qh, ());
        positioner.set_size(place.size.0, place.size.1);
        let (x, y, width, height) = place.anchor_rect;
        positioner.set_anchor_rect(x, y, width, height);
        positioner.set_anchor(place.anchor);
        positioner.set_gravity(place.gravity);
        positioner.set_constraint_adjustment(place.constraint_adjustment);
        if place.reactive {
            positioner.set_reactive();
        }
        let popup = xdg_surface.get_popup(Some(parent), &positioner, &self.qh, ());
        positioner.destroy();
        if place.grab {
            popup.grab(&self.seat, self.state.last_serial);
        }
        surface.commit();
        self.roundtrip();
        self.attach_to(&surface, place.size.0, place.size.1);
        Popup {
            surface,
            xdg_surface,
            popup,
        }
    }

    /// Creates a toplevel and maps it with a buffer.
    fn map_window(&mut self, app_id: &str, title: &str) -> Window {
        let window = self.create_window(app_id, title);
        self.attach_buffer(&window, 200, 150);
        window
    }

    /// Destroys a toplevel the way a well-behaved client does.
    fn destroy(&mut self, window: Window) {
        window.toplevel.destroy();
        window.xdg_surface.destroy();
        window.surface.destroy();
        self.roundtrip();
    }

    /// Sends a pointer press at a global position, as the backend would.
    fn click(&mut self, session: &Handle, at: Point) {
        let output = session.windows().outputs().first().copied().expect("an output");
        session.control.inject_input(InputEvent::PointerMotion {
            device: DeviceId::VIRTUAL,
            output,
            position: at,
        });
        session.control.inject_input(InputEvent::PointerButton {
            device: DeviceId::VIRTUAL,
            button: BTN_LEFT,
            pressed: true,
        });
        session.control.inject_input(InputEvent::PointerButton {
            device: DeviceId::VIRTUAL,
            button: BTN_LEFT,
            pressed: false,
        });
        // The press is delivered by the loop, so read the events it caused.
        self.roundtrip();
    }

    /// Sends a pointer motion to a global position, as the backend would, without waiting.
    fn inject_motion(&self, session: &Handle, at: Point) {
        let output = session.windows().outputs().first().copied().expect("an output");
        session.control.inject_input(InputEvent::PointerMotion {
            device: DeviceId::VIRTUAL,
            output,
            position: at,
        });
    }

    /// Moves the pointer to `at` and waits until it crosses into or out of a surface, which is
    /// the event the window manager's focus decision follows.
    fn move_pointer(&mut self, session: &Handle, at: Point) {
        let crossings = self.crossings();
        self.inject_motion(session, at);
        self.wait_until(&format!("the pointer to cross a surface edge at {at:?}"), |seen| {
            seen.crossings() != crossings
        });
    }

    /// Pointer enters and leaves seen so far.
    fn crossings(&self) -> u32 {
        self.state.pointer_enters + self.state.pointer_leaves
    }

    /// Reads events until `done` holds, failing after `TIMEOUT`.
    fn wait_until(&mut self, what: &str, done: impl Fn(&Client) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        while !done(&*self) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            self.roundtrip();
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Whether the keyboard is on `window`'s surface, as of the last round trip.
    fn keyboard_is_on(&self, window: &Window) -> bool {
        self.state.keyboard_surface.as_ref() == Some(&window.surface)
    }
}

/// The rectangle a window's drawn content covers on the output. Only drawn content takes
/// pointer input, so a window's frame, which the client may not fill, is not the target.
fn drawn_box(session: &Handle, window: WindowId) -> Rect {
    let (matrix, bounds) = drawn(session, window);
    let corners = [
        (0.0, 0.0),
        (f64::from(bounds.width), 0.0),
        (0.0, f64::from(bounds.height)),
        (f64::from(bounds.width), f64::from(bounds.height)),
    ]
    .map(|local| drawn_at(&matrix, local));
    let left = corners.iter().map(|p| p.x).min().expect("four corners");
    let top = corners.iter().map(|p| p.y).min().expect("four corners");
    let right = corners.iter().map(|p| p.x).max().expect("four corners");
    let bottom = corners.iter().map(|p| p.y).max().expect("four corners");
    Rect::new(left, top, (right - left) as u32, (bottom - top) as u32)
}

/// A point inside `title`'s drawn content that no other window's drawn content covers, so a
/// press there reaches it.
///
/// Windows overlap and a newer one can cover the centre of an older one; a press must land
/// where only the wanted window is.
fn only_point_of(session: &Handle, title: &str) -> Point {
    let observation = session.wait_for(|observation| observation.titled(title).is_some());
    let window = observation.titled(title).expect("the window").id;
    let target = drawn_box(session, window);
    let others: Vec<_> = observation
        .windows()
        .filter(|other| other.title != title)
        .map(|other| drawn_box(session, other.id))
        .collect();
    for y in (i64::from(target.y)..target.bottom()).step_by(8) {
        for x in (i64::from(target.x)..target.right()).step_by(8) {
            let covered = others.iter().any(|other| {
                x >= i64::from(other.x) && x < other.right() && y >= i64::from(other.y) && y < other.bottom()
            });
            if !covered {
                return Point::new(x as i32, y as i32);
            }
        }
    }
    panic!("the window {title} has no point that no other window covers");
}

/// The logical size of the default headless output.
fn headless_screen() -> (i32, i32) {
    (
        gnoblin_backend::headless::DEFAULT_MODE.width as i32,
        gnoblin_backend::headless::DEFAULT_MODE.height as i32,
    )
}

/// A session that takes focus under `focus_mode`, on the system clock.
fn focus_session(focus_mode: FocusMode) -> Session {
    session_on(
        WmOptions {
            focus_mode,
            ..WmOptions::default()
        },
        Arc::new(SystemClock),
    )
}

/// A session with the given window manager options on the clock the caller chooses. A
/// [`ManualClock`] moves only when its owner moves it, so a rest timer never expires during a
/// client round trip that the test did not ask for.
fn session_on(wm: WmOptions, clock: Arc<dyn Clock>) -> Session {
    Session::start_configured(
        Headless::new(),
        Config {
            wm,
            clock,
            ..crate::stock::config()
        },
    )
}

#[test]
fn a_real_client_maps_a_window_and_gets_focus() {
    let session = Session::start_allowing_focus(Headless::new());
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.gnoblin.Test", "First");

        let observation = session
            .wait_for(|observation| observation.len() == 1 && observation.only().is_some_and(|window| window.mapped));
        let managed = observation.only().expect("one managed window");
        assert_eq!(managed.title, "First", "the title the client sent");
        assert_eq!(managed.app_id, "org.gnoblin.Test", "the app id the client sent");
        assert!(managed.visible, "the window is on the only output and workspace");
        assert!(managed.focused, "the first mapped window takes focus");
        assert!(client.state.acks >= 1, "the client acknowledged a configure");
        assert!(
            client.state.toplevel_configures >= 1,
            "the client received a toplevel configure"
        );
        assert!(
            client.state.keyboard_enters >= 1,
            "the focused window received keyboard focus"
        );

        // The window is inside the only output, not at a position of its own.
        let (width, height) = headless_screen();
        assert!(
            managed.geometry.x >= 0
                && managed.geometry.y >= 0
                && managed.geometry.right() <= i64::from(width)
                && managed.geometry.bottom() <= i64::from(height),
            "the window is inside the output: {:?}",
            managed.geometry
        );
        assert_eq!(observation.outputs().len(), 1, "the session publishes one output");

        client.destroy(window);
        let observation = session.wait_for(|observation| observation.is_empty());
        assert!(observation.focused().is_none(), "nothing holds focus afterwards");
    });
}

#[test]
fn a_window_reports_the_pid_of_its_client_and_not_its_app_id() {
    let session = Session::start(Headless::new());
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        // The app id names another program. The pid must still be this process, the one
        // on the other end of the socket: attribution comes from the connection.
        let window = client.map_window("org.gnoblin.NotThisProcess", "Named");
        let observation = session.wait_for(|observation| observation.only().is_some_and(|window| window.mapped));
        let managed = observation.only().expect("one managed window");
        assert_eq!(
            managed.pid,
            Some(std::process::id()),
            "the pid is the client's, read from the socket"
        );
        assert_eq!(managed.app_id, "org.gnoblin.NotThisProcess");

        client.destroy(window);
        session.wait_for(|observation| observation.is_empty());
    });
}

#[test]
fn a_new_window_does_not_take_focus_under_the_default_policy() {
    let session = Session::start(Headless::new());
    session.run(|session| {
        let mut first = Client::connect(session.socket());
        let _alpha = first.map_window("org.gnoblin.Alpha", "Alpha");
        session.wait_for(|observation| observation.only().is_some_and(|window| window.mapped && window.focused));

        // `focus_new_windows` defaults to `prevent`: a window that maps on its own
        // initiative is left unfocused, and the window that had focus keeps it.
        let mut second = Client::connect(session.socket());
        let _beta = second.map_window("org.gnoblin.Beta", "Beta");
        let observation = session.wait_for(|observation| {
            observation.len() == 2 && observation.titled("Beta").is_some_and(|window| window.mapped)
        });
        assert_eq!(
            observation.titled("Alpha").map(|window| window.focused),
            Some(true),
            "the focused window kept focus"
        );
        assert_eq!(
            observation.titled("Beta").map(|window| window.focused),
            Some(false),
            "the new window stayed unfocused"
        );
    });
}

// Windows cascade from (32, 32) under the stock window manager; `NullWm` puts them at the origin.
#[test]
fn a_second_client_takes_focus_and_a_click_switches_it_back() {
    let session = Session::start_allowing_focus(Headless::new());
    session.run(|session| {
        let mut first = Client::connect(session.socket());
        let _alpha = first.map_window("org.gnoblin.Alpha", "Alpha");
        let observation =
            session.wait_for(|observation| observation.only().is_some_and(|window| window.mapped && window.focused));
        let alpha_geometry = observation.only().expect("the first window").geometry;

        let mut second = Client::connect(session.socket());
        let _beta = second.map_window("org.gnoblin.Beta", "Beta");
        let observation = session.wait_for(|observation| {
            observation.len() == 2 && observation.focused().is_some_and(|window| window.title == "Beta")
        });
        assert_eq!(
            observation.titled("Alpha").map(|window| window.focused),
            Some(false),
            "the newer window took focus"
        );

        // A press on the first window is the activation request that moves focus back.
        let alpha = only_point_of(session, "Alpha");
        first.click(session, alpha);
        let observation =
            session.wait_for(|observation| observation.focused().is_some_and(|window| window.title == "Alpha"));
        assert_eq!(
            observation.titled("Beta").map(|window| window.focused),
            Some(false),
            "the previous window lost focus"
        );
        assert_eq!(
            observation.focused().map(|window| window.geometry),
            Some(alpha_geometry),
            "the clicked window kept its geometry"
        );
        assert!(
            first.state.pointer_enters >= 1,
            "the pointer entered the clicked window"
        );
    });
}

#[test]
fn a_toplevel_is_told_it_is_activated_while_it_holds_focus_and_not_after() {
    let session = Session::start_allowing_focus(Headless::new());
    session.run(|session| {
        let mut first = Client::connect(session.socket());
        let _alpha = first.map_window("org.gnoblin.Alpha", "Alpha");
        first.wait_until("the focused window's activated state", |seen| {
            seen.state.states.contains(&xdg_toplevel::State::Activated)
        });

        let mut second = Client::connect(session.socket());
        let _beta = second.map_window("org.gnoblin.Beta", "Beta");
        second.wait_until("the new window's activated state", |seen| {
            seen.state.states.contains(&xdg_toplevel::State::Activated)
        });
        first.wait_until("the first window losing its activated state", |seen| {
            !seen.state.states.contains(&xdg_toplevel::State::Activated)
        });
    });
}

#[test]
fn a_client_that_disconnects_leaves_no_ghost_window() {
    let session = Session::start(Headless::new());
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.gnoblin.Ghost", "Ghost");
        session
            .wait_for(|observation| observation.len() == 1 && observation.only().is_some_and(|window| window.mapped));
        // Drop the connection without destroying anything: the resources go with
        // the socket, which is what a crashed client does.
        drop(window);
        drop(client);

        let observation = session.wait_for(|observation| observation.is_empty());
        assert!(observation.focused().is_none(), "nothing holds focus");
    });
}

#[test]
fn a_configure_that_is_never_acknowledged_does_not_stall_the_session() {
    let session = Session::start_allowing_focus(Headless::new());
    session.run(|session| {
        let mut slow = Client::connect(session.socket());
        slow.state.no_ack = true;
        let slow_window = slow.create_window("org.gnoblin.Slow", "Slow");
        assert!(
            slow.state.toplevel_configures >= 1,
            "the server configured the window even though the client will not ack"
        );

        // Another client maps and takes focus while the first never acknowledges.
        let mut fast = Client::connect(session.socket());
        let _mapped = fast.map_window("org.gnoblin.Fast", "Fast");
        let observation = session.wait_for(|observation| {
            observation.len() == 2 && observation.focused().is_some_and(|window| window.title == "Fast")
        });
        let slow_entry = observation.titled("Slow").expect("the unacknowledging window");
        assert!(!slow_entry.mapped, "a window that never acked has no buffer");
        assert!(!slow_entry.focused, "it did not take focus from the mapped window");

        // A later state change still reaches the client that ignored the first
        // configure, so nothing is waiting on an acknowledgement.
        slow_window.toplevel.set_maximized();
        slow.roundtrip();
        let observation = session.wait_for(|observation| {
            observation
                .titled("Slow")
                .is_some_and(|window| window.geometry.width as i32 == headless_screen().0)
        });
        assert!(
            slow.state.toplevel_configures >= 2,
            "the second configure arrived without the first being acknowledged, got {}",
            slow.state.toplevel_configures
        );
        assert_eq!(
            observation.titled("Slow").map(|window| window.geometry.height as i32),
            Some(headless_screen().1),
            "the maximised window covers the work area"
        );
    });
}

// The stock window manager's focus policy (rotation, modal handover, raise, refusal of a window with no output) decides this.
#[test]
fn a_window_with_no_output_to_land_on_is_not_managed() {
    let session = Session::start(Headless::empty());
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let _window = client.create_window("org.gnoblin.Lost", "Lost");

        let observation = session.windows();
        assert!(
            observation.is_empty(),
            "a window with no output to be placed on is refused: {observation:#?}"
        );
        assert!(observation.focused().is_none(), "nothing holds focus");
        assert!(observation.outputs().is_empty());

        // The session is still serving: another client connects and completes a
        // round trip, which proves the loop and the display survived the refusal.
        let mut other = Client::connect(session.socket());
        other.roundtrip();
    });
}

/// The first configure suggests no size, so a toolkit picks its own, and GTK 4 keeps the size it picks (a saved one
/// included) inside the bounds that configure carries. With none, gnome-text-editor opened at a saved 1714 by 1304 on
/// a 1704 by 941 output. The first configure carries the work area of the window's output; once the client has its
/// size, a floating window's configures carry none, as before.
#[test]
fn a_new_toplevel_is_told_its_outputs_work_area_as_bounds() {
    let session = Session::start(Headless::new());
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let window = client.create_window("org.gnoblin.Bounded", "Bounded");
        client.wait_until("the first configure", |client| client.state.toplevel_configures >= 1);
        assert_eq!(
            (client.state.width, client.state.height),
            (0, 0),
            "the client picks its own size"
        );
        assert_eq!(
            client.state.bounds,
            Some(headless_screen()),
            "the first configure names the output's work area as the bounds"
        );
        client.destroy(window);
    });
}

#[test]
fn a_popup_grab_on_a_tracked_parent_keeps_the_popup() {
    let session = Session::start(Headless::new());
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.gnoblin.Menu", "Menu");
        session.wait_for(|observation| observation.only().is_some_and(|window| window.mapped));

        let surface = client.compositor.create_surface(&client.qh, ());
        let xdg_surface = client.wm_base.get_xdg_surface(&surface, &client.qh, ());
        let positioner = client.wm_base.create_positioner(&client.qh, ());
        positioner.set_size(120, 60);
        positioner.set_anchor_rect(0, 0, 10, 10);
        // A popup of a managed window, grabbing before it maps: Smithay hands the
        // grab to the handler on the commit, and the grab holds with nothing to end it.
        let popup = xdg_surface.get_popup(Some(&window.xdg_surface), &positioner, &client.qh, ());
        popup.grab(&client.seat, client.state.last_serial);
        surface.commit();
        client.roundtrip();

        assert!(
            client.state.popup_configures >= 1,
            "the popup was configured, so it is tracked under its parent"
        );
        assert!(!client.state.popup_done, "the popup was not dismissed");
    });
}

#[test]
fn a_popup_grab_without_a_parent_does_not_stop_the_session() {
    let session = Session::start_allowing_focus(Headless::new());
    session.run(|session| {
        let mut client = Client::connect(session.socket());

        // A popup with no parent at all, asking for a grab and then mapping. A
        // parentless popup that maps is a protocol error, which Smithay raises on
        // this client before any grab can be decided.
        let surface = client.compositor.create_surface(&client.qh, ());
        let xdg_surface = client.wm_base.get_xdg_surface(&surface, &client.qh, ());
        let positioner = client.wm_base.create_positioner(&client.qh, ());
        positioner.set_size(120, 60);
        positioner.set_anchor_rect(0, 0, 10, 10);
        let popup = xdg_surface.get_popup(None, &positioner, &client.qh, ());
        popup.grab(&client.seat, client.state.last_serial);
        surface.commit();
        let first = client.queue.roundtrip(&mut client.state);
        let mut disconnected = first.is_err();
        if !disconnected {
            disconnected = client.queue.roundtrip(&mut client.state).is_err();
        }
        assert!(
            disconnected,
            "the parentless popup was refused on this client only: {first:?}"
        );
        drop(client);

        // The session keeps serving another client.
        let mut other = Client::connect(session.socket());
        let _window = other.map_window("org.gnoblin.After", "After");
        session.wait_for(|observation| observation.focused().is_some_and(|window| window.title == "After"));
    });
}

#[test]
fn a_protocol_error_from_a_client_does_not_stop_the_compositor() {
    let session = Session::start_allowing_focus(Headless::new());
    session.run(|session| {
        let mut bad = Client::connect(session.socket());
        let _window = bad.map_window("org.gnoblin.Bad", "Bad");
        session
            .wait_for(|observation| observation.len() == 1 && observation.only().is_some_and(|window| window.mapped));

        // A client bug: a stride shorter than one row of pixels. The server answers
        // with a `wl_shm` protocol error, which ends this client's connection.
        let file = tempfile::tempfile().expect("a shared memory file");
        file.set_len(4096).expect("a pool that big");
        let pool = bad.shm.create_pool(file.as_fd(), 4096, &bad.qh, ());
        let _buffer = pool.create_buffer(0, 100, 100, 10, wl_shm::Format::Argb8888, &bad.qh, ());
        let first = bad.queue.roundtrip(&mut bad.state);
        let mut disconnected = first.is_err();
        if !disconnected {
            // The error may arrive just after the round trip's sync callback.
            disconnected = bad.queue.roundtrip(&mut bad.state).is_err();
        }
        assert!(disconnected, "the protocol error reached the client: {first:?}");
        drop(bad);

        // Another client maps, is focused and is the only window: the failed
        // client's toplevel went with its connection.
        let mut good = Client::connect(session.socket());
        let _window = good.map_window("org.gnoblin.Good", "Good");
        let observation = session.wait_for(|observation| {
            observation.len() == 1 && observation.focused().is_some_and(|window| window.title == "Good")
        });
        assert_eq!(
            observation.only().map(|window| window.title.as_str()),
            Some("Good"),
            "the failed client left nothing behind"
        );
    });
}

#[test]
fn a_socket_left_by_a_crashed_session_is_replaced() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let socket: PathBuf = directory.path().join("wayland-0.sock");
    // A plain file where the socket belongs: binding fails unless the stale path is
    // removed first.
    std::fs::write(&socket, b"stale").expect("a stale file");
    let config = Config {
        socket_path: Some(socket.clone()),
        ..crate::stock::config()
    };
    let server = Server::new(Box::new(Headless::new()), config).expect("the stale socket is replaced");
    let control = server.control();
    let worker = thread::spawn({
        let socket = socket.clone();
        move || {
            let _stop = StopOnDrop(control);
            let mut client = Client::connect(&socket);
            client.roundtrip();
        }
    });
    server.run().expect("the loop stops cleanly");
    worker.join().expect("the client connected and left");
    assert!(!socket.exists(), "the socket is removed when the session stops");
}

#[test]
fn a_client_that_never_pongs_is_unresponsive_until_it_answers() {
    let session = Session::start_with_timeout(Headless::new(), Duration::from_millis(1000));
    session.run(|session| {
        let mut silent = Client::connect(session.socket());
        silent.state.silent = true;
        let _window = silent.map_window("org.gnoblin.Silent", "Silent");
        session.wait_for(|observation| observation.titled("Silent").is_some_and(|window| window.mapped));
        for _ in 0..5 {
            session.control.advance(600);
            silent.roundtrip();
        }
        let observation =
            session.wait_for(|observation| observation.titled("Silent").is_some_and(|window| window.unresponsive));
        assert!(observation.titled("Silent").is_some_and(|window| window.unresponsive));

        // Answering the held pings clears the mark.
        silent.state.silent = false;
        for (wm_base, serial) in std::mem::take(&mut silent.state.held) {
            wm_base.pong(serial);
        }
        silent.roundtrip();
        session.wait_for(|observation| observation.titled("Silent").is_some_and(|window| !window.unresponsive));
    });
}

#[test]
fn a_client_that_answers_its_pings_is_never_unresponsive() {
    let session = Session::start_with_timeout(Headless::new(), Duration::from_millis(1000));
    session.run(|session| {
        let mut prompt = Client::connect(session.socket());
        let _window = prompt.map_window("org.gnoblin.Prompt", "Prompt");
        session.wait_for(|observation| observation.titled("Prompt").is_some_and(|window| window.mapped));
        for _ in 0..10 {
            session.control.advance(300);
            prompt.roundtrip();
        }
        assert!(
            prompt.state.pings >= 2,
            "the client was pinged more than once, got {}",
            prompt.state.pings
        );
        assert!(
            !session
                .windows()
                .titled("Prompt")
                .is_some_and(|window| window.unresponsive),
            "a client that answers is never marked"
        );
    });
}

#[test]
fn a_zero_timeout_turns_the_pings_off() {
    let session = Session::start_with_timeout(Headless::new(), Duration::ZERO);
    session.run(|session| {
        let mut silent = Client::connect(session.socket());
        silent.state.silent = true;
        let _window = silent.map_window("org.gnoblin.Quiet", "Quiet");
        session.wait_for(|observation| observation.titled("Quiet").is_some_and(|window| window.mapped));
        session.control.advance(60_000);
        silent.roundtrip();
        assert_eq!(silent.state.pings, 0, "no ping is sent when the timeout is zero");
        assert!(
            !session
                .windows()
                .titled("Quiet")
                .is_some_and(|window| window.unresponsive)
        );
    });
}

// The interfaces this client binds but only ever listens to.

wayland_client::delegate_noop!(App: ignore wl_compositor::WlCompositor);
wayland_client::delegate_noop!(App: ignore wl_surface::WlSurface);
wayland_client::delegate_noop!(App: ignore wl_shm::WlShm);
wayland_client::delegate_noop!(App: ignore wl_shm_pool::WlShmPool);
wayland_client::delegate_noop!(App: ignore wl_buffer::WlBuffer);
wayland_client::delegate_noop!(App: ignore wl_output::WlOutput);
wayland_client::delegate_noop!(App: ignore xdg_positioner::XdgPositioner);
wayland_client::delegate_noop!(App: ignore zwp_text_input_manager_v3::ZwpTextInputManagerV3);
wayland_client::delegate_noop!(App: ignore zwp_input_method_manager_v2::ZwpInputMethodManagerV2);
wayland_client::delegate_noop!(App: ignore zwp_input_method_v2::ZwpInputMethodV2);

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

impl Dispatch<wl_seat::WlSeat, ()> for App {
    fn event(
        _: &mut Self,
        seat: &wl_seat::WlSeat,
        event: <wl_seat::WlSeat as Proxy>::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        {
            if capabilities.contains(wl_seat::Capability::Keyboard) {
                seat.get_keyboard(qh, ());
            }
            if capabilities.contains(wl_seat::Capability::Pointer) {
                seat.get_pointer(qh, ());
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: <wl_keyboard::WlKeyboard as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter { surface, .. } => {
                state.keyboard_enters += 1;
                state.seen.push(Seen::KeyboardEnter(surface.id()));
                state.keyboard_surface = Some(surface);
            }
            wl_keyboard::Event::Leave { .. } => state.keyboard_surface = None,
            wl_keyboard::Event::Key { .. } => state.keys += 1,
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: <wl_pointer::WlPointer as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface,
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_enters += 1;
                state.pointer_at = Some((surface_x, surface_y));
                state.pointer_surface = Some(surface);
            }
            wl_pointer::Event::Leave { .. } => {
                state.pointer_leaves += 1;
                state.pointer_at = None;
                state.pointer_surface = None;
            }
            wl_pointer::Event::Button { .. } => state.pointer_buttons += 1,
            wl_pointer::Event::Motion {
                surface_x, surface_y, ..
            } => state.pointer_at = Some((surface_x, surface_y)),
            _ => {}
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for App {
    fn event(
        state: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: <xdg_wm_base::XdgWmBase as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            state.pings += 1;
            if state.silent {
                state.held.push((wm_base.clone(), serial));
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
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            state.seen.push(Seen::Configure(xdg_surface.id()));
            state.configures += 1;
            state.last_serial = serial;
            if !state.no_ack {
                xdg_surface.ack_configure(serial);
                state.acks += 1;
            }
        }
    }
}

impl Dispatch<zwp_text_input_v3::ZwpTextInputV3, ()> for App {
    fn event(
        state: &mut Self,
        _: &zwp_text_input_v3::ZwpTextInputV3,
        event: <zwp_text_input_v3::ZwpTextInputV3 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_text_input_v3::Event::Enter { surface } => state.seen.push(Seen::TextEnter(surface.id())),
            zwp_text_input_v3::Event::Leave { surface } => state.seen.push(Seen::TextLeave(surface.id())),
            _ => {}
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for App {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: <xdg_toplevel::XdgToplevel as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, states } => {
                state.toplevel_configures += 1;
                state.width = width;
                state.height = height;
                // Each state is a native-endian u32 in the byte array.
                state.states = states
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter_map(|raw| {
                        let value = u32::from_ne_bytes([raw[0], raw[1], raw[2], raw[3]]);
                        xdg_toplevel::State::try_from(value).ok()
                    })
                    .collect();
            }
            xdg_toplevel::Event::ConfigureBounds { width, height } => {
                state.bounds = Some((width, height));
            }
            xdg_toplevel::Event::Close => state.closed = true,
            _ => {}
        }
    }
}

impl Dispatch<xdg_popup::XdgPopup, ()> for App {
    fn event(
        state: &mut Self,
        popup: &xdg_popup::XdgPopup,
        event: <xdg_popup::XdgPopup as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_popup::Event::Configure { x, y, width, height } => {
                state.popup_configures += 1;
                state.popup_placed = Some((x, y, width, height));
            }
            xdg_popup::Event::PopupDone => {
                state.popup_done = true;
                state.popups_done.push(popup.clone());
            }
            _ => {}
        }
    }
}

/// The rectangles the pair tests place their windows at: two windows with a gap between them.
const PAIR_LEFT: Rect = Rect::new(100, 100, 300, 200);
/// The rectangle the pair tests place `Right` at.
const PAIR_RIGHT: Rect = Rect::new(600, 100, 300, 200);
/// Two overlapping windows: `Right` covers the right part of `Left`.
const OVERLAP_LOWER: Rect = Rect::new(100, 100, 300, 200);
/// The window above `OVERLAP_LOWER`, shifted right by 100.
const OVERLAP_UPPER: Rect = Rect::new(200, 100, 300, 200);

/// Pumps the client until the session observes a window titled `title`.
fn wait_titled(session: &Handle, client: &mut Client, title: &str) {
    let deadline = Instant::now() + TIMEOUT;
    while session.windows().titled(title).is_none() {
        assert!(Instant::now() < deadline, "the window {title} is never observed");
        thread::sleep(Duration::from_millis(5));
        client.roundtrip();
    }
}

/// Creates a window, places it at `rect` through the session's control, and configures and
/// draws it at that size. The placement is drawn at `rect` before this returns.
fn place_window(session: &Handle, client: &mut Client, app_id: &str, title: &str, rect: Rect) -> Window {
    let window = client.create_window(app_id, title);
    wait_titled(session, client, title);
    session.control.move_window(window_id(session, title), rect);
    settle_size(client, (rect.width as i32, rect.height as i32));
    draw_configured(client, &window);
    let deadline = Instant::now() + TIMEOUT;
    while drawn(session, window_id(session, title)).1 != rect {
        assert!(
            Instant::now() < deadline,
            "the window {title} is never drawn at {rect:?}"
        );
        thread::sleep(Duration::from_millis(5));
    }
    window
}

/// Places `Left` and `Right` on one client at the given rectangles.
fn map_pair(session: &Handle, client: &mut Client, left: Rect, right: Rect) -> (Window, Window) {
    let left_window = place_window(session, client, "org.gnoblin.Left", "Left", left);
    let right_window = place_window(session, client, "org.gnoblin.Right", "Right", right);
    (left_window, right_window)
}

/// Processes the client's events until its toplevel is configured to `size`.
fn settle_size(client: &mut Client, size: (i32, i32)) {
    let deadline = Instant::now() + TIMEOUT;
    while (client.state.width, client.state.height) != size {
        assert!(
            Instant::now() < deadline,
            "the client never received the configure {size:?}; last {:?}",
            (client.state.width, client.state.height)
        );
        thread::sleep(Duration::from_millis(5));
        client.roundtrip();
    }
}

/// Attaches a buffer of exactly the size the server configured, so the drawn node
/// has the placement's bounds.
fn draw_configured(client: &mut Client, window: &Window) {
    client.roundtrip();
    let (width, height) = (client.state.width, client.state.height);
    client.attach_buffer(window, width, height);
}

/// The window the session observes under `title`.
fn window_id(session: &Handle, title: &str) -> WindowId {
    session.windows().titled(title).expect("the window is observed").id
}

/// The bounds a window is drawn at, once it is drawn.
fn drawn(session: &Handle, window: WindowId) -> (gnoblin_render::Mat4, Rect) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(Some(node)) = session.control.drawn_node(window) {
            return node;
        }
        assert!(Instant::now() < deadline, "the window {window:?} is never drawn");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Projects a surface-local point through a drawn matrix, the way the renderer places it.
fn project(matrix: &gnoblin_render::Mat4, (u, v): (f64, f64)) -> (f64, f64) {
    let [x, y, _, w] = matrix.apply([u, v, 0.0, 1.0]);
    (x / w, y / w)
}

/// The global pixel the drawn matrix puts surface point `local` at, rounded to a pointer position.
fn drawn_at(matrix: &gnoblin_render::Mat4, local: (f64, f64)) -> Point {
    let (x, y) = project(matrix, local);
    Point::new(x.round() as i32, y.round() as i32)
}

/// Moves the pointer to `at`, lets the loop process it, and returns the surface point the client
/// received, or `None` when the pointer is over no surface of the client.
fn point_at(session: &Handle, client: &mut Client, at: Point) -> Option<(f64, f64)> {
    client.inject_motion(session, at);
    settle(session);
    client.roundtrip();
    client.state.pointer_at
}

/// Fails unless the client's pointer was at `got` and `want` is within two pixels of it.
fn assert_pointer_at(got: Option<(f64, f64)>, want: (f64, f64), what: &str) {
    let got = got.unwrap_or_else(|| panic!("{what}: the pointer reached no surface"));
    assert!(
        (got.0 - want.0).abs() <= 2.0 && (got.1 - want.1).abs() <= 2.0,
        "{what}: the pointer reached {got:?}, the drawn geometry predicts {want:?}"
    );
}

// Windows cascade from (32, 32) under the stock window manager; `NullWm` puts them at the origin.
#[test]
fn overlapping_windows_at_equal_depth_go_to_the_last_drawn_and_a_raise_moves_the_winner() {
    let session = session_on(WmOptions::default(), Arc::new(ManualClock::new()));
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let _pair = map_pair(session, &mut client, OVERLAP_LOWER, OVERLAP_UPPER);
        session.wait_for(|observation| topmost(observation) == Some("Right"));

        // Both windows are flat at the same depth and cover (250, 150). Right is drawn last, so it
        // gets the pointer: its surface point is (50, 50), where Left's would be (150, 50).
        let overlap = Point::new(250, 150);
        assert_pointer_at(
            point_at(session, &mut client, overlap),
            (50.0, 50.0),
            "the topmost window",
        );

        // Raising Left by a press on its exposed part makes it the last drawn, so the same point
        // now reaches Left.
        client.click(session, only_point_of(session, "Left"));
        session.wait_for(|observation| topmost(observation) == Some("Left"));
        assert_pointer_at(
            point_at(session, &mut client, overlap),
            (150.0, 50.0),
            "the window raised above the other",
        );
    });
}

#[test]
fn a_modal_takes_the_keys_from_the_client_until_it_is_cleared() {
    let session = Session::start(Headless::new());
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.gnoblin.Test", "Modal");
        session.wait_for(|observation| observation.only().is_some_and(|window| window.mapped));

        let output = session.windows().outputs().first().copied().expect("an output");
        let image = Image::new(gnoblin_types::Size { width: 2, height: 2 }, 8, vec![0; 16]).expect("a 2x2 image");
        let overlay = Overlay::new(Rect::from_size(gnoblin_types::Size { width: 2, height: 2 }), &image)
            .expect("a non-empty overlay");
        session.control.set_modal(Some(Modal::new(output, overlay)));

        session.control.inject_input(InputEvent::Key {
            device: DeviceId::VIRTUAL,
            keycode: 30,
            pressed: true,
        });
        assert_eq!(
            session.control.modal_events(),
            Some(vec![ModalEvent::Key {
                keycode: 30,
                state: gnoblin_types::KeyState::Pressed,
            }]),
            "the modal queued the key instead of the client"
        );
        client.roundtrip();
        assert_eq!(client.state.keys, 0, "the client received no key while the modal stood");

        session.control.set_modal(None);
        session.control.inject_input(InputEvent::Key {
            device: DeviceId::VIRTUAL,
            keycode: 30,
            pressed: true,
        });
        let deadline = Instant::now() + TIMEOUT;
        while client.state.keys == 0 {
            assert!(
                Instant::now() < deadline,
                "the client never received the key after the modal"
            );
            client.roundtrip();
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            session.control.modal_events(),
            Some(Vec::new()),
            "no modal event after clearing"
        );

        client.destroy(window);
    });
}

/// The pointer still moves while a modal stands: a press reaches the modal at the place the pointer went, and the client
/// under it hears neither the motion nor the press.
#[test]
fn a_modal_hears_a_press_where_the_pointer_moved_and_the_client_under_it_hears_nothing() {
    // The failure this prevents (gnoblin-fxl2, the 2026-12-03 human-input run): a click on the consent dialog's Allow
    // or Deny did nothing. A modal took every pointer motion and dropped it, so the pointer stayed where it was when
    // the dialog opened and each press reached the dialog at that old place, outside its buttons.
    let session = Session::start(Headless::new());
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.gnoblin.Test", "Under the modal");
        let observation = session.wait_for(|observation| observation.only().is_some_and(|window| window.mapped));
        let geometry = observation.only().expect("the window").geometry;
        client.inject_motion(session, Point::new(geometry.x + 5, geometry.y + 5));
        client.wait_until("the pointer on the window", |client| client.state.pointer_enters == 1);

        let output = session.windows().outputs().first().copied().expect("an output");
        let image = Image::new(gnoblin_types::Size { width: 2, height: 2 }, 8, vec![0; 16]).expect("a 2x2 image");
        let overlay = Overlay::new(Rect::from_size(gnoblin_types::Size { width: 2, height: 2 }), &image)
            .expect("a non-empty overlay");
        session.control.set_modal(Some(Modal::new(output, overlay)));
        let heard_at = client.state.pointer_at;

        let first = Point::new(geometry.x + 40, geometry.y + 30);
        let second = Point::new(geometry.x + 60, geometry.y + 50);
        client.inject_motion(session, first);
        client.inject_motion(session, second);
        session.control.inject_input(InputEvent::PointerButton {
            device: DeviceId::VIRTUAL,
            button: BTN_LEFT,
            pressed: true,
        });
        let at = |point: Point| (f64::from(point.x), f64::from(point.y));
        assert_eq!(
            session.control.modal_events(),
            Some(vec![
                ModalEvent::PointerMotion {
                    x: at(first).0,
                    y: at(first).1,
                },
                ModalEvent::PointerMotion {
                    x: at(second).0,
                    y: at(second).1,
                },
                ModalEvent::PointerButton {
                    x: at(second).0,
                    y: at(second).1,
                    button: BTN_LEFT,
                    state: gnoblin_types::KeyState::Pressed,
                },
            ]),
            "the modal hears where the pointer went, and the press there"
        );
        client.roundtrip();
        assert_eq!(
            (
                client.state.pointer_at,
                client.state.pointer_buttons,
                client.state.pointer_leaves
            ),
            (heard_at, 0, 0),
            "the client under the modal hears no motion, no press and no leave"
        );

        // Once the modal is gone the window hears where the pointer is now.
        session.control.set_modal(None);
        client.wait_until("the pointer where it went under the modal", |client| {
            client.state.pointer_at == Some((60.0, 50.0))
        });
        client.destroy(window);
    });
}

#[test]
fn a_click_in_an_overlap_goes_to_the_topmost_window() {
    let session = Session::start_allowing_focus(Headless::new());
    session.run(|session| {
        let mut older = Client::connect(session.socket());
        older.map_window("org.gnoblin.Test", "Older");
        let mut newer = Client::connect(session.socket());
        newer.map_window("org.gnoblin.Test", "Newer");
        let observation = session.wait_for(|observation| {
            observation.titled("Older").is_some_and(|window| window.mapped)
                && observation.titled("Newer").is_some_and(|window| window.mapped)
        });
        let older_geometry = observation.titled("Older").expect("the older window").geometry;
        let newer_geometry = observation.titled("Newer").expect("the newer window").geometry;

        // The first point of the newer window that the older one also covers.
        let mut overlap = None;
        'search: for y in (i64::from(newer_geometry.y)..newer_geometry.bottom()).step_by(8) {
            for x in (i64::from(newer_geometry.x)..newer_geometry.right()).step_by(8) {
                let inside_older = x >= i64::from(older_geometry.x)
                    && x < older_geometry.right()
                    && y >= i64::from(older_geometry.y)
                    && y < older_geometry.bottom();
                if inside_older {
                    overlap = Some(Point::new(x as i32, y as i32));
                    break 'search;
                }
            }
        }
        let overlap = overlap.expect("the test windows overlap");

        newer.click(session, overlap);
        newer.roundtrip();
        older.roundtrip();
        assert!(newer.state.pointer_enters >= 1, "the topmost window received the click");
        assert_eq!(older.state.pointer_enters, 0, "the window underneath did not");
    });
}

#[test]
fn click_mode_leaves_focus_where_the_pointer_passes() {
    let session = focus_session(FocusMode::Click);
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let (first, second) = map_pair(session, &mut client, PAIR_LEFT, PAIR_RIGHT);
        session.wait_for(|observation| observation.focused().is_some_and(|window| window.title == "Left"));
        client.roundtrip();
        assert!(client.keyboard_is_on(&first), "the first window holds the keyboard");

        let entered = client.state.pointer_enters;
        client.move_pointer(session, only_point_of(session, "Right"));
        assert!(
            client.state.pointer_enters > entered,
            "the pointer entered the second window"
        );
        assert!(client.keyboard_is_on(&first), "click mode does not follow the pointer");
        assert!(
            !client.keyboard_is_on(&second),
            "the second window did not take the keyboard"
        );
    });
}

/// Waits until the loop has run every command queued before this call. Commands and input
/// share one queue, drained in order, so the reply to this query marks that point.
fn settle(session: &Handle) {
    let _ = session.control.modal_events();
}

/// The title of the topmost window: the first window of the stacking order.
fn topmost(observation: &SessionSnapshot) -> Option<&str> {
    let top = observation.stacking().first()?;
    observation
        .windows()
        .find(|window| window.id == *top)
        .map(|window| window.title.as_str())
}

// Windows cascade from (32, 32) under the stock window manager; `NullWm` puts them at the origin.
#[test]
fn raise_on_click_raises_the_window_pressed_in_its_exposed_part() {
    let session = session_on(WmOptions::default(), Arc::new(ManualClock::new()));
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let _pair = map_pair(session, &mut client, OVERLAP_LOWER, OVERLAP_UPPER);
        session.wait_for(|observation| topmost(observation) == Some("Right"));

        // Right covers the overlap, so a press there reaches Right until Left is raised.
        client.click(session, Point::new(250, 150));
        session.wait_for(|observation| observation.focused().is_some_and(|window| window.title == "Right"));

        client.click(session, only_point_of(session, "Left"));
        session.wait_for(|observation| topmost(observation) == Some("Left"));
        session.wait_for(|observation| observation.focused().is_some_and(|window| window.title == "Left"));

        // Left now lies above Right, so the same overlap point is Left's.
        client.click(session, Point::new(250, 150));
        session.wait_for(|observation| observation.focused().is_some_and(|window| window.title == "Left"));
        assert_eq!(
            topmost(&session.windows()),
            Some("Left"),
            "the overlap press changed the stacking"
        );
    });
}

#[test]
fn raise_on_click_off_focuses_the_window_without_raising_it() {
    let session = session_on(
        WmOptions {
            raise_on_click: false,
            ..WmOptions::default()
        },
        Arc::new(ManualClock::new()),
    );
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let _pair = map_pair(session, &mut client, OVERLAP_LOWER, OVERLAP_UPPER);
        session.wait_for(|observation| topmost(observation) == Some("Right"));
        let before = session.windows().stacking().to_vec();

        client.click(session, only_point_of(session, "Left"));
        session.wait_for(|observation| observation.focused().is_some_and(|window| window.title == "Left"));
        let after = session.windows().stacking().to_vec();
        assert_eq!(after, before, "a press without raise_on_click changed the stacking");
    });
}

/// Where the popup tests put their window: a popup hung off its bottom right corner is wholly outside it.
const MENU_WINDOW: Rect = Rect::new(100, 100, 300, 200);

#[test]
fn a_popup_that_hangs_past_its_window_takes_the_pointer_there() {
    let session = Session::start(Headless::new());
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let window = place_window(session, &mut client, "org.gnoblin.Menu", "Menu", MENU_WINDOW);
        let mut place = Place::at(0, 0, (60, 40));
        place.anchor_rect = (0, 0, 300, 200);
        place.anchor = xdg_positioner::Anchor::BottomRight;
        let popup = client.map_popup(&window.xdg_surface, &place);
        assert_eq!(
            client.state.popup_placed,
            Some((300, 200, 60, 40)),
            "the popup is placed at the corner of its parent"
        );

        point_at(session, &mut client, Point::new(150, 150));
        assert_eq!(
            client.state.pointer_surface.as_ref(),
            Some(&window.surface),
            "over the window the pointer is on the window"
        );
        // The popup spans (400, 300) to (460, 340): wholly outside the window, where only the popup can be.
        let at = point_at(session, &mut client, Point::new(410, 310));
        assert_pointer_at(at, (10.0, 10.0), "over the popup");
        assert_eq!(
            client.state.pointer_surface.as_ref(),
            Some(&popup.surface),
            "the popup, not the window, holds the pointer past the window's edge"
        );
        // Past the popup's own edge there is nothing.
        point_at(session, &mut client, Point::new(470, 350));
        assert!(
            client.state.pointer_surface.is_none(),
            "beside the popup the pointer is on no surface"
        );
    });
}

#[test]
fn a_popup_gives_up_the_pointer_when_it_is_destroyed() {
    let session = Session::start(Headless::new());
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let window = place_window(session, &mut client, "org.gnoblin.Menu", "Menu", MENU_WINDOW);
        // The popup covers part of the window, so what is under it once it is gone is the window.
        let popup = client.map_popup(&window.xdg_surface, &Place::at(10, 10, (60, 40)));
        let at = point_at(session, &mut client, Point::new(115, 115));
        assert_pointer_at(at, (5.0, 5.0), "over the popup");
        assert_eq!(client.state.pointer_surface.as_ref(), Some(&popup.surface));

        let leaves = client.state.pointer_leaves;
        popup.popup.destroy();
        client.roundtrip();
        assert_eq!(
            client.state.pointer_leaves,
            leaves + 1,
            "the client hears the pointer leave the popup while the surface is still there to name"
        );
        assert_eq!(
            client.state.pointer_surface.as_ref(),
            Some(&window.surface),
            "the pointer is on the window beneath without moving"
        );
    });
}

#[test]
fn a_grabbed_popup_takes_the_keyboard_and_a_new_window_ends_the_grab() {
    let session = Session::start_allowing_focus(Headless::new());
    session.run(|session| {
        let mut menu = Client::connect(session.socket());
        let window = place_window(session, &mut menu, "org.gnoblin.Menu", "Menu", MENU_WINDOW);
        let mut place = Place::at(10, 10, (60, 40));
        place.grab = true;
        let popup = menu.map_popup(&window.xdg_surface, &place);
        menu.roundtrip();
        assert_eq!(
            menu.state.keyboard_surface.as_ref(),
            Some(&popup.surface),
            "a grabbed popup holds the keyboard"
        );
        assert!(
            !menu.state.popup_done,
            "the grab holds while nothing else takes the keyboard"
        );

        let mut other = Client::connect(session.socket());
        let _window = other.map_window("org.gnoblin.Other", "Other");
        menu.wait_until(
            "the popup to be dismissed by the window that took the keyboard",
            |menu| menu.state.popup_done,
        );
        assert_eq!(menu.state.popups_done, std::slice::from_ref(&popup.popup));
    });
}

/// What a client with a text input has to hear as the keyboard moves between its surfaces, with the seat's input
/// method bound or not: the compositor tells a text input of its focus itself while none is.
struct Typing {
    /// The input method's own connection, kept so the input method stays bound.
    _method: Option<(Client, zwp_input_method_v2::ZwpInputMethodV2)>,
    /// The application, with a text input on the seat.
    app: Client,
    _input: zwp_text_input_v3::ZwpTextInputV3,
    window: Window,
}

impl Typing {
    /// Creates a text input, binds an input method after it when `with_input_method` says so, as wlcs's fixture does,
    /// and maps a window of the application that takes the keyboard and has the text input enter it.
    fn start(session: &Handle, with_input_method: bool) -> Self {
        let mut app = Client::connect(session.socket());
        let input = app.text_input();
        app.roundtrip();
        let method = with_input_method.then(|| {
            let mut ime = Client::connect(session.socket());
            let method = ime.input_method();
            ime.roundtrip();
            (ime, method)
        });
        let window = place_window(session, &mut app, "org.gnoblin.Editor", "Editor", MENU_WINDOW);
        app.wait_until("the text input to enter the window", |app| {
            app.state.seen.contains(&Seen::TextEnter(window.surface.id()))
        });
        Self {
            _method: method,
            app,
            _input: input,
            window,
        }
    }

    /// The events `enter` and `leave` of the text input since `mark`, in order.
    fn text_since(&self, mark: usize) -> Vec<Seen> {
        self.app.state.seen[mark..]
            .iter()
            .filter(|seen| matches!(seen, Seen::TextEnter(_) | Seen::TextLeave(_)))
            .cloned()
            .collect()
    }

    /// How many events the application has seen so far.
    fn mark(&self) -> usize {
        self.app.state.seen.len()
    }
}

/// Runs `body` against a started [`Typing`] in a session where new windows take the keyboard.
fn typing(with_input_method: bool, body: impl FnOnce(&Handle, Typing) + Send + 'static) {
    let session = Session::start_allowing_focus(Headless::new());
    session.run(move |session| body(session, Typing::start(session, with_input_method)));
}

/// A child toplevel of the window takes the keyboard when it maps and gives it back when it is destroyed: the case the
/// wlcs test `text_input_enters_parent_surface_after_child_destroyed` is about.
fn the_keyboard_changes_windows(with_input_method: bool) {
    typing(with_input_method, |_, mut typing| {
        let child = typing.app.create_window("org.gnoblin.Child", "Child");
        child.toplevel.set_parent(Some(&typing.window.toplevel));
        typing.app.roundtrip();
        let mark = typing.mark();
        typing.app.attach_buffer(&child, 200, 150);
        typing
            .app
            .wait_until("the keyboard to reach the child", |app| app.keyboard_is_on(&child));
        assert_eq!(
            typing.text_since(mark),
            [
                Seen::TextLeave(typing.window.surface.id()),
                Seen::TextEnter(child.surface.id())
            ],
            "the keyboard moving to the child is one leave of the window and one enter of the child, not a pair more"
        );

        let mark = typing.mark();
        let child_surface = child.surface.id();
        typing.app.destroy(child);
        typing.app.wait_until("the keyboard to return to the window", |app| {
            app.keyboard_is_on(&typing.window)
        });
        assert_eq!(
            typing.text_since(mark),
            [
                Seen::TextLeave(child_surface),
                Seen::TextEnter(typing.window.surface.id())
            ],
            "the keyboard coming back is one leave of the child and one enter of the window"
        );
    });
}

// Windows cascade from (32, 32) under the stock window manager; `NullWm` puts them at the origin.
#[test]
fn a_text_input_hears_one_leave_and_one_enter_when_the_keyboard_changes_windows() {
    the_keyboard_changes_windows(true);
}

// Windows cascade from (32, 32) under the stock window manager; `NullWm` puts them at the origin.
#[test]
fn a_text_input_hears_one_leave_and_one_enter_when_the_keyboard_changes_windows_without_an_input_method() {
    the_keyboard_changes_windows(false);
}

/// xdg-shell lets a client map a window only after it acknowledged the initial configure, and the keyboard, which the
/// text input follows, goes to a window when it maps. The text-input protocol states no order between the configure and
/// the enter, so this is the compositor's own and is pinned here.
fn the_text_input_enters_after_the_configure(with_input_method: bool) {
    typing(with_input_method, |_, mut typing| {
        let mark = typing.mark();
        let child = typing.app.create_window("org.gnoblin.Child", "Child");
        child.toplevel.set_parent(Some(&typing.window.toplevel));
        typing.app.roundtrip();
        typing.app.attach_buffer(&child, 200, 150);
        typing
            .app
            .wait_until("the keyboard to reach the child", |app| app.keyboard_is_on(&child));
        let events = &typing.app.state.seen[mark..];
        let configured = events
            .iter()
            .position(|seen| *seen == Seen::Configure(child.xdg_surface.id()))
            .expect("the child was configured");
        let entered = events
            .iter()
            .position(|seen| *seen == Seen::TextEnter(child.surface.id()))
            .expect("the text input entered the child");
        assert!(
            configured < entered,
            "the text input enters the child after the child's initial configure: {events:?}"
        );
    });
}

#[test]
fn a_text_input_enters_a_window_when_it_maps_after_the_window_was_configured() {
    the_text_input_enters_after_the_configure(true);
}

#[test]
fn a_text_input_enters_a_window_when_it_maps_after_the_window_was_configured_without_an_input_method() {
    the_text_input_enters_after_the_configure(false);
}

/// `xdg_popup.grab` is where a popup takes the keyboard, before the commit that asks for its first configure, so the
/// text input leaves the window and enters the popup first, once each, and the configure follows. Dismissing the popup
/// gives the keyboard, and the text input, back to the window. A popup took the keyboard around the text input, with no
/// input method bound, until the grab went through the same path as every other move of the keyboard.
fn a_grabbed_popup_takes_the_text_input(with_input_method: bool) {
    typing(with_input_method, |_, mut typing| {
        let mark = typing.mark();
        let mut place = Place::at(10, 10, (60, 40));
        place.grab = true;
        let popup = typing.app.map_popup(&typing.window.xdg_surface, &place);
        typing.app.roundtrip();
        assert_eq!(
            typing.app.state.seen[mark..],
            [
                Seen::TextLeave(typing.window.surface.id()),
                Seen::KeyboardEnter(popup.surface.id()),
                Seen::TextEnter(popup.surface.id()),
                Seen::Configure(popup.xdg_surface.id()),
            ]
        );

        let mark = typing.mark();
        let popup_surface = popup.surface.id();
        popup.popup.destroy();
        typing.app.roundtrip();
        typing.app.wait_until("the keyboard to return to the window", |app| {
            app.keyboard_is_on(&typing.window)
        });
        assert_eq!(
            typing.text_since(mark),
            [
                Seen::TextLeave(popup_surface),
                Seen::TextEnter(typing.window.surface.id())
            ]
        );
    });
}

#[test]
fn a_grabbed_popup_takes_the_text_input_with_the_keyboard_before_it_is_configured() {
    a_grabbed_popup_takes_the_text_input(true);
}

#[test]
fn a_grabbed_popup_takes_the_text_input_with_the_keyboard_without_an_input_method() {
    a_grabbed_popup_takes_the_text_input(false);
}

#[test]
fn a_popup_without_a_grab_leaves_the_text_input_where_it_is() {
    typing(true, |_, mut typing| {
        let mark = typing.mark();
        let place = Place::at(10, 10, (60, 40));
        let _popup = typing.app.map_popup(&typing.window.xdg_surface, &place);
        typing.app.roundtrip();
        assert_eq!(
            typing.text_since(mark),
            Vec::<Seen>::new(),
            "a popup that did not ask for the keyboard does not take the text input"
        );
    });
}

#[test]
fn grabbed_popups_are_dismissed_child_first_by_a_press_on_another_client() {
    let session = Session::start(Headless::new());
    session.run(|session| {
        let mut other = Client::connect(session.socket());
        let _other_window = place_window(
            session,
            &mut other,
            "org.gnoblin.Other",
            "Other",
            Rect::new(600, 100, 300, 200),
        );
        let mut menu = Client::connect(session.socket());
        let window = place_window(session, &mut menu, "org.gnoblin.Menu", "Menu", MENU_WINDOW);
        let mut place = Place::at(20, 20, (60, 40));
        place.grab = true;
        let first = menu.map_popup(&window.xdg_surface, &place);
        let second = menu.map_popup(&first.xdg_surface, &place);
        menu.roundtrip();
        assert!(menu.state.popups_done.is_empty(), "both popups are up");

        other.click(session, Point::new(700, 150));
        menu.roundtrip();
        assert_eq!(
            menu.state.popups_done,
            [second.popup.clone(), first.popup.clone()],
            "the child is dismissed before its parent"
        );
    });
}

#[test]
fn a_reactive_popup_follows_a_window_that_moves_and_another_stays_put() {
    let session = Session::start(Headless::new());
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let window = place_window(session, &mut client, "org.gnoblin.Menu", "Menu", MENU_WINDOW);
        // Up and to the left of the window, sliding back onto the output when it would leave it.
        let mut place = Place::at(0, 0, (60, 40));
        place.anchor = xdg_positioner::Anchor::TopLeft;
        place.gravity = xdg_positioner::Gravity::TopLeft;
        place.constraint_adjustment =
            xdg_positioner::ConstraintAdjustment::SlideX | xdg_positioner::ConstraintAdjustment::SlideY;
        place.reactive = true;
        let _reactive = client.map_popup(&window.xdg_surface, &place);
        assert_eq!(client.state.popup_placed, Some((-60, -40, 60, 40)));
        let configures = client.state.popup_configures;

        session
            .control
            .move_window(window_id(session, "Menu"), Rect::new(10, 10, 300, 200));
        client.wait_until("the reactive popup to be configured again", |client| {
            client.state.popup_configures > configures
        });
        assert_eq!(
            client.state.popup_placed,
            Some((-10, -10, 60, 40)),
            "the popup slid to stay on the output, which is ten pixels from the window's corner"
        );
    });
}

#[test]
fn a_popup_that_is_not_reactive_is_not_configured_when_its_window_moves() {
    let session = Session::start(Headless::new());
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let window = place_window(session, &mut client, "org.gnoblin.Menu", "Menu", MENU_WINDOW);
        let mut place = Place::at(0, 0, (60, 40));
        place.gravity = xdg_positioner::Gravity::TopLeft;
        place.constraint_adjustment =
            xdg_positioner::ConstraintAdjustment::SlideX | xdg_positioner::ConstraintAdjustment::SlideY;
        let _popup = client.map_popup(&window.xdg_surface, &place);
        let configures = client.state.popup_configures;

        session
            .control
            .move_window(window_id(session, "Menu"), Rect::new(10, 10, 300, 200));
        // The loop has applied the move once it answers, and the client has heard everything it sent after a trip.
        settle(session);
        client.roundtrip();
        assert_eq!(
            client.state.popup_configures, configures,
            "the popup was left where it was put"
        );
    });
}

/// A document's `shortcuts` or `touchpad-gestures`, as the compositor holds them after a commit.
fn accepted_config(json: &str) -> gnoblin_config::Config {
    gnoblin_config::Config::from_json_bytes(json.as_bytes()).expect("the test document is valid")
}

/// Waits until `path` exists, or fails after the session timeout.
fn wait_for_file(path: &Path, what: &str) {
    let deadline = Instant::now() + TIMEOUT;
    while !path.exists() {
        assert!(Instant::now() < deadline, "{what}: {} never appeared", path.display());
        thread::sleep(Duration::from_millis(5));
    }
}

/// Presses and releases Ctrl+Alt+T, the chord the shortcut tests bind.
fn press_ctrl_alt_t(handle: &Handle) {
    const CTRL: u32 = 29;
    const ALT: u32 = 56;
    const T: u32 = 20;
    for (keycode, pressed) in [
        (CTRL, true),
        (ALT, true),
        (T, true),
        (T, false),
        (ALT, false),
        (CTRL, false),
    ] {
        handle.control.inject_input(InputEvent::Key {
            device: DeviceId::VIRTUAL,
            keycode,
            pressed,
        });
    }
}

#[test]
fn a_committed_shortcut_table_takes_effect_in_a_running_session_and_its_removal_ends_it() {
    // The failure this prevents: shortcuts were read once at start, so a reload left the old
    // table in force and the first login after installing Gnoblin had none at all.
    let directory = tempfile::tempdir().expect("a temporary directory");
    let marker = directory.path().join("shortcut-ran");
    let session = Session::start(Headless::new());
    session.run(move |session| {
        press_ctrl_alt_t(session);
        thread::sleep(Duration::from_millis(300));
        assert!(!marker.exists(), "no shortcut is bound before the document says so");

        let json = format!(
            r#"{{"shortcuts":{{"touch":{{"binding":"<Control><Alt>t","command":["touch","{}"]}}}}}}"#,
            marker.display()
        );
        session
            .control
            .set_shortcuts(accepted_config(&json).shortcuts.expect("the shortcuts"));
        press_ctrl_alt_t(session);
        wait_for_file(&marker, "the committed shortcut runs");

        // A document with no `shortcuts` section ends the shortcut.
        std::fs::remove_file(&marker).expect("the marker is removed");
        session.control.set_shortcuts(gnoblin_config::Shortcuts::default());
        press_ctrl_alt_t(session);
        thread::sleep(Duration::from_millis(500));
        assert!(!marker.exists(), "the removed shortcut still ran");
    });
}

#[test]
fn a_shift_letter_shortcut_fires_whichever_case_the_letter_is_written_in() {
    // The failure this prevents: `Super+Shift+e` was bound to the keysym `e`, while the key under Shift is `E`, so the shortcut
    // never fired and the key typed an `E` into the focused window; only `Super+Shift+E` worked.
    const SUPER: u32 = 125;
    const SHIFT: u32 = 42;
    const E: u32 = 18;
    let directory = tempfile::tempdir().expect("a temporary directory");
    let session = Session::start(Headless::new());
    session.run(move |session| {
        for (spelling, name) in [("Super+Shift+e", "small"), ("Super+Shift+E", "capital")] {
            let marker = directory.path().join(name);
            let json = format!(
                r#"{{"shortcuts":{{"editor":{{"binding":"{spelling}","command":["touch","{}"]}}}}}}"#,
                marker.display()
            );
            session
                .control
                .set_shortcuts(accepted_config(&json).shortcuts.expect("the shortcuts"));
            for (keycode, pressed) in [
                (SUPER, true),
                (SHIFT, true),
                (E, true),
                (E, false),
                (SHIFT, false),
                (SUPER, false),
            ] {
                session.control.inject_input(InputEvent::Key {
                    device: DeviceId::VIRTUAL,
                    keycode,
                    pressed,
                });
            }
            wait_for_file(&marker, &format!("{spelling} runs on Super+Shift+E"));
        }
    });
}

#[test]
fn committed_touchpad_gestures_take_effect_in_a_running_session() {
    // The failure this prevents: the gesture table was built once at start, so a configured
    // swipe did nothing until the next login.
    use gnoblin_backend::{RawTouchpadKind, RawTouchpadPhase, RawTouchpadSample};
    let directory = tempfile::tempdir().expect("a temporary directory");
    let marker = directory.path().join("gesture-ran");
    let session = Session::start(Headless::new());
    session.run(move |session| {
        let swipe = |session: &Handle| {
            for (phase, dx) in [
                (RawTouchpadPhase::Begin, 0.0),
                (RawTouchpadPhase::Update, 120.0),
                (RawTouchpadPhase::Update, 120.0),
                (RawTouchpadPhase::End, 0.0),
            ] {
                session.control.inject_input(InputEvent::Touchpad(RawTouchpadSample {
                    device: DeviceId::new(1),
                    phase,
                    kind: RawTouchpadKind::Swipe,
                    fingers: 3,
                    dx,
                    dy: 0.0,
                    scale: 1.0,
                    angle: 0.0,
                }));
            }
        };
        swipe(session);
        thread::sleep(Duration::from_millis(300));
        assert!(!marker.exists(), "no gesture is bound before the document says so");

        let json = format!(
            r#"{{"touchpad-gestures":[{{"name":"touch","gesture":"swipe","fingers":3,"path":[{{"x":0,"y":0}},{{"x":1,"y":0}}],"tolerance":0.5,"command":["touch","{}"]}}]}}"#,
            marker.display()
        );
        session
            .control
            .set_touchpad_gestures(accepted_config(&json).touchpad_gestures);
        swipe(session);
        wait_for_file(&marker, "the committed gesture runs");

        std::fs::remove_file(&marker).expect("the marker is removed");
        session.control.set_touchpad_gestures(Vec::new());
        swipe(session);
        thread::sleep(Duration::from_millis(500));
        assert!(!marker.exists(), "the removed gesture still ran");
    });
}

#[test]
fn a_committed_check_alive_timeout_changes_when_a_silent_client_is_unresponsive() {
    // The failure this prevents: the timeout was read once at start. The session starts with
    // the pings off; a commit that sets a timeout must start them, and one that sets zero must
    // clear the mark again.
    let session = Session::start_with_timeout(Headless::new(), Duration::ZERO);
    session.run(|session| {
        let mut silent = Client::connect(session.socket());
        silent.state.silent = true;
        let _window = silent.map_window("org.gnoblin.Silent", "Silent");
        session.wait_for(|observation| observation.titled("Silent").is_some_and(|window| window.mapped));
        for _ in 0..5 {
            session.control.advance(600);
            silent.roundtrip();
        }
        assert!(
            !session
                .windows()
                .titled("Silent")
                .is_some_and(|window| window.unresponsive),
            "a zero timeout never marks a client"
        );

        let set = |timeout| {
            session.control.set_window_management(
                WmOptions::default(),
                gnoblin_wayland::TitlebarActions::default(),
                timeout,
            );
        };
        set(Duration::from_millis(1000));
        for _ in 0..5 {
            session.control.advance(600);
            silent.roundtrip();
        }
        session.wait_for(|observation| observation.titled("Silent").is_some_and(|window| window.unresponsive));

        set(Duration::ZERO);
        session.control.advance(600);
        silent.roundtrip();
        session.wait_for(|observation| observation.titled("Silent").is_some_and(|window| !window.unresponsive));
    });
}
