//! The seat and protocol round trips: a real `wayland-client` against the session.
//!
//! Every test starts a session on a socket of its own, connects real connections, drives
//! the input path through [`ControlHandle`] (the same calls a backend's input source
//! makes) and asserts on what each connection received. The failure-mode list each test
//! covers is at the top of the module it exercises:
//!
//! - `a_surface_is_told_the_scale_of_its_output`,
//!   `a_second_fractional_scale_object_is_an_error_on_the_manager`,
//!   `a_surface_may_have_a_fractional_scale_object_again_once_the_first_is_gone` — `protocols::wp_fractional_scale_v1`
//! - `a_locked_pointer_reports_motion_as_relative_events`,
//!   `a_locked_pointer_reports_a_mouse_as_relative_motion`,
//!   `a_confined_pointer_stays_inside_its_surface`, `a_confined_pointer_stays_inside_its_region`,
//!   `a_pointer_constraint_waits_until_its_window_has_the_keyboard`,
//!   `a_pointer_lock_is_released_when_focus_moves`,
//!   `a_session_lock_releases_a_pointer_lock` — `protocols::zwp_pointer_constraints_v1`
//! - `idle_notify_fires_after_its_timeout`, `input_resumes_an_idled_notification`,
//!   `an_idle_inhibitor_suppresses_idle_and_never_leaks` — `protocols::ext_idle_notify_v1`
//! - `presentation_feedback_reports_a_present_timestamp` — `protocols::wp_presentation_time`
//! - `a_shortcuts_inhibitor_is_refused_while_locked` — `protocols::zwp_keyboard_shortcuts_inhibit_v1`
//! - `text_input_enter_and_commit_round_trip`,
//!   `a_text_field_enabled_before_the_input_method_binds_is_activated`,
//!   `a_text_field_enabled_before_the_input_method_binds_is_not_activated_after_it_lost_focus`
//!   — `protocols::zwp_text_input_v3`
//! - `a_sandboxed_client_does_not_see_the_privileged_globals` — `protocols::wp_security_context_v1`
//! - `a_bound_key_is_consumed_and_its_release_is_not_leaked`,
//!   `a_keymap_change_under_a_held_key_keeps_its_target`,
//!   `a_window_remembers_its_layout`,
//!   `a_keyboard_repeat_committed_after_start_reaches_the_client`,
//!   `a_layout_committed_after_start_reaches_the_client` — `keyboard`

use gnoblin_wayland_testkit::stock;

use gnoblin_secret::SecretText;
use std::io::{Read, Seek};
use std::os::fd::AsFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use gnoblin_backend::headless::{Headless, HeadlessHandle};
use gnoblin_backend::{InputEvent, TouchPhase};
use gnoblin_lock::State as LockState;
use gnoblin_types::{DeviceId, NodeId, Point};
use gnoblin_wayland::{Config, ControlHandle, LoopError, Server, SessionSnapshot};
use wayland_client::backend::WaylandError;
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_region, wl_registry, wl_seat, wl_shm, wl_shm_pool,
    wl_surface, wl_touch,
};
use wayland_client::{Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::ext::idle_notify::v1::client::{ext_idle_notification_v1, ext_idle_notifier_v1};
use wayland_protocols::ext::session_lock::v1::client::{ext_session_lock_manager_v1, ext_session_lock_v1};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1};
use wayland_protocols::wp::idle_inhibit::zv1::client::{zwp_idle_inhibit_manager_v1, zwp_idle_inhibitor_v1};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
    zwp_keyboard_shortcuts_inhibit_manager_v1, zwp_keyboard_shortcuts_inhibitor_v1,
};
use wayland_protocols::wp::pointer_constraints::zv1::client::{
    zwp_confined_pointer_v1, zwp_locked_pointer_v1, zwp_pointer_constraints_v1,
};
use wayland_protocols::wp::presentation_time::client::{wp_presentation, wp_presentation_feedback};
use wayland_protocols::wp::relative_pointer::zv1::client::{zwp_relative_pointer_manager_v1, zwp_relative_pointer_v1};
use wayland_protocols::wp::security_context::v1::client::{wp_security_context_manager_v1, wp_security_context_v1};
use wayland_protocols::wp::text_input::zv3::client::{zwp_text_input_manager_v3, zwp_text_input_v3};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols_misc::zwp_input_method_v2::client::{zwp_input_method_manager_v2, zwp_input_method_v2};

/// How long a test waits for the session to reach a state before failing.
const TIMEOUT: Duration = Duration::from_secs(10);

/// `KEY_A` and `KEY_B` from `linux/input-event-codes.h`.
const KEY_A: u32 = 30;
const KEY_B: u32 = 48;

/// The centre of the buffer `map_window` draws, which sits at the window's frame origin.
///
/// The frame can be larger than the buffer, and only the drawn part takes pointer input, so
/// aiming at the frame's centre would miss the window.
fn centre(geometry: gnoblin_types::Rect) -> Point {
    Point::new(geometry.x + 100, geometry.y + 75)
}

/// The rectangle of the buffer `map_window` draws, at the frame's origin. Only this part of
/// a window takes pointer input.
fn drawn_buffer(frame: gnoblin_types::Rect) -> gnoblin_types::Rect {
    gnoblin_types::Rect::new(frame.x, frame.y, 200, 150)
}

/// What a worker thread can reach of a running session.
#[derive(Clone)]
struct Handle {
    socket: PathBuf,
    control: ControlHandle,
    observation: Arc<Mutex<SessionSnapshot>>,
    #[allow(dead_code)]
    backend: HeadlessHandle,
}

impl Handle {
    fn socket(&self) -> &Path {
        &self.socket
    }

    fn snapshot(&self) -> SessionSnapshot {
        self.observation.lock().expect("the observation lock").clone()
    }

    /// Waits for the observation to satisfy `predicate`, or fails with the last one.
    fn wait_for(&self, predicate: impl Fn(&SessionSnapshot) -> bool) -> SessionSnapshot {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let observation = self.snapshot();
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

    /// Waits until the one window is mapped and focused, and answers its geometry.
    fn focused_window(&self) -> gnoblin_types::Rect {
        let observation =
            self.wait_for(|observation| observation.only().is_some_and(|window| window.mapped && window.focused));
        observation.only().expect("the window").geometry
    }

    /// Queues a pointer motion at a global position.
    fn move_pointer(&self, at: Point) {
        let output = self.snapshot().outputs().first().copied().expect("an output");
        self.control.inject_input(InputEvent::PointerMotion {
            device: DeviceId::VIRTUAL,
            output,
            position: at,
        });
    }

    /// Queues a pointer motion by a distance, which is how a mouse reports it: a device that states a
    /// delta, not a place.
    fn move_pointer_by(&self, dx: i32, dy: i32) {
        self.control.inject_input(InputEvent::PointerMotionRelative {
            device: DeviceId::VIRTUAL,
            dx,
            dy,
        });
    }

    /// Queues a pointer motion and a click.
    fn click(&self, at: Point) {
        self.move_pointer(at);
        self.control.inject_input(InputEvent::PointerButton {
            device: DeviceId::VIRTUAL,
            button: 0x110,
            pressed: true,
        });
        self.control.inject_input(InputEvent::PointerButton {
            device: DeviceId::VIRTUAL,
            button: 0x110,
            pressed: false,
        });
    }

    /// Queues a key edge.
    fn key(&self, keycode: u32, pressed: bool) {
        self.control.inject_input(InputEvent::Key {
            device: DeviceId::VIRTUAL,
            keycode,
            pressed,
        });
    }

    /// Queues a pointer motion that leaves every output, which is how focus moves away
    /// from a locked surface.
    fn pointer_leave(&self) {
        self.control.inject_input(InputEvent::PointerLeave);
    }

    /// Queues a scroll at the pointer, in 1/120 of a step on each axis.
    fn scroll(&self, horizontal: i32, vertical: i32) {
        self.control.inject_input(InputEvent::PointerAxis {
            device: DeviceId::VIRTUAL,
            horizontal,
            vertical,
        });
    }

    /// Queues a touch point's change at a global position on the first output.
    fn touch(&self, slot: u32, at: Point, phase: TouchPhase) {
        let output = self.snapshot().outputs().first().copied().expect("an output");
        self.control.inject_input(InputEvent::Touch {
            device: DeviceId::VIRTUAL,
            output,
            slot,
            position: at,
            phase,
        });
    }

    /// Queues one drawing tablet event, with the first output as the output a tool event names.
    fn tablet(&self, event: impl FnOnce(gnoblin_types::OutputId) -> gnoblin_backend::tablet::TabletEvent) {
        let output = self.snapshot().outputs().first().copied().expect("an output");
        self.control.inject_input(InputEvent::Tablet(event(output)));
    }
}

/// Stops the session when the worker finishes, including when it panics.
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
    fn start() -> Self {
        Self::with_config(crate::stock::config())
    }

    /// Creates a session with a configuration of the test's choosing.
    fn with_config(config: Config) -> Self {
        let backend = Headless::new();
        let backend_handle = backend.handle();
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
            backend: backend_handle,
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
            std::panic::resume_unwind(payload);
        }
        outcome.expect("the loop stops cleanly");
    }
}

/// What a client records from the events it receives.
#[derive(Default, Debug)]
struct App {
    // Window and focus.
    configures: u32,
    toplevel_configures: u32,
    keyboard_enters: u32,
    keyboard_leaves: u32,
    /// The key codes the client was delivered.
    keys: Vec<u32>,
    /// Each key edge the client was delivered: the code, and whether it was a press.
    key_edges: Vec<(u32, bool)>,
    /// Every keymap the seat sent, in arrival order.
    keymaps: Vec<String>,
    /// The rate and delay of the last `repeat_info` the seat sent a keyboard.
    repeat_info: Option<(i32, i32)>,
    /// The `wl_keyboard` this connection created, once the seat offered one.
    keyboard: Option<wl_keyboard::WlKeyboard>,
    /// The `wl_pointer` this connection created, once the seat offered one.
    pointer: Option<wl_pointer::WlPointer>,
    /// The preferred scale the server sent for a surface, in 1/120ths.
    preferred_scale: Option<u32>,
    // Pointer.
    pointer_enters: u32,
    pointer_leaves: u32,
    pointer_motions: u32,
    pointer_x: f64,
    pointer_y: f64,
    pointer_buttons: u32,
    /// Each button edge the client was delivered: the `evdev` code, and whether it was a press.
    pointer_button_edges: Vec<(u32, bool)>,
    /// The pointer frames received: one ends each batch of pointer events.
    pointer_frames: u32,
    /// The `wl_pointer.axis` events received, as an axis and its pixels.
    scrolls: Vec<(wl_pointer::Axis, f64)>,
    /// The `wl_pointer.axis_value120` events received, as an axis and its units.
    scroll_steps: Vec<(wl_pointer::Axis, i32)>,
    /// The motion vectors a relative pointer received.
    relative: Vec<(f64, f64)>,
    /// Whether the pointer frame being received carries a motion, and a relative motion.
    frame_moves: (bool, bool),
    /// The same two for each pointer frame received.
    framed_moves: Vec<(bool, bool)>,
    // Touch.
    /// The `wl_touch` this connection created, once the seat offered touch.
    touch: Option<wl_touch::WlTouch>,
    /// The downs received as an id and the surface position it landed at.
    touch_downs: Vec<(i32, f64, f64)>,
    /// The motions received as an id and the surface position it moved to.
    touch_motions: Vec<(i32, f64, f64)>,
    /// The ids of the touch points lifted.
    touch_ups: Vec<i32>,
    touch_cancels: u32,
    /// The touch frames received: one ends each batch of touch events.
    touch_frames: u32,
    // Pointer constraints.
    locked: u32,
    unlocked: u32,
    confined: u32,
    unconfined: u32,
    // Idle.
    idled: u32,
    resumed: u32,
    // Presentation.
    presented: Vec<(u32, u32, u32, u32)>,
    discarded_feedback: u32,
    // Shortcut inhibitors.
    inhibitor_actives: u32,
    inhibitor_inactives: u32,
    // Text input.
    text_enters: u32,
    text_leaves: u32,
    text_commits: Vec<String>,
    // Input method.
    ime_activates: u32,
    ime_dones: u32,
    // Session lock.
    lock_locked: u32,
}

/// A real Wayland client for one connection.
struct Client {
    /// The client owns its connection so the socket closes when the client is dropped.
    #[allow(dead_code)]
    connection: Connection,
    queue: EventQueue<App>,
    state: App,
    qh: QueueHandle<App>,
    globals: GlobalList,
    compositor: wl_compositor::WlCompositor,
    shm: wl_shm::WlShm,
    seat: wl_seat::WlSeat,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
}

/// The objects of one toplevel.
struct Window {
    surface: wl_surface::WlSurface,
    #[allow(dead_code)]
    xdg_surface: xdg_surface::XdgSurface,
    #[allow(dead_code)]
    toplevel: xdg_toplevel::XdgToplevel,
}

impl Client {
    /// Connects and binds the globals an ordinary application uses.
    fn connect(socket: &Path) -> Self {
        let stream = UnixStream::connect(socket).expect("the session is listening");
        let connection = Connection::from_socket(stream).expect("a client connection");
        let (globals, queue) = registry_queue_init::<App>(&connection).expect("the global list");
        let qh = queue.handle();
        let compositor: wl_compositor::WlCompositor = globals
            .bind(&qh, 1..=1, ())
            .expect("the session advertises wl_compositor");
        let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).expect("the session advertises wl_shm");
        // Version 8 or later, so the pointer sends `axis_value120`.
        let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=9, ()).expect("the session advertises wl_seat");
        Self {
            connection,
            queue,
            state: App::default(),
            qh,
            globals,
            compositor,
            shm,
            seat,
            wm_base: None,
        }
    }

    /// Connects with the toplevel plugin bound.
    fn app(socket: &Path) -> Self {
        let mut client = Self::connect(socket);
        client.wm_base = Some(
            client
                .globals
                .bind(&client.qh, 1..=1, ())
                .expect("the session advertises xdg_wm_base"),
        );
        client
    }

    fn roundtrip(&mut self) {
        self.queue.roundtrip(&mut self.state).expect("a round trip");
    }

    /// The pointer this connection bound when the seat offered it.
    ///
    /// A test must use this one rather than `get_pointer`: a second `wl_pointer` on the
    /// same connection receives the same events, so a count taken across both is double
    /// what the session sent.
    fn pointer(&mut self) -> wl_pointer::WlPointer {
        self.roundtrip();
        self.state.pointer.clone().expect("the seat offered a pointer")
    }

    /// Waits for the seat to offer touch, then checks that this connection bound a `wl_touch`.
    fn touch_device(&mut self) {
        self.roundtrip();
        assert!(self.state.touch.is_some(), "the seat offered no touch device");
    }

    /// Waits for `predicate` over the client's own state, with a round trip per try.
    fn wait_for(&mut self, predicate: impl Fn(&App) -> bool) -> &App {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            self.queue.roundtrip(&mut self.state).expect("a round trip");
            if predicate(&self.state) {
                return &self.state;
            }
            assert!(
                Instant::now() < deadline,
                "the client never received what the test waited for; state: {:#?}",
                self.state
            );
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// Round-trips until the server closes the connection with a protocol error, and returns the interface of the
    /// object the error is posted on and its code.
    fn protocol_error(&mut self) -> (String, u32) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            match self.queue.roundtrip(&mut self.state) {
                Ok(_) => {}
                Err(DispatchError::Backend(WaylandError::Protocol(error))) => {
                    return (error.object_interface.to_string(), error.code);
                }
                Err(other) => panic!("the round trip failed for another reason: {other}"),
            }
            assert!(Instant::now() < deadline, "the server never posted a protocol error");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Creates a toplevel and commits it once, which is what asks for a configure.
    fn create_window(&mut self, app_id: &str) -> Window {
        let wm_base = self.wm_base.as_ref().expect("an application client");
        let surface = self.compositor.create_surface(&self.qh, ());
        let xdg_surface = wm_base.get_xdg_surface(&surface, &self.qh, ());
        let toplevel = xdg_surface.get_toplevel(&self.qh, ());
        toplevel.set_app_id(app_id.to_owned());
        toplevel.set_title(app_id.to_owned());
        surface.commit();
        self.roundtrip();
        Window {
            surface,
            xdg_surface,
            toplevel,
        }
    }

    /// Attaches a shared-memory buffer and commits.
    fn attach_buffer(&mut self, surface: &wl_surface::WlSurface, width: i32, height: i32) {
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

    /// Creates a toplevel and maps it with a buffer.
    fn map_window(&mut self, app_id: &str) -> Window {
        let window = self.create_window(app_id);
        self.attach_buffer(&window.surface, 200, 150);
        window
    }
}

/// Every interface a test binds but does not read events from.
///
/// The generated `Dispatch` impls differ only in their event type, so one macro states the
/// rule once: an interface in this list is bound, answers nothing, and is forgotten.
macro_rules! ignored {
    ($($iface:ty),* $(,)?) => {$(
        impl Dispatch<$iface, ()> for App {
            fn event(
                _: &mut Self,
                _: &$iface,
                _: <$iface as Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }
    )*};
}

ignored!(
    wl_compositor::WlCompositor,
    wl_surface::WlSurface,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
    wl_output::WlOutput,
    xdg_toplevel::XdgToplevel,
    zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
    wl_region::WlRegion,
    zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1,
    zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
    zwp_text_input_manager_v3::ZwpTextInputManagerV3,
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2,
    wp_security_context_manager_v1::WpSecurityContextManagerV1,
    wp_security_context_v1::WpSecurityContextV1,
);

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
        state: &mut Self,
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
            // A seat sends `capabilities` again whenever its device set changes, and each
            // `get_keyboard`/`get_pointer` creates a new object: a client that binds on
            // every announcement ends up with two keyboards and reads every key twice.
            if capabilities.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
            if capabilities.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
            if capabilities.contains(wl_seat::Capability::Touch) && state.touch.is_none() {
                state.touch = Some(seat.get_touch(qh, ()));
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
            wl_keyboard::Event::Enter { .. } => state.keyboard_enters += 1,
            wl_keyboard::Event::Leave { .. } => state.keyboard_leaves += 1,
            wl_keyboard::Event::Key {
                key, state: key_state, ..
            } => {
                state.keys.push(key);
                state
                    .key_edges
                    .push((key, key_state == WEnum::Value(wl_keyboard::KeyState::Pressed)));
            }
            wl_keyboard::Event::Keymap { fd, size, .. } => {
                // The keymap arrives as a sealed file descriptor; reading it is the only
                // way to see what layout the seat installed. The descriptor shares its
                // file position with the writer's, so it has to be rewound before reading:
                // without that every read returns nothing.
                let mut text = String::new();
                let mut file = std::fs::File::from(fd);
                let mut buffer = vec![0; usize::try_from(size).unwrap_or(0)];
                if file.seek(std::io::SeekFrom::Start(0)).is_ok() && file.read_exact(&mut buffer).is_ok() {
                    text.push_str(&String::from_utf8_lossy(&buffer));
                }
                state.keymaps.push(text);
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => state.repeat_info = Some((rate, delay)),
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for App {
    fn event(
        state: &mut Self,
        _pen: &wl_pointer::WlPointer,
        event: <wl_pointer::WlPointer as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface_x, surface_y, ..
            } => {
                state.pointer_enters += 1;
                state.pointer_x = surface_x;
                state.pointer_y = surface_y;
            }
            wl_pointer::Event::Leave { .. } => state.pointer_leaves += 1,
            wl_pointer::Event::Motion {
                surface_x, surface_y, ..
            } => {
                state.pointer_motions += 1;
                state.frame_moves.0 = true;
                state.pointer_x = surface_x;
                state.pointer_y = surface_y;
            }
            wl_pointer::Event::Button {
                button, state: edge, ..
            } => {
                state.pointer_buttons += 1;
                state
                    .pointer_button_edges
                    .push((button, edge == WEnum::Value(wl_pointer::ButtonState::Pressed)));
            }
            wl_pointer::Event::Frame => {
                state.pointer_frames += 1;
                let moves = std::mem::take(&mut state.frame_moves);
                state.framed_moves.push(moves);
            }
            wl_pointer::Event::Axis {
                axis: WEnum::Value(axis),
                value,
                ..
            } => state.scrolls.push((axis, value)),
            wl_pointer::Event::AxisValue120 {
                axis: WEnum::Value(axis),
                value120,
            } => state.scroll_steps.push((axis, value120)),
            _ => {}
        }
    }
}

impl Dispatch<wl_touch::WlTouch, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_touch::WlTouch,
        event: <wl_touch::WlTouch as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_touch::Event::Down { id, x, y, .. } => state.touch_downs.push((id, x, y)),
            wl_touch::Event::Motion { id, x, y, .. } => state.touch_motions.push((id, x, y)),
            wl_touch::Event::Up { id, .. } => state.touch_ups.push(id),
            wl_touch::Event::Cancel => state.touch_cancels += 1,
            wl_touch::Event::Frame => state.touch_frames += 1,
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
            wm_base.pong(serial);
            state.configures = state.configures.max(1);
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
            state.toplevel_configures += 1;
            xdg_surface.ack_configure(serial);
        }
    }
}

impl Dispatch<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
        _: <wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &wp_fractional_scale_v1::WpFractionalScaleV1,
        event: <wp_fractional_scale_v1::WpFractionalScaleV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            state.preferred_scale = Some(scale);
        }
    }
}

impl Dispatch<zwp_relative_pointer_v1::ZwpRelativePointerV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &zwp_relative_pointer_v1::ZwpRelativePointerV1,
        event: <zwp_relative_pointer_v1::ZwpRelativePointerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion { dx, dy, .. } = event {
            state.relative.push((dx, dy));
            state.frame_moves.1 = true;
        }
    }
}

impl Dispatch<zwp_pointer_constraints_v1::ZwpPointerConstraintsV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &zwp_pointer_constraints_v1::ZwpPointerConstraintsV1,
        _: <zwp_pointer_constraints_v1::ZwpPointerConstraintsV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwp_locked_pointer_v1::ZwpLockedPointerV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &zwp_locked_pointer_v1::ZwpLockedPointerV1,
        event: <zwp_locked_pointer_v1::ZwpLockedPointerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_locked_pointer_v1::Event::Locked => state.locked += 1,
            zwp_locked_pointer_v1::Event::Unlocked => state.unlocked += 1,
            _ => {}
        }
    }
}

impl Dispatch<zwp_confined_pointer_v1::ZwpConfinedPointerV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &zwp_confined_pointer_v1::ZwpConfinedPointerV1,
        event: <zwp_confined_pointer_v1::ZwpConfinedPointerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_confined_pointer_v1::Event::Confined => state.confined += 1,
            zwp_confined_pointer_v1::Event::Unconfined => state.unconfined += 1,
            _ => {}
        }
    }
}

impl Dispatch<ext_idle_notifier_v1::ExtIdleNotifierV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &ext_idle_notifier_v1::ExtIdleNotifierV1,
        _: <ext_idle_notifier_v1::ExtIdleNotifierV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_idle_notification_v1::ExtIdleNotificationV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &ext_idle_notification_v1::ExtIdleNotificationV1,
        event: <ext_idle_notification_v1::ExtIdleNotificationV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Idled => state.idled += 1,
            ext_idle_notification_v1::Event::Resumed => state.resumed += 1,
            _ => {}
        }
    }
}

impl Dispatch<wp_presentation::WpPresentation, ()> for App {
    fn event(
        _: &mut Self,
        _: &wp_presentation::WpPresentation,
        _: <wp_presentation::WpPresentation as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wp_presentation_feedback::WpPresentationFeedback, ()> for App {
    fn event(
        state: &mut Self,
        _: &wp_presentation_feedback::WpPresentationFeedback,
        event: <wp_presentation_feedback::WpPresentationFeedback as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wp_presentation_feedback::Event::Presented {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
                refresh,
                ..
            } => state.presented.push((tv_sec_hi, tv_sec_lo, tv_nsec, refresh)),
            wp_presentation_feedback::Event::Discarded => state.discarded_feedback += 1,
            _ => {}
        }
    }
}

impl Dispatch<zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1,
        _: <zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1,
        event: <zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Active => state.inhibitor_actives += 1,
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Inactive => state.inhibitor_inactives += 1,
            _ => {}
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
            zwp_text_input_v3::Event::Enter { .. } => state.text_enters += 1,
            zwp_text_input_v3::Event::Leave { .. } => state.text_leaves += 1,
            zwp_text_input_v3::Event::CommitString { text: Some(text) } => state.text_commits.push(text),
            _ => {}
        }
    }
}

impl Dispatch<zwp_input_method_v2::ZwpInputMethodV2, ()> for App {
    fn event(
        state: &mut Self,
        _: &zwp_input_method_v2::ZwpInputMethodV2,
        event: <zwp_input_method_v2::ZwpInputMethodV2 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_input_method_v2::Event::Activate => state.ime_activates += 1,
            zwp_input_method_v2::Event::Done => state.ime_dones += 1,
            _ => {}
        }
    }
}

impl Dispatch<ext_session_lock_manager_v1::ExtSessionLockManagerV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &ext_session_lock_manager_v1::ExtSessionLockManagerV1,
        _: <ext_session_lock_manager_v1::ExtSessionLockManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_session_lock_v1::ExtSessionLockV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &ext_session_lock_v1::ExtSessionLockV1,
        event: <ext_session_lock_v1::ExtSessionLockV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_v1::Event::Locked = event {
            state.lock_locked += 1;
        }
    }
}

// App's fields the tests above read are written by the impls above; the compiler needs the
// struct to name them all.
impl App {
    /// The last keymap the seat sent, if any.
    fn last_keymap(&self) -> Option<&str> {
        self.keymaps.last().map(String::as_str)
    }
}

#[test]
fn a_surface_is_told_the_scale_of_its_output() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let manager: wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1 = client
            .globals
            .bind(&client.qh, 1..=1, ())
            .expect("the session advertises wp_fractional_scale_manager_v1");
        let surface = client.compositor.create_surface(&client.qh, ());
        let _scale = manager.get_fractional_scale(&surface, &client.qh, ());
        surface.commit();
        let state = client.wait_for(|state| state.preferred_scale.is_some());
        // The preferred scale is in 1/120ths, and the one output draws at scale 1.
        assert_eq!(
            state.preferred_scale,
            Some(120),
            "the surface was told the scale of the output it is on"
        );
    });
}

#[test]
fn a_second_fractional_scale_object_is_an_error_on_the_manager() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let manager: wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1 = client
            .globals
            .bind(&client.qh, 1..=1, ())
            .expect("the session advertises wp_fractional_scale_manager_v1");
        let surface = client.compositor.create_surface(&client.qh, ());
        let _first = manager.get_fractional_scale(&surface, &client.qh, ());
        let _second = manager.get_fractional_scale(&surface, &client.qh, ());
        let (interface, code) = client.protocol_error();
        assert_eq!(
            interface, "wp_fractional_scale_manager_v1",
            "the error belongs to the manager, not to the surface"
        );
        assert_eq!(
            code,
            wp_fractional_scale_manager_v1::Error::FractionalScaleExists as u32
        );
    });
}

#[test]
fn a_surface_may_have_a_fractional_scale_object_again_once_the_first_is_gone() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let manager: wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1 = client
            .globals
            .bind(&client.qh, 1..=1, ())
            .expect("the session advertises wp_fractional_scale_manager_v1");
        let surface = client.compositor.create_surface(&client.qh, ());
        let first = manager.get_fractional_scale(&surface, &client.qh, ());
        client.wait_for(|state| state.preferred_scale.is_some());
        first.destroy();
        client.state.preferred_scale = None;
        let _second = manager.get_fractional_scale(&surface, &client.qh, ());
        // The new object is told the scale like the first was, and the connection is still open: a refusal would
        // have closed it.
        let state = client.wait_for(|state| state.preferred_scale.is_some());
        assert_eq!(state.preferred_scale, Some(120));
    });
}

#[test]
fn a_locked_pointer_reports_motion_as_relative_events() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let window = client.map_window("org.gnoblin.Locked");
        let geometry = session.focused_window();

        let constraints: zwp_pointer_constraints_v1::ZwpPointerConstraintsV1 = client
            .globals
            .bind(&client.qh, 1..=1, ())
            .expect("the session advertises zwp_pointer_constraints_v1");
        let relatives: zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1 = client
            .globals
            .bind(&client.qh, 1..=1, ())
            .expect("the session advertises zwp_relative_pointer_manager_v1");
        let pointer = client.pointer();
        let _relative = relatives.get_relative_pointer(&pointer, &client.qh, ());

        // The pointer has to be over the surface before a lock may be activated, which is
        // the same rule the compositor applies.
        let inside = centre(geometry);
        session.move_pointer(inside);
        client.wait_for(|state| state.pointer_enters == 1);

        let _lock = constraints.lock_pointer(
            &window.surface,
            &pointer,
            None,
            zwp_pointer_constraints_v1::Lifetime::Persistent,
            &client.qh,
            (),
        );
        client.wait_for(|state| state.locked == 1);

        // Under the lock the pointer does not move; the movement arrives as a vector.
        let moved = Point::new(inside.x + 20, inside.y + 10);
        client.state.pointer_motions = 0;
        client.state.relative.clear();
        session.move_pointer(moved);
        let state = client.wait_for(|state| !state.relative.is_empty());
        assert_eq!(state.pointer_motions, 0, "a locked pointer does not move");
        let (dx, dy) = state.relative[0];
        assert_eq!((dx, dy), (20.0, 10.0), "the movement arrived as a relative vector");
    });
}

#[test]
fn a_pointer_lock_is_released_when_focus_moves() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let window = client.map_window("org.gnoblin.Released");
        let geometry = session.focused_window();

        let constraints: zwp_pointer_constraints_v1::ZwpPointerConstraintsV1 = client
            .globals
            .bind(&client.qh, 1..=1, ())
            .expect("the session advertises zwp_pointer_constraints_v1");
        let pointer = client.pointer();
        session.move_pointer(centre(geometry));
        client.wait_for(|state| state.pointer_enters == 1);
        // A oneshot lock is the lifetime that proves the release: a persistent one comes
        // back when the pointer re-enters, which is what the protocol asks for and would
        // make "the pointer moves again" unobservable.
        let _lock = constraints.lock_pointer(
            &window.surface,
            &pointer,
            None,
            zwp_pointer_constraints_v1::Lifetime::Oneshot,
            &client.qh,
            (),
        );
        client.wait_for(|state| state.locked == 1);

        // The pointer leaving the surface is a focus change: the constraint must not
        // survive it, or the pointer would stay frozen in a window nobody points at.
        session.pointer_leave();
        client.wait_for(|state| state.unlocked == 1);

        // And the pointer moves again afterwards. The first move into the surface is the
        // `enter` that carries the new position — the protocol sends no motion with it —
        // so a second move inside the same surface is what proves motion is delivered.
        let again = Point::new(geometry.x + 20, geometry.y + 20);
        session.move_pointer(again);
        client.wait_for(|state| state.pointer_enters == 2);
        assert_eq!(client.state.locked, 1, "a released oneshot lock does not come back");
        client.state.pointer_motions = 0;
        let moved = Point::new(again.x + 5, again.y + 5);
        session.move_pointer(moved);
        let state = client.wait_for(|state| state.pointer_motions >= 1);
        assert!(
            (state.pointer_x, state.pointer_y) == (f64::from(moved.x - geometry.x), f64::from(moved.y - geometry.y)),
            "the pointer moved by the second motion, not by the enter"
        );
    });
}

/// A client with a mapped window, the seat's pointer and the constraint manager.
struct Pointed {
    client: Client,
    window: Window,
    constraints: zwp_pointer_constraints_v1::ZwpPointerConstraintsV1,
    pointer: wl_pointer::WlPointer,
    geometry: gnoblin_types::Rect,
}

impl Pointed {
    fn map(session: &Handle, app_id: &str) -> Self {
        let mut client = Client::app(session.socket());
        let window = client.map_window(app_id);
        let geometry = session.focused_window();
        let constraints = client
            .globals
            .bind(&client.qh, 1..=1, ())
            .expect("the session advertises zwp_pointer_constraints_v1");
        let pointer = client.pointer();
        Self {
            client,
            window,
            constraints,
            pointer,
            geometry,
        }
    }

    /// A point in the window's surface, as the window's frame origin offset by `(x, y)`.
    fn at(&self, x: i32, y: i32) -> Point {
        Point::new(self.geometry.x + x, self.geometry.y + y)
    }

    /// Runs `motion`, waits for the pointer's next motion event and answers where the client says the pointer is.
    fn pointer_after(&mut self, motion: impl FnOnce()) -> (f64, f64) {
        self.client.state.pointer_motions = 0;
        motion();
        let state = self.client.wait_for(|state| state.pointer_motions >= 1);
        (state.pointer_x, state.pointer_y)
    }
}

/// A mouse reports a delta, and that is the path every real pointer takes: a lock holds it and the motion is the
/// vector a relative pointer reports; once the lock is gone the same delta moves the pointer and still reports.
#[test]
fn a_locked_pointer_reports_a_mouse_as_relative_motion() {
    let session = Session::start();
    session.run(|session| {
        let mut held = Pointed::map(session, "org.gnoblin.MouseLocked");
        let relatives: zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1 = held
            .client
            .globals
            .bind(&held.client.qh, 1..=1, ())
            .expect("the session advertises zwp_relative_pointer_manager_v1");
        let _relative = relatives.get_relative_pointer(&held.pointer, &held.client.qh, ());
        session.move_pointer(held.at(100, 75));
        held.client.wait_for(|state| state.pointer_enters == 1);
        let lock = held.constraints.lock_pointer(
            &held.window.surface,
            &held.pointer,
            None,
            zwp_pointer_constraints_v1::Lifetime::Persistent,
            &held.client.qh,
            (),
        );
        held.client.wait_for(|state| state.locked == 1);

        held.client.state.pointer_motions = 0;
        held.client.state.relative.clear();
        session.move_pointer_by(20, 10);
        let state = held.client.wait_for(|state| !state.relative.is_empty());
        assert_eq!(state.pointer_motions, 0, "a locked pointer does not move");
        assert_eq!(
            state.relative,
            vec![(20.0, 10.0)],
            "the mouse's motion arrived as a vector"
        );

        lock.destroy();
        held.client.roundtrip();
        held.client.state.relative.clear();
        session.move_pointer_by(5, 5);
        let state = held
            .client
            .wait_for(|state| state.pointer_motions >= 1 && !state.relative.is_empty());
        assert_eq!(
            state.relative,
            vec![(5.0, 5.0)],
            "an unlocked mouse reports its vector as well"
        );
        assert_eq!(
            (state.pointer_x, state.pointer_y),
            (105.0, 80.0),
            "and moves the pointer by it"
        );
    });
}

/// A pointer that is not locked sends each move's vector in the frame that carries its position. The failure this prevents:
/// the vector went out in a frame of its own after the position's, and Xwayland, which moves its pointer by a vector that
/// comes without a position, moved the X11 pointer a second time, so an X11 client saw its presses at points the pointer
/// never was (a click at (1000, 600) after a move of (700, 200) was also a press at (1700, 800)).
#[test]
fn an_unlocked_pointer_sends_each_vector_in_the_frame_of_its_position() {
    let session = Session::start();
    session.run(|session| {
        let mut held = Pointed::map(session, "org.gnoblin.Vectors");
        let relatives: zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1 = held
            .client
            .globals
            .bind(&held.client.qh, 1..=1, ())
            .expect("the session advertises zwp_relative_pointer_manager_v1");
        let _relative = relatives.get_relative_pointer(&held.pointer, &held.client.qh, ());
        session.move_pointer(held.at(100, 75));
        held.client.wait_for(|state| state.pointer_enters == 1);
        held.client.roundtrip();
        held.client.state.relative.clear();
        held.client.state.framed_moves.clear();

        // A device that states a place (a tablet, a virtual pointer), then one that states a distance (a mouse).
        session.move_pointer(held.at(120, 85));
        session.move_pointer_by(5, 5);
        let state = held.client.wait_for(|state| {
            state.relative.len() == 2 && state.framed_moves.iter().filter(|moves| moves.1).count() == 2
        });
        assert_eq!(state.relative, vec![(20.0, 10.0), (5.0, 5.0)]);
        let moves: Vec<(bool, bool)> = state
            .framed_moves
            .iter()
            .copied()
            .filter(|moves| moves.0 || moves.1)
            .collect();
        assert_eq!(
            moves,
            vec![(true, true), (true, true)],
            "each frame that moves the pointer carries the position and the vector together"
        );
    });
}

/// A confinement with no region is the whole surface. The last pixel the pointer can stand on is the one before the
/// surface's right and bottom edge, which is outside the surface, and the surface that holds the pointer is the one
/// whose bounds apply even though nothing lies where the motion would have landed.
#[test]
fn a_confined_pointer_stays_inside_its_surface() {
    let session = Session::start();
    session.run(|session| {
        let mut held = Pointed::map(session, "org.gnoblin.Confined");
        session.move_pointer(held.at(100, 75));
        held.client.wait_for(|state| state.pointer_enters == 1);
        let _confinement = held.constraints.confine_pointer(
            &held.window.surface,
            &held.pointer,
            None,
            zwp_pointer_constraints_v1::Lifetime::Oneshot,
            &held.client.qh,
            (),
        );
        held.client.wait_for(|state| state.confined == 1);

        // `map_window` draws a surface of 200 by 150.
        assert_eq!(
            held.pointer_after(|| session.move_pointer_by(1000, 1000)),
            (199.0, 149.0)
        );
        assert_eq!(held.pointer_after(|| session.move_pointer_by(-1000, -1000)), (0.0, 0.0));
        // A device that states positions is held the same way.
        let far = held.at(5000, -5000);
        assert_eq!(held.pointer_after(|| session.move_pointer(far)), (199.0, 0.0));
        assert_eq!(
            held.client.state.unconfined, 0,
            "the pointer never left, so nothing ended the confinement"
        );
    });
}

/// A confinement waits until the pointer is inside its region, holds it inside the region's bounds, and a surface
/// that is only partly the region is held to the part.
#[test]
fn a_confined_pointer_stays_inside_its_region() {
    let session = Session::start();
    session.run(|session| {
        let mut held = Pointed::map(session, "org.gnoblin.ConfinedRegion");
        session.move_pointer(held.at(10, 10));
        held.client.wait_for(|state| state.pointer_enters == 1);
        let region = held.client.compositor.create_region(&held.client.qh, ());
        region.add(50, 40, 100, 60);
        let _confinement = held.constraints.confine_pointer(
            &held.window.surface,
            &held.pointer,
            Some(&region),
            zwp_pointer_constraints_v1::Lifetime::Persistent,
            &held.client.qh,
            (),
        );
        held.client.roundtrip();
        assert_eq!(
            held.client.state.confined, 0,
            "a pointer outside the region is not confined: the protocol promises it is inside when it is"
        );

        session.move_pointer(held.at(100, 75));
        held.client.wait_for(|state| state.confined == 1);

        assert_eq!(
            held.pointer_after(|| session.move_pointer_by(1000, 1000)),
            (149.0, 99.0)
        );
        assert_eq!(
            held.pointer_after(|| session.move_pointer_by(-1000, -1000)),
            (50.0, 40.0)
        );
    });
}

/// A lock that started when the pointer merely passed over a window would freeze it for a user who types into another
/// one, so a constraint waits for its window to have the keyboard, ends when another window takes it and starts again
/// when its window is chosen again.
// Windows cascade from (32, 32) under the stock window manager; `NullWm` puts them at the origin.
#[test]
fn a_pointer_constraint_waits_until_its_window_has_the_keyboard() {
    let session = Session::start();
    session.run(|session| {
        let mut first = Client::app(session.socket());
        let _first_window = first.map_window("org.gnoblin.ConstraintFirst");
        session.focused_window();
        let mut second = Client::app(session.socket());
        let second_window = second.map_window("org.gnoblin.ConstraintSecond");
        let [(_, _), (_, second_at)] =
            touch_spots(session, "org.gnoblin.ConstraintFirst", "org.gnoblin.ConstraintSecond");
        let constraints: zwp_pointer_constraints_v1::ZwpPointerConstraintsV1 = second
            .globals
            .bind(&second.qh, 1..=1, ())
            .expect("the session advertises zwp_pointer_constraints_v1");
        let pointer = second.pointer();

        // The pointer is over the second window and the keyboard is the first's.
        session.move_pointer(second_at);
        second.wait_for(|state| state.pointer_enters == 1);
        let _lock = constraints.lock_pointer(
            &second_window.surface,
            &pointer,
            None,
            zwp_pointer_constraints_v1::Lifetime::Persistent,
            &second.qh,
            (),
        );
        second.roundtrip();
        assert_eq!(
            second.state.locked, 0,
            "a lock waits while its window does not have the keyboard"
        );

        // Choosing the window starts it.
        session.click(second_at);
        second.wait_for(|state| state.locked == 1);

        // Another window taking the keyboard ends it, with the pointer where it was; the lock is persistent, so it
        // is the same lock that starts again when its window is chosen again.
        let observation = session.snapshot();
        let id_of = |app_id: &str| {
            observation
                .windows()
                .find(|window| window.app_id == app_id)
                .expect("the window")
                .id
        };
        assert_eq!(session.control.focus(id_of("org.gnoblin.ConstraintFirst")), Some(true));
        second.wait_for(|state| state.unlocked == 1);
        assert_eq!(session.control.focus(id_of("org.gnoblin.ConstraintSecond")), Some(true));
        second.wait_for(|state| state.locked == 2);
    });
}

#[test]
fn a_scroll_over_a_window_reaches_the_pointer_in_pixels_and_steps() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Scrolled");
        let geometry = session.focused_window();
        session.move_pointer(centre(geometry));
        // The enter is a group of its own and closes with its frame, so the scroll's frames are counted from there.
        let before = client.wait_for(|state| state.pointer_enters == 1).pointer_frames;

        // One wheel notch is 120 units: 15 logical pixels, with the step count alongside.
        session.scroll(0, 120);
        let state = client.wait_for(|state| state.pointer_frames == before + 1);
        assert_eq!(state.scrolls, vec![(wl_pointer::Axis::VerticalScroll, 15.0)]);
        assert_eq!(state.scroll_steps, vec![(wl_pointer::Axis::VerticalScroll, 120)]);

        // Two notches on the horizontal axis: 30 pixels, and 240 units.
        session.scroll(-240, 0);
        let state = client.wait_for(|state| state.pointer_frames == before + 2);
        assert_eq!(state.scrolls[1], (wl_pointer::Axis::HorizontalScroll, -30.0));
        assert_eq!(state.scroll_steps[1], (wl_pointer::Axis::HorizontalScroll, -240));
    });
}

#[test]
fn a_scroll_that_moved_nothing_is_not_sent() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Still");
        let geometry = session.focused_window();
        let at = centre(geometry);
        session.move_pointer(at);
        client.wait_for(|state| state.pointer_enters == 1);

        session.scroll(0, 0);
        session.scroll(0, 120);
        // A motion is ordered after every event before it, so once it arrives the scrolls are in.
        session.move_pointer(Point::new(at.x + 1, at.y));
        let state = client.wait_for(|state| state.pointer_motions >= 1);
        assert_eq!(
            state.scrolls.len(),
            1,
            "only the notch reached the client: {:?}",
            state.scrolls
        );
        assert_eq!(state.scroll_steps, vec![(wl_pointer::Axis::VerticalScroll, 120)]);
    });
}

#[test]
fn a_scroll_with_the_pointer_over_no_window_reaches_nobody() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Unhovered");
        let geometry = session.focused_window();
        let at = centre(geometry);
        session.move_pointer(at);
        client.wait_for(|state| state.pointer_enters == 1);

        // Leaving every surface clears the pointer's focus, so nothing is under the scroll.
        session.pointer_leave();
        session.scroll(0, 120);
        // Coming back sends a new enter, ordered after the scroll.
        session.move_pointer(at);
        let state = client.wait_for(|state| state.pointer_enters == 2);
        assert!(state.scrolls.is_empty(), "no window was under the scroll");
        assert!(state.scroll_steps.is_empty(), "no window was under the scroll");
    });
}

#[test]
fn a_touch_on_a_window_reaches_it_at_window_local_coordinates() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Touched");
        let geometry = session.focused_window();
        let at = centre(geometry);
        client.touch_device();

        session.touch(0, at, TouchPhase::Down);
        let state = client.wait_for(|state| state.touch_frames == 1);
        assert_eq!(
            state.touch_downs,
            vec![(0, f64::from(at.x - geometry.x), f64::from(at.y - geometry.y))]
        );

        session.touch(0, at, TouchPhase::Up);
        let state = client.wait_for(|state| state.touch_frames == 2);
        assert_eq!(state.touch_ups, vec![0]);
    });
}

#[test]
fn a_touch_that_moves_off_the_window_stays_with_it() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Dragged");
        let geometry = session.focused_window();
        let at = centre(geometry);
        client.touch_device();

        session.touch(0, at, TouchPhase::Down);
        client.wait_for(|state| state.touch_frames == 1);

        // The finger is past the right edge, but a touch belongs to the surface it went down on.
        let away = Point::new(geometry.x + geometry.width as i32 + 40, at.y);
        session.touch(0, away, TouchPhase::Motion);
        let state = client.wait_for(|state| state.touch_frames == 2);
        assert_eq!(
            state.touch_motions,
            vec![(0, f64::from(away.x - geometry.x), f64::from(away.y - geometry.y))]
        );
    });
}

#[test]
fn a_touch_over_no_window_reaches_nobody() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Untouched");
        let geometry = session.focused_window();
        client.touch_device();

        // Slot 0 lands on nothing, so only slot 1, which lands on the window, reaches the client.
        session.touch(0, Point::new(-5000, -5000), TouchPhase::Down);
        session.touch(1, centre(geometry), TouchPhase::Down);
        let state = client.wait_for(|state| state.touch_frames == 1);
        let ids: Vec<i32> = state.touch_downs.iter().map(|down| down.0).collect();
        assert_eq!(ids, vec![1]);
    });
}

#[test]
fn a_touch_up_for_a_point_that_never_went_down_is_not_sent() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Lifted");
        let geometry = session.focused_window();
        let at = centre(geometry);
        client.touch_device();

        session.touch(7, at, TouchPhase::Up);
        session.touch(0, at, TouchPhase::Down);
        let state = client.wait_for(|state| state.touch_frames == 1);
        assert!(
            state.touch_ups.is_empty(),
            "no point of slot 7 was down: {:?}",
            state.touch_ups
        );
        assert_eq!(state.touch_downs.len(), 1);
    });
}

#[test]
fn a_cancelled_touch_ends_its_point_without_an_up() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Cancelled");
        let geometry = session.focused_window();
        let at = centre(geometry);
        client.touch_device();

        session.touch(0, at, TouchPhase::Down);
        client.wait_for(|state| state.touch_frames == 1);

        session.touch(0, at, TouchPhase::Cancel);
        // wl_touch.cancel is not part of a frame, so the client sees no frame after it.
        let state = client.wait_for(|state| state.touch_cancels == 1);
        assert_eq!(state.touch_cancels, 1);
        assert!(
            state.touch_ups.is_empty(),
            "a cancel is not an up: {:?}",
            state.touch_ups
        );
    });
}

/// wl_touch.cancel is "sent if the compositor decides the touch stream is a global gesture" and ends every point of
/// the client; wl_touch.up says "the touch point has disappeared". A window that is destroyed under a finger is the
/// second: the point ends with an up, closed by a frame, and nothing is cancelled.
#[test]
fn a_touch_point_on_a_destroyed_window_ends_with_an_up() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let window = client.map_window("org.gnoblin.Destroyed");
        let at = centre(session.focused_window());
        client.touch_device();

        session.touch(0, at, TouchPhase::Down);
        client.wait_for(|state| state.touch_frames == 1);

        window.toplevel.destroy();
        window.xdg_surface.destroy();
        window.surface.destroy();
        let state = client.wait_for(|state| !state.touch_ups.is_empty());
        assert_eq!(state.touch_ups, vec![0], "the destroyed window's point lifted");
        assert_eq!(state.touch_cancels, 0, "a destroyed window is not a cancelled gesture");
        assert_eq!(state.touch_frames, 2, "the up is closed by a frame");
    });
}

/// Where two overlapping windows can each be touched alone: the surface origin and a point only that window covers,
/// for the windows `first` and `second` name. The point is kept clear of the other window's edge, where a hit test
/// could go either way.
fn touch_spots(session: &Handle, first: &str, second: &str) -> [(Point, Point); 2] {
    let observation = session.wait_for(|observation| observation.windows().count() == 2);
    let frame_of = |app_id: &str| {
        drawn_buffer(
            observation
                .windows()
                .find(|window| window.app_id == app_id)
                .expect("the window")
                .geometry,
        )
    };
    let margin =
        |rect: gnoblin_types::Rect| gnoblin_types::Rect::new(rect.x - 8, rect.y - 8, rect.width + 16, rect.height + 16);
    let (first, second) = (frame_of(first), frame_of(second));
    [
        (Point::new(first.x, first.y), point_only_in(first, &[margin(second)])),
        (Point::new(second.x, second.y), point_only_in(second, &[margin(first)])),
    ]
}

/// The down or motion a client is expected to receive for touch id `id` at `at`, on a surface whose origin is `origin`.
fn report(id: i32, origin: Point, at: Point) -> (i32, f64, f64) {
    (id, f64::from(at.x - origin.x), f64::from(at.y - origin.y))
}

/// Two clients, each with one window that has a touch device, and a point that only its own window covers. The
/// second window is mapped last, so it is topmost and overlaps the first.
struct TouchPair {
    first: Client,
    first_window: Window,
    first_at: Point,
    first_origin: Point,
    second: Client,
    /// Held so the window stays mapped; no test acts on it.
    _second_window: Window,
    second_at: Point,
    second_origin: Point,
}

impl TouchPair {
    fn map(session: &Handle) -> Self {
        let mut first = Client::app(session.socket());
        let first_window = first.map_window("org.gnoblin.TouchFirst");
        session.focused_window();
        let mut second = Client::app(session.socket());
        let second_window = second.map_window("org.gnoblin.TouchSecond");
        let [(first_origin, first_at), (second_origin, second_at)] =
            touch_spots(session, "org.gnoblin.TouchFirst", "org.gnoblin.TouchSecond");
        first.touch_device();
        second.touch_device();
        Self {
            first,
            first_window,
            first_at,
            first_origin,
            second,
            _second_window: second_window,
            second_at,
            second_origin,
        }
    }
}

/// Two clients touch their own windows at the same time: each gets the down, motion, up and frame of its own point
/// and nothing of the other's, with the slot as the id, and a frame that closes only its own batch.
// Windows cascade from (32, 32) under the stock window manager; `NullWm` puts them at the origin.
#[test]
fn two_clients_touching_at_once_each_get_only_their_own_point() {
    let session = Session::start();
    session.run(|session| {
        let mut pair = TouchPair::map(session);

        session.touch(0, pair.first_at, TouchPhase::Down);
        session.touch(1, pair.second_at, TouchPhase::Down);
        let first = pair.first.wait_for(|state| state.touch_frames == 1);
        assert_eq!(
            first.touch_downs,
            vec![report(0, pair.first_origin, pair.first_at)],
            "the first client got its own down and not the second's"
        );
        let second = pair.second.wait_for(|state| state.touch_frames == 1);
        assert_eq!(
            second.touch_downs,
            vec![report(1, pair.second_origin, pair.second_at)],
            "the second client got its own down and not the first's"
        );

        // The second finger moves: only the second client hears of it.
        let moved = Point::new(pair.second_at.x + 4, pair.second_at.y + 4);
        session.touch(1, moved, TouchPhase::Motion);
        let second = pair.second.wait_for(|state| state.touch_frames == 2);
        assert_eq!(second.touch_motions, vec![report(1, pair.second_origin, moved)]);

        // The first finger lifts: only the first client hears of it.
        session.touch(0, pair.first_at, TouchPhase::Up);
        let first = pair.first.wait_for(|state| state.touch_frames == 2);
        assert_eq!(first.touch_ups, vec![0]);
        assert!(
            first.touch_motions.is_empty(),
            "the second client's motion did not reach the first"
        );

        session.touch(1, moved, TouchPhase::Up);
        let second = pair.second.wait_for(|state| state.touch_frames == 3);
        assert_eq!(second.touch_ups, vec![1]);

        // Round trips on both settle anything a wrong route would still have sent.
        pair.first.roundtrip();
        pair.second.roundtrip();
        assert_eq!(
            pair.first.state.touch_frames, 2,
            "the first client's frames are its own batches only"
        );
        assert_eq!(
            pair.second.state.touch_frames, 3,
            "the second client's frames are its own batches only"
        );
        assert_eq!(pair.first.state.touch_downs.len(), 1);
        assert_eq!(pair.second.state.touch_downs.len(), 1);
        assert_eq!(pair.first.state.touch_cancels + pair.second.state.touch_cancels, 0);
    });
}

/// A window destroyed under a finger ends that finger alone: its client gets the up and a frame, the other client's
/// point stays down and ends normally.
// Windows cascade from (32, 32) under the stock window manager; `NullWm` puts them at the origin.
#[test]
fn destroying_one_clients_window_ends_only_its_point() {
    let session = Session::start();
    session.run(|session| {
        let mut pair = TouchPair::map(session);
        session.touch(0, pair.first_at, TouchPhase::Down);
        session.touch(1, pair.second_at, TouchPhase::Down);
        pair.first.wait_for(|state| state.touch_frames == 1);
        pair.second.wait_for(|state| state.touch_frames == 1);

        pair.first_window.toplevel.destroy();
        pair.first_window.xdg_surface.destroy();
        pair.first_window.surface.destroy();
        let first = pair.first.wait_for(|state| !state.touch_ups.is_empty());
        assert_eq!(first.touch_ups, vec![0], "the destroyed window's point lifted");
        assert_eq!(first.touch_cancels, 0);
        assert_eq!(first.touch_frames, 2, "the up is closed by a frame");

        // The second client heard nothing of it, and its point goes on.
        pair.second.roundtrip();
        assert!(
            pair.second.state.touch_ups.is_empty(),
            "the second client's point is still down"
        );
        assert_eq!(pair.second.state.touch_cancels, 0);
        assert_eq!(pair.second.state.touch_frames, 1);

        let moved = Point::new(pair.second_at.x + 4, pair.second_at.y + 4);
        session.touch(1, moved, TouchPhase::Motion);
        let second = pair.second.wait_for(|state| state.touch_frames == 2);
        assert_eq!(second.touch_motions.len(), 1, "the surviving point still moves");
        session.touch(1, moved, TouchPhase::Up);
        let second = pair.second.wait_for(|state| state.touch_frames == 3);
        assert_eq!(second.touch_ups, vec![1], "the surviving point ends with its own up");

        pair.first.roundtrip();
        assert_eq!(
            pair.first.state.touch_frames, 2,
            "the first client heard nothing after its point ended"
        );
        assert_eq!(pair.first.state.touch_motions.len(), 0);
    });
}

/// A client that disconnects with a finger down on its window takes only its own point with it.
// Windows cascade from (32, 32) under the stock window manager; `NullWm` puts them at the origin.
#[test]
fn one_client_disconnecting_does_not_disturb_anothers_touch() {
    let session = Session::start();
    session.run(|session| {
        let mut pair = TouchPair::map(session);
        session.touch(0, pair.first_at, TouchPhase::Down);
        session.touch(1, pair.second_at, TouchPhase::Down);
        pair.first.wait_for(|state| state.touch_frames == 1);
        pair.second.wait_for(|state| state.touch_frames == 1);

        let TouchPair {
            first,
            first_window,
            second_at,
            second_origin,
            mut second,
            ..
        } = pair;
        drop(first_window);
        drop(first);
        session.wait_for(|observation| observation.windows().count() == 1);

        second.roundtrip();
        assert!(
            second.state.touch_ups.is_empty(),
            "the second client's point is still down"
        );
        assert_eq!(second.state.touch_cancels, 0);
        assert_eq!(second.state.touch_frames, 1);

        let moved = Point::new(second_at.x + 4, second_at.y + 4);
        session.touch(1, moved, TouchPhase::Motion);
        let state = second.wait_for(|state| state.touch_frames == 2);
        assert_eq!(state.touch_motions, vec![report(1, second_origin, moved)]);
        session.touch(1, moved, TouchPhase::Up);
        let state = second.wait_for(|state| state.touch_frames == 3);
        assert_eq!(state.touch_ups, vec![1]);

        // The lift of the vanished client's slot is a no-op: a late up for it reaches nobody.
        session.touch(0, Point::new(0, 0), TouchPhase::Up);
        second.roundtrip();
        assert_eq!(second.state.touch_frames, 3);
    });
}

/// The same holds for two windows of one client: a second finger on the second window reports the position on that
/// window, not on the window the first finger went down on.
// Windows cascade from (32, 32) under the stock window manager; `NullWm` puts them at the origin.
#[test]
fn two_windows_of_one_client_each_get_the_point_on_them() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let _first = client.map_window("org.gnoblin.SameFirst");
        session.focused_window();
        let _second = client.map_window("org.gnoblin.SameSecond");
        let [(first_origin, first_at), (second_origin, second_at)] =
            touch_spots(session, "org.gnoblin.SameFirst", "org.gnoblin.SameSecond");
        client.touch_device();

        session.touch(0, first_at, TouchPhase::Down);
        session.touch(1, second_at, TouchPhase::Down);
        let state = client.wait_for(|state| state.touch_frames == 2);
        assert_eq!(
            state.touch_downs,
            vec![report(0, first_origin, first_at), report(1, second_origin, second_at)]
        );
    });
}

#[test]
fn each_touch_point_keeps_its_own_id() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.TwoFingers");
        let geometry = session.focused_window();
        let first = centre(geometry);
        let second = Point::new(geometry.x + 5, geometry.y + 5);
        client.touch_device();

        session.touch(0, first, TouchPhase::Down);
        session.touch(1, second, TouchPhase::Down);
        let state = client.wait_for(|state| state.touch_frames == 2);
        let ids: Vec<i32> = state.touch_downs.iter().map(|down| down.0).collect();
        assert_eq!(ids, vec![0, 1]);

        // Only the second finger moves, so only its id is reported.
        let moved = Point::new(second.x + 20, second.y + 20);
        session.touch(1, moved, TouchPhase::Motion);
        let state = client.wait_for(|state| state.touch_frames == 3);
        assert_eq!(
            state.touch_motions,
            vec![(1, f64::from(moved.x - geometry.x), f64::from(moved.y - geometry.y))]
        );

        session.touch(0, first, TouchPhase::Up);
        let state = client.wait_for(|state| state.touch_frames == 4);
        assert_eq!(state.touch_ups, vec![0]);
    });
}

#[test]
fn a_session_lock_releases_a_pointer_lock() {
    let session = Session::start();
    session.run(|session| {
        let mut app = Client::app(session.socket());
        let window = app.map_window("org.gnoblin.Captured");
        let geometry = session.focused_window();

        let constraints: zwp_pointer_constraints_v1::ZwpPointerConstraintsV1 = app
            .globals
            .bind(&app.qh, 1..=1, ())
            .expect("the session advertises zwp_pointer_constraints_v1");
        let pointer = app.pointer();
        session.move_pointer(centre(geometry));
        app.wait_for(|state| state.pointer_enters == 1);
        let _lock = constraints.lock_pointer(
            &window.surface,
            &pointer,
            None,
            zwp_pointer_constraints_v1::Lifetime::Persistent,
            &app.qh,
            (),
        );
        app.wait_for(|state| state.locked == 1);

        let mut locker = Client::connect(session.socket());
        let manager: ext_session_lock_manager_v1::ExtSessionLockManagerV1 = locker
            .globals
            .bind(&locker.qh, 1..=1, ())
            .expect("the session advertises ext_session_lock_manager_v1");
        let _lock = manager.lock(&locker.qh, ());
        locker.wait_for(|state| state.lock_locked == 1);
        session.wait_for(|observation| observation.lock_state() == LockState::Locked);

        // The covered client is told its pointer is free: a lock that survived the cover
        // would keep capturing the pointer for a window underneath it.
        app.wait_for(|state| state.unlocked == 1);
    });
}

#[test]
fn idle_notify_fires_after_its_timeout() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let notifier: ext_idle_notifier_v1::ExtIdleNotifierV1 = client
            .globals
            .bind(&client.qh, 1..=2, ())
            .expect("the session advertises ext_idle_notifier_v1");
        let seat = client.seat.clone();
        let _notification = notifier.get_idle_notification(2_000, &seat, &client.qh, ());
        client.roundtrip();
        assert_eq!(client.state.idled, 0, "the session is not idle yet");

        session.control.advance(2_100);
        client.wait_for(|state| state.idled == 1);
        assert_eq!(client.state.idled, 1, "one `idled` per idle period");

        session.control.advance(2_100);
        client.roundtrip();
        assert_eq!(client.state.idled, 1, "an idle session is not told again");
    });
}

#[test]
fn input_resumes_an_idled_notification() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let notifier: ext_idle_notifier_v1::ExtIdleNotifierV1 = client
            .globals
            .bind(&client.qh, 1..=2, ())
            .expect("the session advertises ext_idle_notifier_v1");
        let seat = client.seat.clone();
        let _notification = notifier.get_idle_notification(1_000, &seat, &client.qh, ());
        session.control.advance(1_100);
        client.wait_for(|state| state.idled == 1);

        session.key(KEY_A, true);
        session.key(KEY_A, false);
        client.wait_for(|state| state.resumed == 1);
        assert_eq!(client.state.resumed, 1, "input resumed the notification");
    });
}

#[test]
fn an_idle_inhibitor_suppresses_idle_and_never_leaks() {
    let session = Session::start();
    session.run(|session| {
        let mut watcher = Client::connect(session.socket());
        let notifier: ext_idle_notifier_v1::ExtIdleNotifierV1 = watcher
            .globals
            .bind(&watcher.qh, 1..=2, ())
            .expect("the session advertises ext_idle_notifier_v1");
        let seat = watcher.seat.clone();
        let _notification = notifier.get_idle_notification(1_000, &seat, &watcher.qh, ());

        // A second client inhibits idle from a surface of its own, then goes away without
        // destroying the inhibitor: a killed client sends no `destroy`, and its claim must
        // stop counting anyway.
        let mut inhibitor = Client::connect(session.socket());
        let manager: zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1 = inhibitor
            .globals
            .bind(&inhibitor.qh, 1..=1, ())
            .expect("the session advertises zwp_idle_inhibit_manager_v1");
        let surface = inhibitor.compositor.create_surface(&inhibitor.qh, ());
        let _inhibitor = manager.create_inhibitor(&surface, &inhibitor.qh, ());
        inhibitor.roundtrip();

        session.control.advance(5_000);
        watcher.roundtrip();
        assert_eq!(watcher.state.idled, 0, "an inhibitor suppresses idle");

        drop(inhibitor);
        let deadline = Instant::now() + TIMEOUT;
        while watcher.state.idled == 0 {
            assert!(
                Instant::now() < deadline,
                "the inhibitor outlived the client that held it"
            );
            session.control.advance(200);
            watcher.roundtrip();
            thread::sleep(Duration::from_millis(5));
        }
    });
}

#[test]
fn presentation_feedback_reports_a_present_timestamp() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let window = client.map_window("org.gnoblin.Presented");
        let geometry = session.focused_window();

        let presentation: wp_presentation::WpPresentation = client
            .globals
            .bind(&client.qh, 1..=2, ())
            .expect("the session advertises wp_presentation");
        let _feedback = presentation.feedback(&window.surface, &client.qh, ());
        // The feedback is applied on commit, so the request needs one.
        client.attach_buffer(&window.surface, 200, 150);
        // A frame only presents when something changed; moving the window is a change.
        session.control.move_window(
            session.snapshot().only().expect("the window").id,
            gnoblin_types::Rect::new(geometry.x, geometry.y + 1, geometry.width, geometry.height),
        );

        let state = client.wait_for(|state| !state.presented.is_empty());
        let (seconds_hi, seconds_lo, nanoseconds, refresh) = state.presented[0];
        let seconds = (u64::from(seconds_hi) << 32) | u64::from(seconds_lo);
        assert!(
            seconds > 0 || nanoseconds > 0,
            "the feedback carries a real present time"
        );
        assert!(refresh > 0, "the feedback carries the output's refresh period");
        assert_eq!(state.discarded_feedback, 0, "the frame was presented, not discarded");
    });
}

#[test]
fn a_shortcuts_inhibitor_is_refused_while_locked() {
    let session = Session::start();
    session.run(|session| {
        let mut app = Client::app(session.socket());
        let window = app.map_window("org.gnoblin.Inhibited");
        session.focused_window();

        let manager: zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1 = app
            .globals
            .bind(&app.qh, 1..=1, ())
            .expect("the session advertises zwp_keyboard_shortcuts_inhibit_manager_v1");
        let seat = app.seat.clone();
        let _inhibitor = manager.inhibit_shortcuts(&window.surface, &seat, &app.qh, ());
        app.wait_for(|state| state.inhibitor_actives == 1);

        // Covering the session revokes the inhibitor: the lock screen owns the keys.
        let mut locker = Client::connect(session.socket());
        let lock_manager: ext_session_lock_manager_v1::ExtSessionLockManagerV1 = locker
            .globals
            .bind(&locker.qh, 1..=1, ())
            .expect("the session advertises ext_session_lock_manager_v1");
        let _lock = lock_manager.lock(&locker.qh, ());
        locker.wait_for(|state| state.lock_locked == 1);
        app.wait_for(|state| state.inhibitor_inactives == 1);

        // And a request made while covered is never activated.
        let surface = app.compositor.create_surface(&app.qh, ());
        let _second = manager.inhibit_shortcuts(&surface, &seat, &app.qh, ());
        app.roundtrip();
        app.roundtrip();
        assert_eq!(
            app.state.inhibitor_actives, 1,
            "an inhibitor requested under the cover is refused"
        );
    });
}

/// An inhibitor takes the session's shortcuts only while its surface has the keyboard: a window that holds one in the
/// background leaves every other window's shortcuts working, and has them again once it is focused again.
#[test]
fn a_shortcuts_inhibitor_counts_only_while_its_surface_has_the_keyboard() {
    let session = Session::start();
    session.run(|session| {
        // Bound before the windows map; the focus calls below go through the same control queue after it.
        session.control.bind("test-key", "a");
        let mut grabbing = Client::app(session.socket());
        let window = grabbing.map_window("org.gnoblin.Grabbing");
        session.focused_window();
        grabbing.wait_for(|state| state.keyboard_enters == 1);
        let manager: zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1 = grabbing
            .globals
            .bind(&grabbing.qh, 1..=1, ())
            .expect("the session advertises zwp_keyboard_shortcuts_inhibit_manager_v1");
        let seat = grabbing.seat.clone();
        let _inhibitor = manager.inhibit_shortcuts(&window.surface, &seat, &grabbing.qh, ());
        grabbing.wait_for(|state| state.inhibitor_actives == 1);

        let mut other = Client::app(session.socket());
        let _other_window = other.map_window("org.gnoblin.NotGrabbing");
        let id_of = |app_id: &str| {
            session
                .wait_for(|observation| {
                    observation
                        .windows()
                        .any(|window| window.app_id == app_id && window.mapped)
                })
                .windows()
                .find(|window| window.app_id == app_id)
                .expect("the window")
                .id
        };
        assert_eq!(session.control.focus(id_of("org.gnoblin.NotGrabbing")), Some(true));
        other.wait_for(|state| state.keyboard_enters == 1);

        // The bound key is the session's in the window that holds no inhibitor; B shows the delivery path works.
        for (code, pressed) in [(KEY_A, true), (KEY_A, false), (KEY_B, true), (KEY_B, false)] {
            session.key(code, pressed);
        }
        let state = other.wait_for(|state| state.keys.len() >= 2);
        assert_eq!(
            state.keys,
            vec![KEY_B, KEY_B],
            "the binding ran: an inhibitor of a window in the background does not take the shortcuts"
        );

        // Focused again, the grabbing window gets the bound key: its inhibitor still stands.
        assert_eq!(session.control.focus(id_of("org.gnoblin.Grabbing")), Some(true));
        grabbing.wait_for(|state| state.keyboard_enters == 2);
        session.key(KEY_A, true);
        session.key(KEY_A, false);
        let state = grabbing.wait_for(|state| state.keys.len() >= 2);
        assert_eq!(
            state.keys,
            vec![KEY_A, KEY_A],
            "the focused window's inhibitor takes the binding's key"
        );
        assert_eq!(
            grabbing.state.inhibitor_inactives, 0,
            "focus never revokes the inhibitor"
        );
    });
}

#[test]
fn a_bound_key_is_consumed_and_its_release_is_not_leaked() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Typing");
        session.focused_window();
        client.wait_for(|state| state.keyboard_enters == 1);

        session.control.bind("test-key", "a");
        // The binding arrives with the control queue, so it is installed before the keys
        // are routed; one turn of the loop is enough.
        thread::sleep(Duration::from_millis(50));

        session.key(KEY_A, true);
        session.key(KEY_A, false);
        // A key nothing binds still reaches the client, so the test can tell a consumed
        // edge from a broken delivery path.
        session.key(KEY_B, true);
        session.key(KEY_B, false);

        let state = client.wait_for(|state| !state.keys.is_empty());
        assert_eq!(
            state.keys,
            vec![KEY_B, KEY_B],
            "the bound key was consumed with its release, and an unbound one was delivered \
             as a press and a release of the evdev code"
        );
    });
}

#[test]
fn a_key_reaches_the_client_with_its_evdev_code_from_either_source() {
    // A backend names a key by its evdev code and the seat's keymap is indexed by the X11
    // keycode, which is that number plus the eight the protocol reserves. Smithay removes
    // the eight again when it sends `wl_keyboard.key`, so the offset must be applied
    // exactly once, in the seat's key path, and nowhere else: a key shifted twice would
    // arrive as `KEY_A + 8` and one not shifted at all as `KEY_A - 8`, and a client would
    // read a different letter than the user pressed.
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Keys");
        session.focused_window();
        client.wait_for(|state| state.keyboard_enters == 1);

        // The backend's path: the event a physical device produces.
        session.key(KEY_A, true);
        session.key(KEY_A, false);
        // The input sink's path: what an EIS client, a remote desktop or a test delivers.
        // It is the same event through the same queue, and the whole point is that the two
        // sources cannot answer differently.
        let sink = session.control.input_sink();
        sink.inject(InputEvent::Key {
            device: DeviceId::VIRTUAL,
            keycode: KEY_A,
            pressed: true,
        });
        sink.inject(InputEvent::Key {
            device: DeviceId::VIRTUAL,
            keycode: KEY_A,
            pressed: false,
        });

        let state = client.wait_for(|state| state.keys.len() == 4);
        assert_eq!(
            state.keys,
            vec![KEY_A, KEY_A, KEY_A, KEY_A],
            "every edge must reach the client as the evdev code it was injected as: \
             a double offset would give {} and a missing one {}",
            KEY_A + 8,
            KEY_A.saturating_sub(8)
        );
    });
}

#[test]
fn a_keymap_change_under_a_held_key_keeps_its_target() {
    let config = Config {
        input_sources: Some(gnoblin_config::InputSources {
            sources: Some(vec![
                gnoblin_config::InputSource {
                    r#type: Some(gnoblin_config::InputSourceType::Xkb),
                    id: Some("us".to_owned()),
                },
                gnoblin_config::InputSource {
                    r#type: Some(gnoblin_config::InputSourceType::Xkb),
                    id: Some("gb".to_owned()),
                },
            ]),
            per_window: Some(false),
        }),
        ..crate::stock::config()
    };
    let session = Session::with_config(config);
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Layouts");
        session.focused_window();
        let first = client
            .wait_for(|state| state.keymaps.len() == 1)
            .last_keymap()
            .expect("a keymap")
            .to_owned();

        session.control.bind("test-key", "a");
        thread::sleep(Duration::from_millis(50));

        // The press is consumed by the binding; the layout changes while it is held, and
        // the release must still follow the press rather than reach the client as an
        // orphan edge.
        session.key(KEY_A, true);
        session.control.select_input_source(1);
        let state = client.wait_for(|state| state.keymaps.len() == 2);
        assert_ne!(state.last_keymap(), Some(first.as_str()), "the keymap changed");
        session.key(KEY_A, false);
        // An unbound key still reaches the client, so waiting for it proves the release
        // above was processed and not merely slow: the only keys delivered are its own.
        session.key(KEY_B, true);
        session.key(KEY_B, false);

        let state = client.wait_for(|state| state.keys.len() == 2);
        assert_eq!(
            state.keys,
            vec![KEY_B, KEY_B],
            "the held key's release was consumed with its press and never leaked"
        );
    });
}

/// A point inside `target` that none of `others` covers, scanned from the top left.
fn point_only_in(target: gnoblin_types::Rect, others: &[gnoblin_types::Rect]) -> Point {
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
    panic!("the window has no point that no other window covers");
}

#[test]
fn a_keyboard_repeat_committed_after_start_reaches_the_client() {
    // The runtime commits its document after the session started: a repeat rate and delay
    // committed then must reach the keyboards clients already hold, not wait for a restart.
    let session = Session::with_config(crate::stock::config());
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Repeat");
        client.wait_for(|state| state.repeat_info.is_some());

        session.control.set_keyboard_settings(gnoblin_config::Keyboard {
            delay: Some(gnoblin_config::Inherit::Value(250)),
            repeat_interval: Some(gnoblin_config::Inherit::Value(50)),
            ..Default::default()
        });
        // A 50 ms interval is 20 keys a second.
        client.wait_for(|state| state.repeat_info == Some((20, 250)));

        session.control.set_keyboard_settings(gnoblin_config::Keyboard {
            repeat: Some(gnoblin_config::Inherit::Value(false)),
            delay: Some(gnoblin_config::Inherit::Value(250)),
            ..Default::default()
        });
        // Repeat turned off reaches the client as a rate of zero.
        client.wait_for(|state| state.repeat_info == Some((0, 250)));
    });
}

#[test]
fn a_layout_committed_after_start_reaches_the_client() {
    let source = |id: &str| gnoblin_config::InputSource {
        r#type: Some(gnoblin_config::InputSourceType::Xkb),
        id: Some(id.to_owned()),
    };
    let config = Config {
        input_sources: Some(gnoblin_config::InputSources {
            sources: Some(vec![source("us")]),
            per_window: Some(false),
        }),
        ..crate::stock::config()
    };
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Layouts");
        session.focused_window();
        let first = client
            .wait_for(|state| state.keymaps.len() == 1)
            .last_keymap()
            .expect("a keymap")
            .to_owned();

        session.control.set_input_sources(gnoblin_config::InputSources {
            sources: Some(vec![source("gb")]),
            per_window: Some(false),
        });
        let state = client.wait_for(|state| state.keymaps.len() == 2);
        assert_ne!(
            state.last_keymap(),
            Some(first.as_str()),
            "the committed layout is installed"
        );
    });
}

// Windows cascade from (32, 32) under the stock window manager; `NullWm` puts them at the origin.
#[test]
fn a_window_remembers_its_layout() {
    let config = Config {
        input_sources: Some(gnoblin_config::InputSources {
            sources: Some(vec![
                gnoblin_config::InputSource {
                    r#type: Some(gnoblin_config::InputSourceType::Xkb),
                    id: Some("us".to_owned()),
                },
                gnoblin_config::InputSource {
                    r#type: Some(gnoblin_config::InputSourceType::Xkb),
                    id: Some("gb".to_owned()),
                },
            ]),
            per_window: Some(true),
        }),
        ..crate::stock::config_allowing_focus()
    };
    let session = Session::with_config(config);
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let first = client.map_window("org.gnoblin.First");
        let geometry = session.focused_window();
        let first_id = session
            .wait_for(|observation| observation.only().is_some())
            .only()
            .expect("the first window")
            .id;
        let us = client
            .wait_for(|state| state.keymaps.len() == 1)
            .last_keymap()
            .expect("a keymap")
            .to_owned();

        // The first window takes the next layout: it has focus while the switch happens.
        session.control.select_input_source(1);
        let gb = client
            .wait_for(|state| state.keymaps.len() == 2)
            .last_keymap()
            .expect("a keymap")
            .to_owned();
        assert_ne!(us, gb, "the two layouts produce different keymaps");

        // A new window has no layout of its own yet, so focusing it keeps the active one
        // and sends no keymap.
        let second = client.map_window("org.gnoblin.Second");
        session.control.move_window(
            first_id,
            gnoblin_types::Rect::new(geometry.x, geometry.y, geometry.width, geometry.height),
        );
        let observation = session.wait_for(|observation| observation.windows().count() == 2);
        let windows: Vec<_> = observation.windows().collect();
        let geometry_of = |app_id: &str| {
            windows
                .iter()
                .find(|window| window.app_id == app_id)
                .expect("the window")
                .geometry
        };
        let first_geometry = geometry_of("org.gnoblin.First");
        let second_geometry = geometry_of("org.gnoblin.Second");
        // The second window is mapped last, so it is topmost and focused. Each click lands
        // on a point only its own window covers, so the click reaches the window it names.
        let first_only = point_only_in(drawn_buffer(first_geometry), &[drawn_buffer(second_geometry)]);
        let second_only = point_only_in(drawn_buffer(second_geometry), &[drawn_buffer(first_geometry)]);

        // Focus the first window, then the second, which has no layout of its own: it keeps
        // the active one and sends no keymap.
        let enters = client.state.keyboard_enters;
        session.click(first_only);
        client.wait_for(|state| state.keyboard_enters > enters);
        let enters = client.state.keyboard_enters;
        session.click(second_only);
        client.wait_for(|state| state.keyboard_enters > enters);
        assert_eq!(
            client.state.last_keymap(),
            Some(gb.as_str()),
            "a window with no layout of its own inherits the active one"
        );

        // Switching while the second window is focused gives it its own layout, and
        // focusing the first window again restores the one it remembered.
        let sent = client.state.keymaps.len();
        session.control.select_input_source(0);
        client.wait_for(|state| state.keymaps.len() > sent);
        let sent = client.state.keymaps.len();
        session.click(first_only);
        let state = client.wait_for(|state| state.keymaps.len() > sent);
        assert_eq!(
            state.last_keymap(),
            Some(gb.as_str()),
            "the first window got its remembered layout back"
        );
        let _ = (first, second);
    });
}

#[test]
fn text_input_enter_and_commit_round_trip() {
    let session = Session::start();
    session.run(|session| {
        // The input method first, which is the ordinary order: it is there before the application
        // asks. The late arrival is the next test.
        let mut ime_client = Client::connect(session.socket());
        let ime_manager: zwp_input_method_manager_v2::ZwpInputMethodManagerV2 = ime_client
            .globals
            .bind(&ime_client.qh, 1..=1, ())
            .expect("the session advertises zwp_input_method_manager_v2");
        let ime_seat = ime_client.seat.clone();
        let method = ime_manager.get_input_method(&ime_seat, &ime_client.qh, ());

        let mut client = Client::app(session.socket());
        let window = client.map_window("org.gnoblin.Typing");
        session.focused_window();

        let manager: zwp_text_input_manager_v3::ZwpTextInputManagerV3 = client
            .globals
            .bind(&client.qh, 1..=1, ())
            .expect("the session advertises zwp_text_input_manager_v3");
        let seat = client.seat.clone();
        let input = manager.get_text_input(&seat, &client.qh, ());
        // A text input created on a surface that already has focus is told it has focus by
        // the session rather than by a focus change. At this point the input method above
        // is still only in this connection's buffer, so the session has no instance of it:
        // an `enter` that arrives now can only be the session's own. It is counted rather
        // than timed, because the input method's arrival greets the input again below.
        client.wait_for(|state| state.text_enters >= 1);
        // The input method reaches the session now, before the client asks to be served.
        ime_client.roundtrip();
        input.enable();
        input.commit();
        // `enable` and `commit` reach the session on a flush, and the wait below is on the
        // other connection: without this round trip the request would still be in this
        // connection's buffer when the test starts waiting.
        client.roundtrip();
        ime_client.wait_for(|state| state.ime_activates == 1);

        // The input method's commit reaches the focused text input.
        let serial = ime_client.state.ime_dones;
        method.commit_string("hello".to_owned());
        method.commit(serial);
        // `commit_string` and `commit` reach the session on a flush of the input method's
        // own connection, and the wait below is on the application's.
        ime_client.roundtrip();
        let state = client.wait_for(|state| !state.text_commits.is_empty());
        assert_eq!(state.text_commits, vec!["hello".to_owned()]);
        let _ = window;
    });
}

/// An input method that starts, or restarts, after the application enabled its text field. The application's `enable`
/// and `commit` reach the session before the input method's `get_input_method`, and Smithay discards a text input's
/// requests while there is no input method, so without the session's own record the input method would never be told.
#[test]
fn a_text_field_enabled_before_the_input_method_binds_is_activated() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let window = client.map_window("org.gnoblin.LateInputMethod");
        session.focused_window();
        let manager: zwp_text_input_manager_v3::ZwpTextInputManagerV3 = client
            .globals
            .bind(&client.qh, 1..=1, ())
            .expect("the session advertises zwp_text_input_manager_v3");
        let seat = client.seat.clone();
        let input = manager.get_text_input(&seat, &client.qh, ());
        client.wait_for(|state| state.text_enters >= 1);
        input.enable();
        input.commit();
        client.roundtrip();

        // Only now does the input method bind: there was none when the application asked.
        let mut ime_client = Client::connect(session.socket());
        let ime_manager: zwp_input_method_manager_v2::ZwpInputMethodManagerV2 = ime_client
            .globals
            .bind(&ime_client.qh, 1..=1, ())
            .expect("the session advertises zwp_input_method_manager_v2");
        let ime_seat = ime_client.seat.clone();
        let method = ime_manager.get_input_method(&ime_seat, &ime_client.qh, ());
        ime_client.wait_for(|state| state.ime_activates == 1 && state.ime_dones >= 1);

        // The application's one commit is the serial it expects back, and the input method's own count of its `done`
        // events is the one the session expects of it, so a string committed now reaches the application.
        let serial = ime_client.state.ime_dones;
        method.commit_string("hello".to_owned());
        method.commit(serial);
        ime_client.roundtrip();
        let state = client.wait_for(|state| !state.text_commits.is_empty());
        assert_eq!(state.text_commits, vec!["hello".to_owned()]);
        let _ = window;
    });
}

/// What a text field asked is true while its window has the keyboard: `leave` resets it, so an input method that binds
/// after the window lost the keyboard is not told about a field nobody is typing into, and is told when the field is
/// enabled again on the window that has it back.
#[test]
fn a_text_field_enabled_before_the_input_method_binds_is_not_activated_after_it_lost_focus() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.TypingFirst");
        session.focused_window();
        let manager: zwp_text_input_manager_v3::ZwpTextInputManagerV3 = client
            .globals
            .bind(&client.qh, 1..=1, ())
            .expect("the session advertises zwp_text_input_manager_v3");
        let seat = client.seat.clone();
        let input = manager.get_text_input(&seat, &client.qh, ());
        client.wait_for(|state| state.text_enters >= 1);
        input.enable();
        input.commit();
        client.roundtrip();

        // Another window takes the keyboard.
        let mut other = Client::app(session.socket());
        let _other_window = other.map_window("org.gnoblin.TypingSecond");
        let id_of = |app_id: &str| {
            session
                .wait_for(|observation| {
                    observation
                        .windows()
                        .any(|window| window.app_id == app_id && window.mapped)
                })
                .windows()
                .find(|window| window.app_id == app_id)
                .expect("the window")
                .id
        };
        assert_eq!(session.control.focus(id_of("org.gnoblin.TypingSecond")), Some(true));
        client.wait_for(|state| state.text_leaves >= 1);

        let mut ime_client = Client::connect(session.socket());
        let ime_manager: zwp_input_method_manager_v2::ZwpInputMethodManagerV2 = ime_client
            .globals
            .bind(&ime_client.qh, 1..=1, ())
            .expect("the session advertises zwp_input_method_manager_v2");
        let ime_seat = ime_client.seat.clone();
        let _method = ime_manager.get_input_method(&ime_seat, &ime_client.qh, ());
        ime_client.roundtrip();
        assert_eq!(
            ime_client.state.ime_activates, 0,
            "a field on a window that no longer has the keyboard was activated"
        );

        // The window gets the keyboard back and its field is enabled again, which does reach the input method: the
        // silence above is the rule and not a broken path.
        let entered = client.state.text_enters;
        assert_eq!(session.control.focus(id_of("org.gnoblin.TypingFirst")), Some(true));
        client.wait_for(|state| state.text_enters > entered);
        input.enable();
        input.commit();
        client.roundtrip();
        ime_client.wait_for(|state| state.ime_activates == 1);
    });
}

/// A client with two text inputs that destroys the enabled one: the input method is deactivated for a field that is
/// gone, and not left active because another text input of the same client still exists.
#[test]
fn destroying_the_active_text_input_deactivates_the_input_method() {
    let session = Session::start();
    session.run(|session| {
        let mut ime_client = Client::connect(session.socket());
        let ime_manager: zwp_input_method_manager_v2::ZwpInputMethodManagerV2 = ime_client
            .globals
            .bind(&ime_client.qh, 1..=1, ())
            .expect("the session advertises zwp_input_method_manager_v2");
        let ime_seat = ime_client.seat.clone();
        let _method = ime_manager.get_input_method(&ime_seat, &ime_client.qh, ());
        ime_client.roundtrip();

        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.TwoFields");
        session.focused_window();
        let manager: zwp_text_input_manager_v3::ZwpTextInputManagerV3 = client
            .globals
            .bind(&client.qh, 1..=1, ())
            .expect("the session advertises zwp_text_input_manager_v3");
        let seat = client.seat.clone();
        let _other_field = manager.get_text_input(&seat, &client.qh, ());
        let field = manager.get_text_input(&seat, &client.qh, ());
        client.wait_for(|state| state.text_enters >= 2);
        field.enable();
        field.commit();
        client.roundtrip();
        ime_client.wait_for(|state| state.ime_activates == 1);
        let dones = ime_client.state.ime_dones;

        field.destroy();
        client.roundtrip();
        ime_client.wait_for(|state| state.ime_dones > dones);
    });
}

#[test]
fn a_sandboxed_client_does_not_see_the_privileged_globals() {
    let session = Session::start();
    session.run(|session| {
        let mut host = Client::connect(session.socket());
        let manager: wp_security_context_manager_v1::WpSecurityContextManagerV1 = host
            .globals
            .bind(&host.qh, 1..=1, ())
            .expect("the session advertises wp_security_context_manager_v1");

        // The sandbox's own socket: the compositor accepts from it and marks what it
        // accepts.
        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join("sandbox.sock");
        let listener = UnixListener::bind(&path).expect("a listening socket");
        let (close_client, close_server) = UnixStream::pair().expect("a pair");
        let context = manager.create_listener(listener.as_fd(), close_server.as_fd(), &host.qh, ());
        context.set_sandbox_engine("test".to_owned());
        context.set_app_id("org.gnoblin.Sandboxed".to_owned());
        context.commit();
        host.roundtrip();

        let stream = UnixStream::connect(&path).expect("the sandbox's socket is served");
        let connection = Connection::from_socket(stream).expect("a sandboxed connection");
        let (globals, queue) = registry_queue_init::<App>(&connection).expect("the global list");
        let names: Vec<String> = globals
            .contents()
            .clone_list()
            .iter()
            .map(|global| global.interface.clone())
            .collect();
        assert!(
            names.iter().any(|name| name == "wl_compositor"),
            "a sandboxed client is a real client: {names:?}"
        );
        for privileged in [
            "zwp_virtual_keyboard_manager_v1",
            "zwp_input_method_manager_v2",
            "wp_security_context_manager_v1",
        ] {
            assert!(
                !names.iter().any(|name| name == privileged),
                "a sandboxed client must not see {privileged}: {names:?}"
            );
        }
        drop(queue);
        drop(close_client);
        let _ = context;
    });
}

/// The seat node the plugin creates for the claim tests.
const CLAIM_SEAT: NodeId = NodeId::new(0x500);

/// `KEY_LEFTMETA` and `KEY_ENTER` from `linux/input-event-codes.h`.
const KEY_LEFTMETA: u32 = 125;
const KEY_ENTER: u32 = 28;

/// A schema with a `seat` class whose claim, grab and `unclaim` methods the plugin may call, and a plain `node` class
/// for the nodes a grab is held by.
struct ClaimClasses;

impl gnoblin_render::transaction::ClassInfo for ClaimClasses {
    fn has_class(&self, class: &str) -> bool {
        matches!(class, "seat" | "node")
    }

    fn property(&self, class: &str, key: &str) -> Option<gnoblin_render::transaction::PropertyInfo> {
        use gnoblin_render::transaction::{PropertyInfo, ValueType};

        let kind = match (class, key) {
            ("node", "x" | "y" | "width" | "height") => ValueType::Double,
            ("node", "input") => ValueType::Bool,
            _ => return None,
        };
        Some(PropertyInfo {
            kind,
            readonly: false,
            animated: false,
        })
    }

    fn has_method(&self, class: &str, method: &str) -> bool {
        class == "seat"
            && matches!(
                method,
                "claim"
                    | "claim_gesture"
                    | "claim_touch_gesture"
                    | "claim_device"
                    | "claim_pointer"
                    | "claim_region"
                    | "observe"
                    | "grab"
                    | "ungrab"
                    | "unclaim"
                    | "select_input_source"
            )
    }
}

/// Submits `transaction` on the plugin's queue against `base` and returns whether it applied. The
/// reply's serial becomes the next base, so a sequence of transactions on one queue chains.
fn apply_on_plugin(
    queue: &gnoblin_wayland::TreeQueue,
    base: &mut u64,
    transaction: gnoblin_render::transaction::TreeTransaction,
) -> bool {
    let (sender, receiver) = std::sync::mpsc::channel();
    queue.submit(
        *base,
        transaction,
        || true,
        move |serial, result| {
            if let Err(refusal) = &result {
                eprintln!("the plugin's transaction was refused: {refusal:?}");
            }
            let _ = sender.send((serial, result.is_ok()));
        },
    );
    let (serial, applied) = receiver
        .recv_timeout(TIMEOUT)
        .expect("the plugin's transaction is answered");
    *base = serial;
    applied
}

/// The chord events the plugin's mirror received, in order.
fn chord_events(batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>) -> Vec<(NodeId, gnoblin_wayland::ChordEvent)> {
    batches
        .lock()
        .expect("the batch lock")
        .iter()
        .flat_map(|batch| batch.events.iter())
        .filter_map(|event| match &event.event {
            gnoblin_wayland::TreeFrameInput::Chord(chord) => Some((event.node, chord.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn a_claimed_chord_reaches_the_plugin_and_never_the_client() {
    use gnoblin_render::transaction::{TreeOp, TreeTransaction};
    use gnoblin_wayland::{ChordEvent, ChordState, TreeHooks, TreeQueue};

    let batches: Arc<Mutex<Vec<gnoblin_wayland::TreeBatch>>> = Arc::default();
    let queue = TreeQueue::default();
    let tree = TreeHooks {
        queue: queue.clone(),
        classes: Arc::new(ClaimClasses),
        publish: {
            let batches = Arc::clone(&batches);
            Arc::new(move |batch| batches.lock().expect("the batch lock").push(batch))
        },
        ..TreeHooks::default()
    };
    let session = Session::with_config(Config {
        tree,
        ..crate::stock::config()
    });
    session.run(move |session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Claims");
        session.focused_window();
        client.wait_for(|state| state.keyboard_enters == 1);

        // The plugin creates the seat and claims Super+Return as id 1.
        let claimed = apply_on_plugin(
            &queue,
            &mut 0,
            TreeTransaction::new(vec![
                TreeOp::New {
                    class: "seat".to_owned(),
                    id: CLAIM_SEAT,
                },
                TreeOp::TreeCall {
                    node: CLAIM_SEAT,
                    method: "claim".to_owned(),
                    args: vec![1],
                    token: 1,
                    text: SecretText::new("<Super>Return"),
                },
            ]),
        );
        assert!(claimed, "the plugin's claim applies");

        session.key(KEY_LEFTMETA, true);
        session.key(KEY_ENTER, true);
        session.key(KEY_ENTER, false);
        session.key(KEY_LEFTMETA, false);
        // A key nothing claims follows the chord, so the client's state shows that every
        // edge before it has been routed.
        session.key(KEY_B, true);
        session.key(KEY_B, false);
        let state = client.wait_for(|state| state.keys.len() >= 4);
        assert!(
            !state.keys.contains(&KEY_ENTER),
            "the claimed chord's key never reaches the client: {:?}",
            state.keys
        );

        let deadline = Instant::now() + TIMEOUT;
        while chord_events(&batches).len() < 2 {
            assert!(Instant::now() < deadline, "the plugin hears both edges of the claim");
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            chord_events(&batches),
            vec![
                (
                    CLAIM_SEAT,
                    ChordEvent {
                        id: 1,
                        chord: "<Super>Return".to_owned(),
                        state: ChordState::Press,
                    },
                ),
                (
                    CLAIM_SEAT,
                    ChordEvent {
                        id: 1,
                        chord: "<Super>Return".to_owned(),
                        state: ChordState::Release,
                    },
                ),
            ],
            "the plugin receives the claim's press then release, under its id"
        );
    });
}

#[test]
fn a_chord_claimed_for_one_keyboard_is_never_taken_from_the_other() {
    use gnoblin_backend::{DeviceInfo, DeviceKind};
    use gnoblin_render::transaction::{TreeOp, TreeTransaction};
    use gnoblin_wayland::{ChordEvent, ChordState, TreeHooks, TreeQueue};

    let batches: Arc<Mutex<Vec<gnoblin_wayland::TreeBatch>>> = Arc::default();
    let queue = TreeQueue::default();
    let tree = TreeHooks {
        queue: queue.clone(),
        classes: Arc::new(ClaimClasses),
        publish: {
            let batches = Arc::clone(&batches);
            Arc::new(move |batch| batches.lock().expect("the batch lock").push(batch))
        },
        ..TreeHooks::default()
    };
    let session = Session::with_config(Config {
        tree,
        ..crate::stock::config()
    });
    session.run(move |session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Claims");
        session.focused_window();
        client.wait_for(|state| state.keyboard_enters == 1);

        let desk = DeviceId::new(1);
        let pad = DeviceId::new(2);
        for (id, name) in [(desk, "Desk Keyboard"), (pad, "Macro Pad")] {
            session.control.inject_input(InputEvent::DeviceAdded {
                device: DeviceInfo::new(id, name, DeviceKind::Keyboard),
            });
        }
        // The plugin claims Super+Return for the macro pad only.
        let claimed = apply_on_plugin(
            &queue,
            &mut 0,
            TreeTransaction::new(vec![
                TreeOp::New {
                    class: "seat".to_owned(),
                    id: CLAIM_SEAT,
                },
                TreeOp::TreeCall {
                    node: CLAIM_SEAT,
                    method: "claim".to_owned(),
                    args: vec![1],
                    token: 1,
                    text: SecretText::new("Macro Pad\n<Super>Return"),
                },
            ]),
        );
        assert!(claimed, "the plugin's claim applies");
        let key = |device: DeviceId, keycode: u32, pressed: bool| {
            session.control.inject_input(InputEvent::Key {
                device,
                keycode,
                pressed,
            });
        };
        // The desk keyboard's Super+Return is a client's.
        key(desk, KEY_LEFTMETA, true);
        key(desk, KEY_ENTER, true);
        key(desk, KEY_ENTER, false);
        key(desk, KEY_LEFTMETA, false);
        // The pad's is the plugin's.
        key(pad, KEY_LEFTMETA, true);
        key(pad, KEY_ENTER, true);
        key(pad, KEY_ENTER, false);
        key(pad, KEY_LEFTMETA, false);
        // Super on the desk keyboard is not Super on the pad: the pad's Return alone is a client's.
        key(desk, KEY_LEFTMETA, true);
        key(pad, KEY_ENTER, true);
        key(pad, KEY_ENTER, false);
        key(desk, KEY_LEFTMETA, false);
        key(desk, KEY_B, true);
        key(desk, KEY_B, false);
        let state = client.wait_for(|state| state.keys.len() >= 12);
        assert_eq!(
            state.keys.iter().filter(|code| **code == KEY_ENTER).count(),
            4,
            "the desk's Return and the pad's lone Return reach the client, both edges, and the pad's chord does not: {:?}",
            state.keys
        );
        let deadline = Instant::now() + TIMEOUT;
        while chord_events(&batches).len() < 2 {
            assert!(Instant::now() < deadline, "the plugin hears the pad's chord");
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            chord_events(&batches),
            vec![
                (
                    CLAIM_SEAT,
                    ChordEvent {
                        id: 1,
                        chord: "<Super>Return".to_owned(),
                        state: ChordState::Press,
                    },
                ),
                (
                    CLAIM_SEAT,
                    ChordEvent {
                        id: 1,
                        chord: "<Super>Return".to_owned(),
                        state: ChordState::Release,
                    },
                ),
            ],
            "only the pad's own Super+Return reaches the plugin"
        );
    });
}

/// Announces the desk keyboard and the macro pad, and answers their ids in that order.
fn announce_keyboards(session: &Handle) -> (DeviceId, DeviceId) {
    use gnoblin_backend::{DeviceInfo, DeviceKind};

    let desk = DeviceId::new(1);
    let pad = DeviceId::new(2);
    for (id, name) in [(desk, "Desk Keyboard"), (pad, "Macro Pad")] {
        session.control.inject_input(InputEvent::DeviceAdded {
            device: DeviceInfo::new(id, name, DeviceKind::Keyboard),
        });
    }
    (desk, pad)
}

/// One key edge from one keyboard.
fn key_on(session: &Handle, device: DeviceId, keycode: u32, pressed: bool) {
    session.control.inject_input(InputEvent::Key {
        device,
        keycode,
        pressed,
    });
}

/// Waits until the plugin's mirror holds `count` chord events, and answers them.
fn wait_for_chords(
    batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>,
    count: usize,
) -> Vec<(NodeId, gnoblin_wayland::ChordEvent)> {
    let deadline = Instant::now() + TIMEOUT;
    while chord_events(batches).len() < count {
        assert!(Instant::now() < deadline, "the plugin never heard {count} chord events");
        thread::sleep(Duration::from_millis(5));
    }
    chord_events(batches)
}

/// The chord event the plugin hears for claim 1, `<Super>Return`.
fn super_return(state: gnoblin_wayland::ChordState) -> (NodeId, gnoblin_wayland::ChordEvent) {
    (
        CLAIM_SEAT,
        gnoblin_wayland::ChordEvent {
            id: 1,
            chord: "<Super>Return".to_owned(),
            state,
        },
    )
}

/// Makes the plugin's seat and has it claim `<Super>Return` with `text`, which names a keyboard or not.
fn claim_super_return(queue: &gnoblin_wayland::TreeQueue, text: &str) -> u64 {
    use gnoblin_render::transaction::{TreeOp, TreeTransaction};

    let mut base = 0;
    let claimed = apply_on_plugin(
        queue,
        &mut base,
        TreeTransaction::new(vec![
            TreeOp::New {
                class: "seat".to_owned(),
                id: CLAIM_SEAT,
            },
            TreeOp::TreeCall {
                node: CLAIM_SEAT,
                method: "claim".to_owned(),
                args: vec![1],
                token: 1,
                text: SecretText::new(text),
            },
        ]),
    );
    assert!(claimed, "the plugin's claim applies");
    base
}

/// The edges of one key code a client was delivered, in order.
fn edges_of(state: &App, keycode: u32) -> Vec<bool> {
    state
        .key_edges
        .iter()
        .filter(|(code, _)| *code == keycode)
        .map(|(_, pressed)| *pressed)
        .collect()
}

#[test]
fn two_keyboards_holding_one_keycode_are_one_held_key_to_the_client() {
    let session = Session::with_config(crate::stock::config());
    session.run(move |session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Claims");
        session.focused_window();
        client.wait_for(|state| state.keyboard_enters == 1);
        let (desk, pad) = announce_keyboards(session);

        // The desk keyboard goes down, then the pad, on the same key.
        key_on(session, desk, KEY_B, true);
        key_on(session, pad, KEY_B, true);
        // The desk keyboard comes up while the pad still holds the key. The marker after it shows that the
        // release was routed, so a client that has not been told is not merely slow.
        key_on(session, desk, KEY_B, false);
        key_on(session, desk, KEY_A, true);
        key_on(session, desk, KEY_A, false);
        let state = client.wait_for(|state| state.key_edges.contains(&(KEY_A, false)));
        assert_eq!(
            state.key_edges,
            vec![(KEY_B, true), (KEY_A, true), (KEY_A, false)],
            "the key is down once for the client, and it is still down while the pad holds it"
        );
        key_on(session, pad, KEY_B, false);
        let state = client.wait_for(|state| edges_of(state, KEY_B).len() == 2);
        assert_eq!(
            edges_of(state, KEY_B),
            vec![true, false],
            "the last keyboard to let go releases the key"
        );

        // The other order: the pad lets go first, and the desk keyboard's release is the last.
        key_on(session, desk, KEY_B, true);
        key_on(session, pad, KEY_B, true);
        key_on(session, pad, KEY_B, false);
        key_on(session, pad, KEY_A, true);
        key_on(session, pad, KEY_A, false);
        let state = client.wait_for(|state| edges_of(state, KEY_A).len() == 4);
        assert_eq!(
            edges_of(state, KEY_B),
            vec![true, false, true],
            "the desk keyboard still holds the key"
        );
        key_on(session, desk, KEY_B, false);
        let state = client.wait_for(|state| edges_of(state, KEY_B).len() == 4);
        assert_eq!(edges_of(state, KEY_B), vec![true, false, true, false]);

        let stats = session
            .control
            .input_stats()
            .expect("the loop reports the router's counters");
        assert_eq!(
            (stats.duplicate_presses, stats.orphan_releases),
            (0, 0),
            "the router saw every edge of every keyboard exactly once"
        );
    });
}

#[test]
fn a_keyboard_that_leaves_lets_go_of_the_keys_it_held() {
    let session = Session::with_config(crate::stock::config());
    session.run(move |session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Claims");
        session.focused_window();
        client.wait_for(|state| state.keyboard_enters == 1);
        let (desk, pad) = announce_keyboards(session);

        // Both hold one key, and the desk keyboard leaves: the pad still holds it, so it is still down.
        key_on(session, desk, KEY_B, true);
        key_on(session, pad, KEY_B, true);
        session.control.inject_input(InputEvent::DeviceRemoved { id: desk });
        key_on(session, pad, KEY_A, true);
        key_on(session, pad, KEY_A, false);
        let state = client.wait_for(|state| edges_of(state, KEY_A).len() == 2);
        assert_eq!(
            edges_of(state, KEY_B),
            vec![true],
            "the pad holds the key the desk let go of"
        );
        key_on(session, pad, KEY_B, false);
        let state = client.wait_for(|state| edges_of(state, KEY_B).len() == 2);
        assert_eq!(edges_of(state, KEY_B), vec![true, false]);

        // A keyboard that leaves holding a key alone releases it to the client, which would otherwise keep it
        // down.
        key_on(session, pad, KEY_A, true);
        session.control.inject_input(InputEvent::DeviceRemoved { id: pad });
        let state = client.wait_for(|state| edges_of(state, KEY_A).len() == 4);
        assert_eq!(edges_of(state, KEY_A), vec![true, false, true, false]);

        // A later keyboard's press of that key is a press again, and not one the seat took for held.
        key_on(session, DeviceId::VIRTUAL, KEY_A, true);
        key_on(session, DeviceId::VIRTUAL, KEY_A, false);
        let state = client.wait_for(|state| edges_of(state, KEY_A).len() == 6);
        assert_eq!(edges_of(state, KEY_A), vec![true, false, true, false, true, false]);
    });
}

#[test]
fn a_chord_claimed_for_one_keyboard_fires_while_the_other_holds_its_key() {
    use gnoblin_wayland::ChordState;

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Claims");
        session.focused_window();
        client.wait_for(|state| state.keyboard_enters == 1);
        let (desk, pad) = announce_keyboards(session);
        claim_super_return(&queue, "Macro Pad\n<Super>Return");

        // The desk keyboard holds Return, and the client is told. The pad then plays its chord on the same
        // key code, which the seat already holds.
        key_on(session, desk, KEY_ENTER, true);
        key_on(session, pad, KEY_LEFTMETA, true);
        key_on(session, pad, KEY_ENTER, true);
        assert_eq!(
            wait_for_chords(&batches, 1),
            vec![super_return(ChordState::Press)],
            "the pad's chord reaches the plugin although the seat held Return already"
        );

        // The desk keyboard lets go of Return. The pad holds it still, so the client hears nothing, and the
        // pad's chord is not over.
        key_on(session, desk, KEY_ENTER, false);
        key_on(session, desk, KEY_B, true);
        key_on(session, desk, KEY_B, false);
        let state = client.wait_for(|state| state.key_edges.contains(&(KEY_B, false)));
        assert_eq!(
            edges_of(state, KEY_ENTER),
            vec![true],
            "the desk keyboard's release is not the seat's while the pad holds Return"
        );
        assert_eq!(chord_events(&batches), vec![super_return(ChordState::Press)]);

        // The pad lets go. The plugin hears the chord end, and the client, which was told of the press, is
        // told of the release too, so its key is not left down.
        key_on(session, pad, KEY_ENTER, false);
        key_on(session, pad, KEY_LEFTMETA, false);
        assert_eq!(
            wait_for_chords(&batches, 2),
            vec![super_return(ChordState::Press), super_return(ChordState::Release)],
        );
        let state = client.wait_for(|state| edges_of(state, KEY_LEFTMETA).len() == 2);
        assert_eq!(edges_of(state, KEY_ENTER), vec![true, false]);

        let stats = session
            .control
            .input_stats()
            .expect("the loop reports the router's counters");
        assert_eq!((stats.duplicate_presses, stats.orphan_releases), (0, 0));
    });
}

#[test]
fn a_chord_claimed_for_every_keyboard_is_the_seats_and_fires_once() {
    use gnoblin_wayland::ChordState;

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Claims");
        session.focused_window();
        client.wait_for(|state| state.keyboard_enters == 1);
        let (desk, pad) = announce_keyboards(session);
        claim_super_return(&queue, "<Super>Return");

        // The same corner, with a claim for every keyboard: the seat already holds Return, so the pad's press
        // of it is not a new press of the chord.
        key_on(session, desk, KEY_ENTER, true);
        key_on(session, pad, KEY_LEFTMETA, true);
        key_on(session, pad, KEY_ENTER, true);
        key_on(session, desk, KEY_ENTER, false);
        key_on(session, pad, KEY_ENTER, false);
        key_on(session, pad, KEY_LEFTMETA, false);
        let state = client.wait_for(|state| edges_of(state, KEY_LEFTMETA).len() == 2);
        assert_eq!(
            edges_of(state, KEY_ENTER),
            vec![true, false],
            "the client saw the desk keyboard's Return, and its release when the last keyboard let go"
        );
        assert!(
            chord_events(&batches).is_empty(),
            "a press the seat already held is not the chord: {:?}",
            chord_events(&batches)
        );

        // A press that is the seat's own still fires it, once, from either keyboard.
        key_on(session, pad, KEY_LEFTMETA, true);
        key_on(session, pad, KEY_ENTER, true);
        key_on(session, pad, KEY_ENTER, false);
        key_on(session, pad, KEY_LEFTMETA, false);
        key_on(session, desk, KEY_LEFTMETA, true);
        key_on(session, desk, KEY_ENTER, true);
        key_on(session, desk, KEY_ENTER, false);
        key_on(session, desk, KEY_LEFTMETA, false);
        let events = wait_for_chords(&batches, 4);
        assert_eq!(
            events,
            vec![
                super_return(ChordState::Press),
                super_return(ChordState::Release),
                super_return(ChordState::Press),
                super_return(ChordState::Release),
            ],
        );
        let stats = session
            .control
            .input_stats()
            .expect("the loop reports the router's counters");
        assert_eq!((stats.duplicate_presses, stats.orphan_releases), (0, 0));
    });
}

/// The plugin makes the devices that report `name` binding-only under claim `id`, on the seat a chord claim made.
fn claim_device_on_plugin(queue: &gnoblin_wayland::TreeQueue, base: &mut u64, id: i64, name: &str) {
    use gnoblin_render::transaction::{TreeOp, TreeTransaction};

    let claimed = apply_on_plugin(
        queue,
        base,
        TreeTransaction::new(vec![TreeOp::TreeCall {
            node: CLAIM_SEAT,
            method: "claim_device".to_owned(),
            args: vec![id],
            token: 10,
            text: SecretText::new(name),
        }]),
    );
    assert!(claimed, "the plugin's device claim applies");
}

/// Lets go of a claim on the plugin's seat.
fn unclaim_on_plugin(queue: &gnoblin_wayland::TreeQueue, base: &mut u64, id: i64) {
    use gnoblin_render::transaction::{TreeOp, TreeTransaction};

    let unclaimed = apply_on_plugin(
        queue,
        base,
        TreeTransaction::new(vec![TreeOp::TreeCall {
            node: CLAIM_SEAT,
            method: "unclaim".to_owned(),
            args: vec![id],
            token: 11,
            text: SecretText::default(),
        }]),
    );
    assert!(unclaimed, "the plugin's unclaim applies");
}

/// The pad plays Super+Return: both edges of the chord and of each key.
fn pad_plays_super_return(session: &Handle, pad: DeviceId) {
    key_on(session, pad, KEY_LEFTMETA, true);
    key_on(session, pad, KEY_ENTER, true);
    key_on(session, pad, KEY_ENTER, false);
    key_on(session, pad, KEY_LEFTMETA, false);
}

#[test]
fn a_binding_only_keyboard_fires_the_chords_claimed_for_it_and_types_into_nothing() {
    use gnoblin_wayland::ChordState;

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Claims");
        session.focused_window();
        client.wait_for(|state| state.keyboard_enters == 1);
        let (desk, pad) = announce_keyboards(session);
        let mut base = claim_super_return(&queue, "Macro Pad\n<Super>Return");
        claim_device_on_plugin(&queue, &mut base, 2, "Macro Pad");

        // A key the pad has no chord for is dropped, and so are the pad's Super and Return around its chord.
        key_on(session, pad, KEY_B, true);
        key_on(session, pad, KEY_B, false);
        pad_plays_super_return(session, pad);
        assert_eq!(
            wait_for_chords(&batches, 2),
            vec![super_return(ChordState::Press), super_return(ChordState::Release)],
            "the pad's chord reaches the plugin from the pad's own key state"
        );

        // The desk keyboard is not the pad: it types, and its Shift does not change what the pad's keys are.
        key_on(session, desk, KEY_A, true);
        key_on(session, desk, KEY_A, false);
        let state = client.wait_for(|state| state.key_edges.contains(&(KEY_A, false)));
        assert_eq!(
            state.key_edges,
            vec![(KEY_A, true), (KEY_A, false)],
            "only the desk keyboard typed: the pad's keys reached no client"
        );
        let stats = session
            .control
            .input_stats()
            .expect("the loop reports the router's counters");
        assert_eq!((stats.duplicate_presses, stats.orphan_releases), (0, 0));
    });
}

#[test]
fn a_binding_only_keyboard_fires_a_chord_claimed_for_every_keyboard() {
    use gnoblin_wayland::ChordState;

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Claims");
        session.focused_window();
        client.wait_for(|state| state.keyboard_enters == 1);
        let (_desk, pad) = announce_keyboards(session);
        let mut base = claim_super_return(&queue, "<Super>Return");
        claim_device_on_plugin(&queue, &mut base, 2, "Macro Pad");

        pad_plays_super_return(session, pad);
        assert_eq!(
            wait_for_chords(&batches, 2),
            vec![super_return(ChordState::Press), super_return(ChordState::Release)],
            "a binding-only pad fires a chord claimed for every device, from its own modifiers"
        );
        key_on(session, DeviceId::VIRTUAL, KEY_A, true);
        key_on(session, DeviceId::VIRTUAL, KEY_A, false);
        let state = client.wait_for(|state| state.key_edges.contains(&(KEY_A, false)));
        assert_eq!(state.key_edges, vec![(KEY_A, true), (KEY_A, false)]);
    });
}

#[test]
fn a_key_the_pad_held_before_it_went_binding_only_is_released_to_the_client() {
    let (queue, _batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Claims");
        session.focused_window();
        client.wait_for(|state| state.keyboard_enters == 1);
        let (desk, pad) = announce_keyboards(session);
        let mut base = claim_super_return(&queue, "Macro Pad\n<Super>Return");

        key_on(session, pad, KEY_B, true);
        client.wait_for(|state| state.key_edges.contains(&(KEY_B, true)));
        claim_device_on_plugin(&queue, &mut base, 2, "Macro Pad");
        // The claim lets go of the key for the client, and the pad's own release then is not a second one.
        let state = client.wait_for(|state| state.key_edges.contains(&(KEY_B, false)));
        assert_eq!(state.key_edges, vec![(KEY_B, true), (KEY_B, false)]);
        key_on(session, pad, KEY_B, false);
        key_on(session, pad, KEY_B, true);
        key_on(session, pad, KEY_B, false);
        key_on(session, desk, KEY_A, true);
        key_on(session, desk, KEY_A, false);
        let state = client.wait_for(|state| state.key_edges.contains(&(KEY_A, false)));
        assert_eq!(
            state.key_edges,
            vec![(KEY_B, true), (KEY_B, false), (KEY_A, true), (KEY_A, false)],
            "the pad's later keys went nowhere"
        );
    });
}

#[test]
fn a_pad_plugged_in_after_the_claim_is_binding_only_from_its_first_key() {
    use gnoblin_backend::{DeviceInfo, DeviceKind};

    let (queue, _batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Claims");
        session.focused_window();
        client.wait_for(|state| state.keyboard_enters == 1);
        let mut base = claim_super_return(&queue, "Macro Pad\n<Super>Return");
        claim_device_on_plugin(&queue, &mut base, 2, "Macro Pad");

        let pad = DeviceId::new(7);
        session.control.inject_input(InputEvent::DeviceAdded {
            device: DeviceInfo::new(pad, "Macro Pad", DeviceKind::Keyboard),
        });
        key_on(session, pad, KEY_B, true);
        key_on(session, pad, KEY_B, false);
        key_on(session, DeviceId::VIRTUAL, KEY_A, true);
        key_on(session, DeviceId::VIRTUAL, KEY_A, false);
        let state = client.wait_for(|state| state.key_edges.contains(&(KEY_A, false)));
        assert_eq!(state.key_edges, vec![(KEY_A, true), (KEY_A, false)]);
    });
}

#[test]
fn unclaiming_a_binding_only_device_gives_its_keys_back_to_the_seat() {
    let (queue, _batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Claims");
        session.focused_window();
        client.wait_for(|state| state.keyboard_enters == 1);
        let (_desk, pad) = announce_keyboards(session);
        let mut base = claim_super_return(&queue, "Macro Pad\n<Super>Return");
        claim_device_on_plugin(&queue, &mut base, 2, "Macro Pad");
        key_on(session, pad, KEY_B, true);
        key_on(session, pad, KEY_B, false);

        unclaim_on_plugin(&queue, &mut base, 2);
        key_on(session, pad, KEY_A, true);
        key_on(session, pad, KEY_A, false);
        let state = client.wait_for(|state| state.key_edges.contains(&(KEY_A, false)));
        assert_eq!(
            state.key_edges,
            vec![(KEY_A, true), (KEY_A, false)],
            "the pad types again once it is not binding-only, and what it did while it was reached no client"
        );
    });
}

#[test]
fn a_device_tagged_for_a_seat_this_session_does_not_have_attaches_to_the_default_seat() {
    use gnoblin_backend::{DeviceInfo, DeviceKind};

    let session = Session::with_config(crate::stock::config());
    session.run(move |session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Claims");
        session.focused_window();
        client.wait_for(|state| state.keyboard_enters == 1);
        let mut pad = DeviceInfo::new(DeviceId::new(5), "Tagged Pad", DeviceKind::Keyboard);
        pad.seat = "seat1".to_owned();
        session.control.inject_input(InputEvent::DeviceAdded { device: pad });
        key_on(session, DeviceId::new(5), KEY_B, true);
        key_on(session, DeviceId::new(5), KEY_B, false);
        let state = client.wait_for(|state| state.key_edges.contains(&(KEY_B, false)));
        assert_eq!(
            state.key_edges,
            vec![(KEY_B, true), (KEY_B, false)],
            "the default seat's keyboard focus takes the key, whatever seat the device was tagged for"
        );
    });
}

/// Presses Super+Return, the chord the claim tests claim, so every edge reaches the router.
fn press_claimed_chord(session: &Handle) {
    session.key(KEY_LEFTMETA, true);
    session.key(KEY_ENTER, true);
    session.key(KEY_ENTER, false);
    session.key(KEY_LEFTMETA, false);
}

/// A session whose plugin tree is wired to a queue and a mirror that records its batches.
fn claim_session() -> (
    gnoblin_wayland::TreeQueue,
    Arc<Mutex<Vec<gnoblin_wayland::TreeBatch>>>,
    Config,
) {
    use gnoblin_wayland::{TreeHooks, TreeQueue};

    let batches: Arc<Mutex<Vec<gnoblin_wayland::TreeBatch>>> = Arc::default();
    let queue = TreeQueue::default();
    let tree = TreeHooks {
        queue: queue.clone(),
        classes: Arc::new(ClaimClasses),
        publish: {
            let batches = Arc::clone(&batches);
            Arc::new(move |batch| batches.lock().expect("the batch lock").push(batch))
        },
        ..TreeHooks::default()
    };
    let config = Config {
        tree,
        ..crate::stock::config()
    };
    (queue, batches, config)
}

#[test]
fn an_unclaimed_chord_reaches_the_client_again() {
    use gnoblin_render::transaction::{TreeOp, TreeTransaction};

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut base = 0;
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Claims");
        session.focused_window();
        client.wait_for(|state| state.keyboard_enters == 1);

        assert!(
            apply_on_plugin(
                &queue,
                &mut base,
                TreeTransaction::new(vec![
                    TreeOp::New {
                        class: "seat".to_owned(),
                        id: CLAIM_SEAT,
                    },
                    TreeOp::TreeCall {
                        node: CLAIM_SEAT,
                        method: "claim".to_owned(),
                        args: vec![1],
                        token: 1,
                        text: SecretText::new("<Super>Return"),
                    },
                ]),
            ),
            "the plugin's claim applies"
        );
        press_claimed_chord(session);
        session.key(KEY_B, true);
        session.key(KEY_B, false);
        let state = client.wait_for(|state| state.keys.len() >= 4);
        assert!(
            !state.keys.contains(&KEY_ENTER),
            "the claimed chord is not the client's"
        );

        assert!(
            apply_on_plugin(
                &queue,
                &mut base,
                TreeTransaction::new(vec![TreeOp::TreeCall {
                    node: CLAIM_SEAT,
                    method: "unclaim".to_owned(),
                    args: vec![1],
                    token: 1,
                    text: SecretText::default(),
                }]),
            ),
            "the plugin's unclaim applies"
        );
        press_claimed_chord(session);
        session.key(KEY_B, true);
        session.key(KEY_B, false);
        let state = client.wait_for(|state| state.keys.len() >= 10);
        assert_eq!(
            state.keys.iter().filter(|key| **key == KEY_ENTER).count(),
            2,
            "after the unclaim the chord's Enter reaches the client: {:?}",
            state.keys
        );

        let deadline = Instant::now() + TIMEOUT;
        while chord_events(&batches).len() < 2 {
            assert!(Instant::now() < deadline, "the plugin hears the first chord");
            thread::sleep(Duration::from_millis(5));
        }
        thread::sleep(Duration::from_millis(100));
        assert_eq!(
            chord_events(&batches).len(),
            2,
            "an unclaimed chord sends the plugin nothing"
        );
    });
}

#[test]
fn a_destroyed_seat_takes_its_claims_with_it() {
    use gnoblin_render::transaction::{TreeOp, TreeTransaction};

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut base = 0;
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Claims");
        session.focused_window();
        client.wait_for(|state| state.keyboard_enters == 1);

        assert!(
            apply_on_plugin(
                &queue,
                &mut base,
                TreeTransaction::new(vec![
                    TreeOp::New {
                        class: "seat".to_owned(),
                        id: CLAIM_SEAT,
                    },
                    TreeOp::TreeCall {
                        node: CLAIM_SEAT,
                        method: "claim".to_owned(),
                        args: vec![1],
                        token: 1,
                        text: SecretText::new("<Super>Return"),
                    },
                ]),
            ),
            "the plugin's claim applies"
        );
        assert!(
            apply_on_plugin(
                &queue,
                &mut base,
                TreeTransaction::new(vec![TreeOp::Destroy { node: CLAIM_SEAT }])
            ),
            "the plugin destroys its seat"
        );
        press_claimed_chord(session);
        session.key(KEY_B, true);
        session.key(KEY_B, false);
        let state = client.wait_for(|state| state.keys.len() >= 4);
        assert_eq!(
            state.keys.iter().filter(|key| **key == KEY_ENTER).count(),
            2,
            "a destroyed seat's chord reaches the client: {:?}",
            state.keys
        );
        thread::sleep(Duration::from_millis(100));
        assert!(chord_events(&batches).is_empty(), "a destroyed seat hears no chord");
    });
}

#[test]
fn a_locked_session_never_fires_a_claimed_chord() {
    use gnoblin_render::transaction::{TreeOp, TreeTransaction};

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut base = 0;
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Claims");
        session.focused_window();
        client.wait_for(|state| state.keyboard_enters == 1);

        assert!(
            apply_on_plugin(
                &queue,
                &mut base,
                TreeTransaction::new(vec![
                    TreeOp::New {
                        class: "seat".to_owned(),
                        id: CLAIM_SEAT,
                    },
                    TreeOp::TreeCall {
                        node: CLAIM_SEAT,
                        method: "claim".to_owned(),
                        args: vec![1],
                        token: 1,
                        text: SecretText::new("<Super>Return"),
                    },
                ]),
            ),
            "the plugin's claim applies"
        );
        let mut locker = Client::connect(session.socket());
        let manager: ext_session_lock_manager_v1::ExtSessionLockManagerV1 = locker
            .globals
            .bind(&locker.qh, 1..=1, ())
            .expect("the session advertises ext_session_lock_manager_v1");
        let _lock = manager.lock(&locker.qh, ());
        locker.wait_for(|state| state.lock_locked == 1);
        session.wait_for(|observation| observation.lock_state() == LockState::Locked);

        press_claimed_chord(session);
        session.key(KEY_B, true);
        session.key(KEY_B, false);
        thread::sleep(Duration::from_millis(200));
        assert!(
            chord_events(&batches).is_empty(),
            "a locked session does not fire a claimed chord at the plugin"
        );
    });
}

/// The gesture events the plugin's mirror received, in order, with the seat they were for.
fn gesture_events(batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>) -> Vec<(NodeId, gnoblin_input::GestureDelivery)> {
    batches
        .lock()
        .expect("the batch lock")
        .iter()
        .flat_map(|batch| batch.events.iter())
        .filter_map(|event| match &event.event {
            gnoblin_wayland::TreeFrameInput::Gesture(delivery) => Some((event.node, *delivery)),
            _ => None,
        })
        .collect()
}

/// Waits until the plugin has heard `count` gestures, then a moment longer, and returns them.
fn settled_gestures(
    batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>,
    count: usize,
) -> Vec<(NodeId, gnoblin_input::GestureDelivery)> {
    let deadline = Instant::now() + TIMEOUT;
    while gesture_events(batches).len() < count {
        assert!(Instant::now() < deadline, "the plugin hears {count} gesture events");
        thread::sleep(Duration::from_millis(5));
    }
    thread::sleep(Duration::from_millis(100));
    gesture_events(batches)
}

/// One touchpad sample: a swipe of `fingers` fingers that moved `dx` since the last sample.
fn swipe_sample(fingers: u8, phase: gnoblin_backend::RawTouchpadPhase, dx: f64) -> InputEvent {
    InputEvent::Touchpad(gnoblin_backend::RawTouchpadSample {
        device: DeviceId::new(1),
        phase,
        kind: gnoblin_backend::RawTouchpadKind::Swipe,
        fingers,
        dx,
        dy: 0.0,
        scale: 1.0,
        angle: 0.0,
    })
}

/// A whole swipe: its begin, a move of 30 and a move of 20, and its end.
fn swipe_gesture(session: &Handle, fingers: u8) {
    use gnoblin_backend::RawTouchpadPhase::{Begin, End, Update};
    for (phase, dx) in [(Begin, 0.0), (Update, 30.0), (Update, 20.0), (End, 0.0)] {
        session.control.inject_input(swipe_sample(fingers, phase, dx));
    }
}

/// The plugin creates its seat and claims a swipe of `fingers` fingers under `id`.
fn claim_swipe_on_plugin(queue: &gnoblin_wayland::TreeQueue, base: &mut u64, fingers: i64) {
    use gnoblin_render::transaction::{TreeOp, TreeTransaction};
    assert!(
        apply_on_plugin(
            queue,
            base,
            TreeTransaction::new(vec![
                TreeOp::New {
                    class: "seat".to_owned(),
                    id: CLAIM_SEAT,
                },
                TreeOp::TreeCall {
                    node: CLAIM_SEAT,
                    method: "claim_gesture".to_owned(),
                    args: vec![1, fingers],
                    token: 1,
                    text: SecretText::new("swipe"),
                },
            ]),
        ),
        "the plugin's gesture claim applies"
    );
}

#[test]
fn a_claimed_swipe_reaches_the_plugin_from_begin_to_end() {
    use gnoblin_input::GesturePhase::{Begin, End, Update};

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        claim_swipe_on_plugin(&queue, &mut 0, 3);
        swipe_gesture(session, 3);

        let heard = settled_gestures(&batches, 4);
        let phases: Vec<_> = heard
            .iter()
            .map(|(_, delivery)| (delivery.phase, delivery.dx))
            .collect();
        assert_eq!(
            phases,
            [(Begin, 0.0), (Update, 30.0), (Update, 50.0), (End, 50.0)],
            "the plugin follows the fingers: each event carries the total so far"
        );
        assert!(
            heard
                .iter()
                .all(|(node, delivery)| *node == CLAIM_SEAT && delivery.id == 1 && delivery.fingers == 3),
            "every event is for the claiming seat under its claim id: {heard:?}"
        );
    });
}

#[test]
fn a_claimed_hold_reaches_the_plugin_as_a_begin_and_its_end_or_cancel() {
    use gnoblin_backend::RawTouchpadPhase::{Begin, Cancel, End};
    use gnoblin_input::GesturePhase;
    use gnoblin_render::transaction::{TreeOp, TreeTransaction};

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        assert!(
            apply_on_plugin(
                &queue,
                &mut 0,
                TreeTransaction::new(vec![
                    TreeOp::New {
                        class: "seat".to_owned(),
                        id: CLAIM_SEAT,
                    },
                    TreeOp::TreeCall {
                        node: CLAIM_SEAT,
                        method: "claim_gesture".to_owned(),
                        args: vec![1, 3],
                        token: 1,
                        text: SecretText::new("hold"),
                    },
                ]),
            ),
            "the plugin's hold claim applies"
        );
        let hold = |phase| {
            InputEvent::Touchpad(gnoblin_backend::RawTouchpadSample {
                device: DeviceId::new(1),
                phase,
                kind: gnoblin_backend::RawTouchpadKind::Hold,
                fingers: 3,
                dx: 0.0,
                dy: 0.0,
                scale: 1.0,
                angle: 0.0,
            })
        };
        // A three-finger swipe is not the hold's; a hold that lifts ends, and one the fingers moved out of is cancelled.
        swipe_gesture(session, 3);
        for phase in [Begin, End, Begin, Cancel] {
            session.control.inject_input(hold(phase));
        }

        let heard = settled_gestures(&batches, 4);
        let shape: Vec<_> = heard
            .iter()
            .map(|(node, delivery)| (*node, delivery.id, delivery.kind, delivery.fingers, delivery.phase))
            .collect();
        let hold_of = |phase| (CLAIM_SEAT, 1, gnoblin_input::GestureKind::Hold, 3, phase);
        assert_eq!(
            shape,
            [
                hold_of(GesturePhase::Begin),
                hold_of(GesturePhase::End),
                hold_of(GesturePhase::Begin),
                hold_of(GesturePhase::Cancel),
            ]
        );
        assert!(
            heard
                .iter()
                .all(|(_, delivery)| (delivery.dx, delivery.dy, delivery.scale) == (0.0, 0.0, 1.0)),
            "a hold does not move: {heard:?}"
        );
    });
}

/// The plugin creates its seat and claims the touchscreen gestures `claims` (an id and the call's text: `swipe`, or
/// `left`, a line feed and `swipe`) of two points.
fn claim_touch_on_plugin(queue: &gnoblin_wayland::TreeQueue, base: &mut u64, claims: &[(i64, &str)]) {
    use gnoblin_render::transaction::{TreeOp, TreeTransaction};
    let mut ops = vec![TreeOp::New {
        class: "seat".to_owned(),
        id: CLAIM_SEAT,
    }];
    for (token, (id, text)) in (1..).zip(claims) {
        ops.push(TreeOp::TreeCall {
            node: CLAIM_SEAT,
            method: "claim_touch_gesture".to_owned(),
            args: vec![*id, 2],
            token,
            text: SecretText::new(*text),
        });
    }
    assert!(
        apply_on_plugin(queue, base, TreeTransaction::new(ops)),
        "the plugin's touch gesture claims apply"
    );
}

/// Two touch points, `from` and 100 pixels below it, go down, move right 30 pixels at a time for `steps` frames, and lift.
fn two_finger_swipe(session: &Handle, from: Point, steps: i32) {
    let (top, bottom) = (from, Point::new(from.x, from.y + 100));
    session.touch(0, top, TouchPhase::Down);
    session.touch(1, bottom, TouchPhase::Down);
    for step in 1..=steps {
        session.touch(0, Point::new(top.x + 30 * step, top.y), TouchPhase::Motion);
        session.touch(1, Point::new(bottom.x + 30 * step, bottom.y), TouchPhase::Motion);
    }
    let end = 30 * steps;
    session.touch(0, Point::new(top.x + end, top.y), TouchPhase::Up);
    session.touch(1, Point::new(bottom.x + end, bottom.y), TouchPhase::Up);
}

#[test]
fn a_claimed_touchscreen_swipe_takes_the_points_from_the_client_and_reaches_the_plugin() {
    use gnoblin_input::GesturePhase::{Begin, End, Update};

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Swiped");
        let geometry = session.focused_window();
        client.touch_device();
        claim_touch_on_plugin(&queue, &mut 0, &[(1, "swipe")]);

        // A frame closes when a point moves again. The client hears the moves to 30 and 60; the frame at 60, closed when the
        // first point moves to 90, has moved the centroid 60 > 48, so the swipe begins, the client's points are cancelled
        // and the move to 90 is withheld; the frames at 90 and 120 are updates, and the first lift ends the swipe.
        let at = centre(geometry);
        two_finger_swipe(session, Point::new(at.x, at.y - 50), 4);
        let heard = settled_gestures(&batches, 4);
        let phases: Vec<_> = heard
            .iter()
            .map(|(node, delivery)| (*node, delivery.id, delivery.fingers, delivery.phase, delivery.dx))
            .collect();
        assert_eq!(
            phases,
            [
                (CLAIM_SEAT, 1, 2, Begin, 0.0),
                (CLAIM_SEAT, 1, 2, Update, 30.0),
                (CLAIM_SEAT, 1, 2, Update, 60.0),
                (CLAIM_SEAT, 1, 2, End, 60.0)
            ],
            "the plugin hears the swipe from its begin, in logical pixels"
        );
        let state = client.wait_for(|state| state.touch_cancels == 1);
        assert_eq!(state.touch_downs.len(), 2, "the points went down on the client");
        // Before the cancel the seat moves each point to where the client last saw it, so the client hears the frame at 60
        // a second time; nothing past it reaches the client.
        assert!(state.touch_motions.len() >= 4, "{:?}", state.touch_motions);
        let (before, at_cancel) = state.touch_motions.split_at(4);
        let mut at_cancel = at_cancel.to_vec();
        at_cancel.sort_by_key(|motion| motion.0);
        assert_eq!(
            at_cancel,
            before[2..],
            "the client hears the two frames before the swipe began, then only where the points were at the cancel: {:?}",
            state.touch_motions
        );
        assert!(state.touch_ups.is_empty(), "the lifts were the plugin's: {:?}", state.touch_ups);

        // Once every point has lifted, the next touch is the client's again.
        session.touch(0, at, TouchPhase::Down);
        let state = client.wait_for(|state| state.touch_downs.len() == 3);
        assert_eq!(state.touch_cancels, 1);
    });
}

#[test]
fn a_touchscreen_swipe_claimed_from_an_edge_takes_only_a_swipe_that_starts_there() {
    use gnoblin_input::GesturePhase::{Begin, End, Update};

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.EdgeSwiped");
        let geometry = session.focused_window();
        client.touch_device();
        claim_touch_on_plugin(&queue, &mut 0, &[(2, "left\nswipe")]);

        // A swipe in the middle of the window is not from the left edge: the client keeps its points to the lifts.
        let at = centre(geometry);
        two_finger_swipe(session, Point::new(at.x, at.y - 50), 4);
        let state = client.wait_for(|state| state.touch_ups.len() == 2);
        assert_eq!(state.touch_cancels, 0, "nothing took the swipe");
        assert_eq!(state.touch_motions.len(), 8);
        assert!(gesture_events(&batches).is_empty(), "the plugin hears nothing of it");

        // Points that go down 10 pixels from the output's left border start an edge swipe.
        two_finger_swipe(session, Point::new(10, 200), 4);
        let heard = settled_gestures(&batches, 4);
        let phases: Vec<_> = heard
            .iter()
            .map(|(_, delivery)| (delivery.id, delivery.phase))
            .collect();
        assert_eq!(phases, [(2, Begin), (2, Update), (2, Update), (2, End)]);
    });
}

#[test]
fn a_swipe_nobody_claimed_sends_the_plugin_nothing() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        claim_swipe_on_plugin(&queue, &mut 0, 3);
        swipe_gesture(session, 4);
        // A claimed swipe after it proves every sample before it was routed.
        swipe_gesture(session, 3);

        let heard = settled_gestures(&batches, 4);
        assert_eq!(heard.len(), 4, "only the three-finger swipe is the plugin's: {heard:?}");
        assert!(heard.iter().all(|(_, delivery)| delivery.fingers == 3));
    });
}

#[test]
fn an_unclaimed_gesture_is_delivered_again_after_the_plugin_unclaims() {
    use gnoblin_render::transaction::{TreeOp, TreeTransaction};

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut base = 0;
        claim_swipe_on_plugin(&queue, &mut base, 3);
        swipe_gesture(session, 3);
        settled_gestures(&batches, 4);

        assert!(
            apply_on_plugin(
                &queue,
                &mut base,
                TreeTransaction::new(vec![TreeOp::TreeCall {
                    node: CLAIM_SEAT,
                    method: "unclaim".to_owned(),
                    args: vec![1],
                    token: 2,
                    text: SecretText::default(),
                }]),
            ),
            "the plugin's unclaim applies"
        );
        swipe_gesture(session, 3);
        thread::sleep(Duration::from_millis(200));
        assert_eq!(
            gesture_events(&batches).len(),
            4,
            "after the unclaim the swipe is nobody's and the plugin hears nothing"
        );
    });
}

#[test]
fn a_destroyed_seat_takes_its_gesture_claims_and_its_gesture_with_it() {
    use gnoblin_backend::RawTouchpadPhase::{Begin, End, Update};
    use gnoblin_render::transaction::{TreeOp, TreeTransaction};

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut base = 0;
        claim_swipe_on_plugin(&queue, &mut base, 3);
        session.control.inject_input(swipe_sample(3, Begin, 0.0));
        session.control.inject_input(swipe_sample(3, Update, 30.0));
        settled_gestures(&batches, 2);

        assert!(
            apply_on_plugin(
                &queue,
                &mut base,
                TreeTransaction::new(vec![TreeOp::Destroy { node: CLAIM_SEAT }])
            ),
            "the plugin destroys its seat mid-gesture"
        );
        session.control.inject_input(swipe_sample(3, Update, 20.0));
        session.control.inject_input(swipe_sample(3, End, 0.0));
        swipe_gesture(session, 3);
        thread::sleep(Duration::from_millis(200));
        assert_eq!(
            gesture_events(&batches).len(),
            2,
            "a destroyed seat hears nothing more, of the gesture it held or of the next"
        );
    });
}

#[test]
fn a_locked_session_never_delivers_a_claimed_gesture() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        claim_swipe_on_plugin(&queue, &mut 0, 3);
        let mut locker = Client::connect(session.socket());
        let manager: ext_session_lock_manager_v1::ExtSessionLockManagerV1 = locker
            .globals
            .bind(&locker.qh, 1..=1, ())
            .expect("the session advertises ext_session_lock_manager_v1");
        let _lock = manager.lock(&locker.qh, ());
        locker.wait_for(|state| state.lock_locked == 1);
        session.wait_for(|observation| observation.lock_state() == LockState::Locked);

        swipe_gesture(session, 3);
        thread::sleep(Duration::from_millis(200));
        assert!(
            gesture_events(&batches).is_empty(),
            "a locked session does not deliver a claimed gesture to the plugin"
        );
    });
}

/// The compositor's own seat, which the first batch announces: the only seat node the test plugin did not make.
fn compositor_seat(batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>) -> NodeId {
    use gnoblin_render::transaction::TreeChange;

    let deadline = Instant::now() + TIMEOUT;
    loop {
        let found = batches.lock().expect("the batch lock").iter().find_map(|batch| {
            batch.changes.iter().find_map(|change| match change {
                TreeChange::Created { node, class, .. } if class == "seat" && *node != CLAIM_SEAT => Some(*node),
                _ => None,
            })
        });
        if let Some(found) = found {
            return found;
        }
        assert!(
            Instant::now() < deadline,
            "the first batch announces the compositor's seat"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// A call on `node` that carries `args` and `text`, applied by the plugin on top of the last batch it was sent.
///
/// A transaction built on an older batch is refused stale when the node it names changed since (a seat's focus, its
/// device list), and the compositor publishes those on its own frames, so a refused one is built again on the newer
/// batch. A call refused for any other reason is not retried: it fails the test.
fn call_on_plugin(
    queue: &gnoblin_wayland::TreeQueue,
    batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>,
    node: NodeId,
    method: &str,
    args: Vec<i64>,
    text: &str,
) {
    use gnoblin_render::transaction::{TreeOp, TreeTransaction};

    for _ in 0..100 {
        let base = batches
            .lock()
            .expect("the batch lock")
            .last()
            .map_or(0, |batch| batch.serial);
        let (sender, receiver) = std::sync::mpsc::channel();
        queue.submit(
            base,
            TreeTransaction::new(vec![TreeOp::TreeCall {
                node,
                method: method.to_owned(),
                args: args.clone(),
                token: 20,
                text: SecretText::new(text),
            }]),
            || true,
            move |_, result| {
                let _ = sender.send(result.map_err(|refusal| refusal.code));
            },
        );
        match receiver
            .recv_timeout(TIMEOUT)
            .expect("the plugin's transaction is answered")
        {
            Ok(_) => return,
            Err(gnoblin_render::transaction::Code::StaleBase) => thread::sleep(Duration::from_millis(10)),
            Err(code) => panic!("the plugin's {method} was refused: {code:?}"),
        }
    }
    panic!("the plugin's {method} stayed stale");
}

/// The plugin claims a chord, a swipe and a binding-only device on the compositor's seat, under ids 1, 2 and 3.
fn claim_everything_on(
    queue: &gnoblin_wayland::TreeQueue,
    batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>,
    seat: NodeId,
) {
    call_on_plugin(queue, batches, seat, "claim", vec![1], "<Super>Return");
    call_on_plugin(queue, batches, seat, "claim_gesture", vec![2, 3], "swipe");
    call_on_plugin(queue, batches, seat, "claim_device", vec![3], "Macro Pad");
}

#[test]
fn a_plugin_that_detaches_takes_its_chord_gesture_and_device_claims_with_it() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut client = Client::app(session.socket());
        let _window = client.map_window("org.gnoblin.Claims");
        session.focused_window();
        client.wait_for(|state| state.keyboard_enters == 1);
        let (_desk, pad) = announce_keyboards(session);
        let seat = compositor_seat(&batches);
        claim_everything_on(&queue, &batches, seat);

        // The claims hold: the chord and the swipe reach the plugin, and the pad types into nothing.
        press_claimed_chord(session);
        swipe_gesture(session, 3);
        key_on(session, pad, KEY_B, true);
        key_on(session, pad, KEY_B, false);
        assert_eq!(wait_for_chords(&batches, 2).len(), 2);
        assert_eq!(settled_gestures(&batches, 4).len(), 4);
        session.key(KEY_A, true);
        session.key(KEY_A, false);
        let state = client.wait_for(|state| state.key_edges.contains(&(KEY_A, false)));
        assert_eq!(
            state.key_edges,
            vec![
                (KEY_LEFTMETA, true),
                (KEY_LEFTMETA, false),
                (KEY_A, true),
                (KEY_A, false)
            ],
            "the client saw the chord's Super and then A: the chord's Return and the pad's B reached it never"
        );

        // The plugin goes. Its claims were on the compositor's seat, which stays, so they are released by the
        // detach and not by the seat's destruction.
        queue.reap_plugin_nodes(std::collections::BTreeSet::new);
        call_on_plugin(&queue, &batches, seat, "unclaim", vec![99], "");

        press_claimed_chord(session);
        swipe_gesture(session, 3);
        key_on(session, pad, KEY_B, true);
        key_on(session, pad, KEY_B, false);
        let state = client.wait_for(|state| state.key_edges.contains(&(KEY_B, false)));
        assert_eq!(
            edges_of(state, KEY_ENTER),
            vec![true, false],
            "the chord the gone plugin claimed reaches the client again"
        );
        assert_eq!(edges_of(state, KEY_B), vec![true, false], "the pad types again");
        thread::sleep(Duration::from_millis(200));
        assert_eq!(chord_events(&batches).len(), 2, "the gone plugin hears no more chords");
        assert_eq!(
            gesture_events(&batches).len(),
            4,
            "the gone plugin hears no more of a swipe"
        );
    });
}

#[test]
fn the_claims_of_a_plugin_that_replaces_another_survive_the_other_plugins_release() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let seat = compositor_seat(&batches);
        claim_everything_on(&queue, &batches, seat);

        // The first plugin detaches and the second claims in the same frame, so the frame sees the reap first and
        // the new claims after. The second plugin's claims are the ones that stand.
        queue.reap_plugin_nodes(std::collections::BTreeSet::new);
        claim_everything_on(&queue, &batches, seat);

        press_claimed_chord(session);
        swipe_gesture(session, 3);
        assert_eq!(
            wait_for_chords(&batches, 2).len(),
            2,
            "the replacement's chord claim stands"
        );
        assert_eq!(
            settled_gestures(&batches, 4).len(),
            4,
            "the replacement's swipe claim stands"
        );
    });
}

#[test]
fn a_detach_leaves_the_claims_on_a_seat_another_connection_owns() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut base = 0;
        claim_swipe_on_plugin(&queue, &mut base, 3);
        // The reap names the seat as an observer's: the observer's own claims are not the detached plugin's.
        queue.reap_plugin_nodes(|| std::collections::BTreeSet::from([CLAIM_SEAT]));
        call_on_plugin(&queue, &batches, CLAIM_SEAT, "unclaim", vec![99], "");
        swipe_gesture(session, 3);
        assert_eq!(
            settled_gestures(&batches, 4).len(),
            4,
            "the observer's seat still holds its claim"
        );
    });
}

#[test]
fn the_deleted_window_frame_global_is_not_advertised() {
    let session = Session::start();
    session.run(|session| {
        let client = Client::connect(session.socket());
        let names: Vec<String> = client
            .globals
            .contents()
            .clone_list()
            .iter()
            .map(|global| global.interface.clone())
            .collect();
        assert!(
            names.iter().any(|name| name == "wl_compositor"),
            "the registry lists the compositor: {names:?}"
        );
        assert!(
            !names.iter().any(|name| name.contains("window_frame")),
            "gnoblin_window_frame_v1 was deleted and must not be advertised: {names:?}"
        );
    });
}

// ---- Pointer chord claims -------------------------------------------------------------------------------------

/// `BTN_LEFT`, `BTN_RIGHT`, `BTN_MIDDLE` and `BTN_SIDE` from `linux/input-event-codes.h`.
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;
const BTN_SIDE: u32 = 0x113;

/// `KEY_LEFTSHIFT`.
const KEY_LEFTSHIFT: u32 = 42;

/// A pointer button edge from the session's virtual pointer.
fn button_edge(session: &Handle, button: u32, pressed: bool) {
    button_from(session, DeviceId::VIRTUAL, button, pressed);
}

/// One button edge from one pointer.
fn button_from(session: &Handle, device: DeviceId, button: u32, pressed: bool) {
    session.control.inject_input(InputEvent::PointerButton {
        device,
        button,
        pressed,
    });
}

/// The pointer chord events the plugin's mirror received, in order, with the seat they were for.
fn pointer_chord_events(
    batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>,
) -> Vec<(NodeId, gnoblin_wayland::PointerChordEvent)> {
    batches
        .lock()
        .expect("the batch lock")
        .iter()
        .flat_map(|batch| batch.events.iter())
        .filter_map(|event| match &event.event {
            gnoblin_wayland::TreeFrameInput::PointerChord(chord) => Some((event.node, chord.clone())),
            _ => None,
        })
        .collect()
}

/// Waits until `ready` holds for the pointer chord events the plugin has heard, and answers them.
fn wait_for_pointer_chords(
    batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>,
    what: &str,
    ready: impl Fn(&[(NodeId, gnoblin_wayland::PointerChordEvent)]) -> bool,
) -> Vec<(NodeId, gnoblin_wayland::PointerChordEvent)> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let heard = pointer_chord_events(batches);
        if ready(&heard) {
            return heard;
        }
        assert!(
            Instant::now() < deadline,
            "the plugin never heard {what}; it heard {heard:?}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// The phase, claim, button and modifiers of each event: what a drag without motion is made of.
fn drag_shape(events: &[(NodeId, gnoblin_wayland::PointerChordEvent)]) -> Vec<(&'static str, i64, u8, String)> {
    events
        .iter()
        .map(|(_, event)| (event.phase.as_str(), event.claim, event.button, event.modifiers.clone()))
        .collect()
}

fn shape(phase: &'static str, claim: i64, button: u8, modifiers: &str) -> (&'static str, i64, u8, String) {
    (phase, claim, button, modifiers.to_owned())
}

/// A session with a mapped, focused window and the pointer resting inside it: where a pointer chord is pressed.
struct PointerRig {
    client: Client,
    _window: Window,
    /// A point inside the window.
    at: Point,
    seat: NodeId,
}

impl PointerRig {
    fn start(session: &Handle, batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>) -> Self {
        let mut client = Client::app(session.socket());
        let window = client.map_window("org.gnoblin.Claims");
        let geometry = session.focused_window();
        client.wait_for(|state| state.keyboard_enters == 1);
        let at = Point::new(geometry.x + 100, geometry.y + 75);
        session.move_pointer(at);
        client.wait_for(|state| state.pointer_enters == 1);
        Self {
            client,
            _window: window,
            at,
            seat: compositor_seat(batches),
        }
    }

    /// A point `dx` and `dy` away from the one the drag started at.
    fn away(&self, dx: i32, dy: i32) -> Point {
        Point::new(self.at.x + dx, self.at.y + dy)
    }
}

/// The plugin claims `chord` as `id` on the compositor's seat. `grab` is the second argument a claim carries.
fn claim_chord(
    queue: &gnoblin_wayland::TreeQueue,
    batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>,
    seat: NodeId,
    id: i64,
    chord: &str,
) {
    call_on_plugin(queue, batches, seat, "claim", vec![id, 1], chord);
}

#[test]
fn a_claimed_pointer_chord_is_withheld_from_the_client_and_streamed_to_the_plugin() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = PointerRig::start(session, &batches);
        claim_chord(&queue, &batches, rig.seat, 1, "<Super>Button1");

        // A click that holds no Super is nobody's claim: it reaches the client and the plugin hears nothing.
        session.click(rig.at);
        let state = rig.client.wait_for(|state| state.pointer_button_edges.len() >= 2);
        assert_eq!(state.pointer_button_edges, vec![(BTN_LEFT, true), (BTN_LEFT, false)]);
        let motions = state.pointer_motions;

        // Super+Button1 and a drag across five places, then the release.
        session.key(KEY_LEFTMETA, true);
        button_edge(session, BTN_LEFT, true);
        for step in 1..=5 {
            session.move_pointer(rig.away(step * 6, step * 4));
        }
        let end = rig.away(30, 20);
        wait_for_pointer_chords(&batches, "an update at the last place", |events| {
            events.iter().any(|(_, event)| {
                event.phase == gnoblin_wayland::PointerChordPhase::Update
                    && (event.x, event.y) == (f64::from(end.x), f64::from(end.y))
            })
        });
        button_edge(session, BTN_LEFT, false);
        session.key(KEY_LEFTMETA, false);
        let heard = wait_for_pointer_chords(&batches, "the end of the drag", |events| {
            events
                .last()
                .is_some_and(|(_, event)| event.phase == gnoblin_wayland::PointerChordPhase::End)
        });

        // A click the claim does not take follows, so the client's state shows every edge before it was routed.
        session.click(rig.at);
        let state = rig.client.wait_for(|state| state.pointer_button_edges.len() >= 4);
        assert_eq!(
            state.pointer_button_edges,
            vec![(BTN_LEFT, true), (BTN_LEFT, false), (BTN_LEFT, true), (BTN_LEFT, false)],
            "the chord's press and release never reach the client"
        );
        assert!(
            state.pointer_motions <= motions + 2,
            "the client hears the end's refresh and the marker click's move, not the drag's five: {} then {}",
            motions,
            state.pointer_motions
        );

        // The plugin heard `start`, updates and `end`, all for claim 1 on its seat.
        assert!(heard.iter().all(|(node, event)| *node == rig.seat && event.claim == 1));
        let (_, start) = &heard[0];
        assert_eq!(start.phase, gnoblin_wayland::PointerChordPhase::Start);
        assert_eq!(
            (start.x, start.y, start.dx, start.dy),
            (f64::from(rig.at.x), f64::from(rig.at.y), 0.0, 0.0)
        );
        assert_eq!((start.button, start.modifiers.as_str()), (1, "<Super>"));
        let (_, last) = heard.last().expect("an end");
        assert_eq!(last.phase, gnoblin_wayland::PointerChordPhase::End);
        assert_eq!(
            (last.x, last.y, last.dx, last.dy),
            (f64::from(end.x), f64::from(end.y), 30.0, 20.0),
            "the end says where the drag ended and how far it came"
        );
        let middle = &heard[1..heard.len() - 1];
        assert!(!middle.is_empty(), "the motion was reported");
        assert!(middle.len() <= 5, "five moves are at most five updates: {middle:?}");
        for (_, update) in middle {
            assert_eq!(update.phase, gnoblin_wayland::PointerChordPhase::Update);
            assert_eq!(
                (update.dx, update.dy),
                (update.x - f64::from(rig.at.x), update.y - f64::from(rig.at.y)),
                "an update is measured from the press"
            );
        }
        let xs: Vec<f64> = middle.iter().map(|(_, update)| update.x).collect();
        assert!(xs.windows(2).all(|pair| pair[0] < pair[1]), "updates advance: {xs:?}");
    });
}

#[test]
fn each_claimed_button_is_withheld_and_reported_under_its_own_claim() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = PointerRig::start(session, &batches);
        claim_chord(&queue, &batches, rig.seat, 1, "<Super>Button1");
        claim_chord(&queue, &batches, rig.seat, 2, "<Super>Button3");
        claim_chord(&queue, &batches, rig.seat, 3, "Button8");

        // Super+left, Super+right, and then the bare back button with no Super held.
        session.key(KEY_LEFTMETA, true);
        for button in [BTN_LEFT, BTN_RIGHT] {
            button_edge(session, button, true);
            button_edge(session, button, false);
        }
        session.key(KEY_LEFTMETA, false);
        button_edge(session, BTN_SIDE, true);
        button_edge(session, BTN_SIDE, false);
        let heard = wait_for_pointer_chords(&batches, "three drags", |events| events.len() >= 6);

        assert_eq!(
            drag_shape(&heard),
            vec![
                shape("start", 1, 1, "<Super>"),
                shape("end", 1, 1, "<Super>"),
                shape("start", 2, 3, "<Super>"),
                shape("end", 2, 3, "<Super>"),
                shape("start", 3, 8, ""),
                shape("end", 3, 8, ""),
            ],
            "each button is its own claim, with the chord's button number and modifiers"
        );

        // Button2 with Super is nobody's claim, and neither is Button1 once Super is up: the marker clicks reach
        // the client, and the withheld buttons never did.
        session.key(KEY_LEFTMETA, true);
        button_edge(session, BTN_MIDDLE, true);
        button_edge(session, BTN_MIDDLE, false);
        session.key(KEY_LEFTMETA, false);
        session.click(rig.at);
        let state = rig.client.wait_for(|state| state.pointer_button_edges.len() >= 4);
        assert_eq!(
            state.pointer_button_edges,
            vec![
                (BTN_MIDDLE, true),
                (BTN_MIDDLE, false),
                (BTN_LEFT, true),
                (BTN_LEFT, false)
            ]
        );
        thread::sleep(Duration::from_millis(100));
        assert_eq!(
            pointer_chord_events(&batches).len(),
            6,
            "an unclaimed chord tells the plugin nothing"
        );
    });
}

#[test]
fn a_press_that_holds_other_modifiers_is_not_the_claims() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = PointerRig::start(session, &batches);
        claim_chord(&queue, &batches, rig.seat, 1, "<Super>Button1");

        // The chord's modifiers match exactly, as a keyboard chord's do: Shift as well is another chord.
        session.key(KEY_LEFTSHIFT, true);
        session.key(KEY_LEFTMETA, true);
        button_edge(session, BTN_LEFT, true);
        button_edge(session, BTN_LEFT, false);
        session.key(KEY_LEFTMETA, false);
        session.key(KEY_LEFTSHIFT, false);
        let state = rig.client.wait_for(|state| state.pointer_button_edges.len() >= 2);
        assert_eq!(state.pointer_button_edges, vec![(BTN_LEFT, true), (BTN_LEFT, false)]);
        thread::sleep(Duration::from_millis(100));
        assert!(
            pointer_chord_events(&batches).is_empty(),
            "Shift+Super+Button1 is not the claim"
        );
    });
}

#[test]
fn a_claimed_scroll_direction_is_withheld_from_the_client_and_each_turn_reaches_the_plugin() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = PointerRig::start(session, &batches);
        claim_chord(&queue, &batches, rig.seat, 1, "<Super>ScrollDown");

        // A notch down with no Super held is nobody's claim: the client scrolls and the plugin hears nothing.
        session.scroll(0, 120);
        let state = rig.client.wait_for(|state| !state.scrolls.is_empty());
        assert_eq!(state.scroll_steps, vec![(wl_pointer::Axis::VerticalScroll, 120)]);

        // With Super held: two notches down are the claim's, a notch up is not, and a diagonal turn gives the claim its
        // downward part and the client its sideways part.
        session.key(KEY_LEFTMETA, true);
        session.scroll(0, 120);
        session.scroll(0, 120);
        session.scroll(0, -120);
        session.scroll(-240, 120);
        session.key(KEY_LEFTMETA, false);
        let heard = wait_for_chords(&batches, 6);
        let state = rig.client.wait_for(|state| state.scroll_steps.len() >= 3);
        assert_eq!(
            state.scroll_steps,
            vec![
                (wl_pointer::Axis::VerticalScroll, 120),
                (wl_pointer::Axis::VerticalScroll, -120),
                (wl_pointer::Axis::HorizontalScroll, -240),
            ],
            "the client hears the unclaimed notches and none of the claimed ones"
        );
        let turn = |state| {
            (
                rig.seat,
                gnoblin_wayland::ChordEvent {
                    id: 1,
                    chord: "<Super>ScrollDown".to_owned(),
                    state,
                },
            )
        };
        let (press, release) = (
            turn(gnoblin_wayland::ChordState::Press),
            turn(gnoblin_wayland::ChordState::Release),
        );
        assert_eq!(
            heard,
            vec![
                press.clone(),
                release.clone(),
                press.clone(),
                release.clone(),
                press,
                release
            ],
            "each claimed turn is the chord's press and release on the chord signal"
        );

        // Super is up again: a notch down is the client's.
        session.scroll(0, 120);
        let state = rig.client.wait_for(|state| state.scroll_steps.len() >= 4);
        assert_eq!(state.scroll_steps[3], (wl_pointer::Axis::VerticalScroll, 120));
        thread::sleep(Duration::from_millis(100));
        assert_eq!(
            chord_events(&batches).len(),
            6,
            "an unclaimed turn tells the plugin nothing"
        );
    });
}

/// The chord event the plugin hears for the region claim `id` named `region`.
fn region_event(
    seat: NodeId,
    id: i64,
    region: &str,
    state: gnoblin_wayland::ChordState,
) -> (NodeId, gnoblin_wayland::ChordEvent) {
    (
        seat,
        gnoblin_wayland::ChordEvent {
            id,
            chord: region.to_owned(),
            state,
        },
    )
}

#[test]
fn a_claimed_corner_fires_when_the_pointer_arrives_and_lets_go_when_it_leaves() {
    use gnoblin_wayland::ChordState::{Press, Release};

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let rig = PointerRig::start(session, &batches);
        call_on_plugin(&queue, &batches, rig.seat, "claim_region", vec![1, 0], "top-left");

        // Along the top edge is not the corner; the corner itself fires at once.
        session.move_pointer(Point::new(300, 0));
        thread::sleep(Duration::from_millis(100));
        assert!(chord_events(&batches).is_empty(), "the top edge is not the corner");
        session.move_pointer(Point::new(0, 0));
        let heard = wait_for_chords(&batches, 1);
        assert_eq!(heard, vec![region_event(rig.seat, 1, "top-left", Press)]);

        // Leaving lets go, once; coming back presses again.
        session.move_pointer(rig.at);
        wait_for_chords(&batches, 2);
        session.move_pointer(rig.at);
        session.move_pointer(Point::new(0, 0));
        let heard = wait_for_chords(&batches, 3);
        assert_eq!(
            heard,
            vec![
                region_event(rig.seat, 1, "top-left", Press),
                region_event(rig.seat, 1, "top-left", Release),
                region_event(rig.seat, 1, "top-left", Press),
            ]
        );

        // Once the claim is gone, leaving and coming back tell the plugin nothing.
        call_on_plugin(&queue, &batches, rig.seat, "unclaim", vec![1], "");
        session.move_pointer(rig.at);
        session.move_pointer(Point::new(0, 0));
        session.move_pointer(rig.at);
        thread::sleep(Duration::from_millis(200));
        assert_eq!(
            chord_events(&batches).len(),
            3,
            "an unclaimed corner tells the plugin nothing"
        );
    });
}

#[test]
fn a_corner_claimed_while_the_pointer_rests_in_it_waits_for_the_pointer_to_come_back() {
    use gnoblin_wayland::ChordState::Press;

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let rig = PointerRig::start(session, &batches);
        // The pointer is in the corner before the claim (as it is when a session starts): the claim fires nothing.
        session.move_pointer(Point::new(0, 0));
        call_on_plugin(&queue, &batches, rig.seat, "claim_region", vec![1, 0], "top-left");
        thread::sleep(Duration::from_millis(200));
        session.move_pointer(Point::new(0, 0));
        thread::sleep(Duration::from_millis(100));
        assert!(
            chord_events(&batches).is_empty(),
            "a pointer that was already in the corner did not arrive there"
        );

        // Leaving and coming back fires it.
        session.move_pointer(rig.at);
        session.move_pointer(Point::new(0, 0));
        let heard = wait_for_chords(&batches, 1);
        assert_eq!(heard, vec![region_event(rig.seat, 1, "top-left", Press)]);
    });
}

#[test]
fn a_claimed_edge_waits_for_the_pointer_to_rest_for_its_dwell() {
    use gnoblin_wayland::ChordState::{Press, Release};

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let rig = PointerRig::start(session, &batches);
        call_on_plugin(&queue, &batches, rig.seat, "claim_region", vec![2, 300], "left");

        // A pass along the edge that leaves before the dwell is over fires nothing.
        session.move_pointer(Point::new(0, rig.at.y));
        thread::sleep(Duration::from_millis(50));
        session.move_pointer(rig.at);
        thread::sleep(Duration::from_millis(400));
        assert!(
            chord_events(&batches).is_empty(),
            "the pointer did not rest on the edge"
        );

        // Resting there fires once the dwell is over, with no further motion, and leaving lets go.
        let arrived = Instant::now();
        session.move_pointer(Point::new(0, rig.at.y));
        let heard = wait_for_chords(&batches, 1);
        assert!(
            arrived.elapsed() >= Duration::from_millis(300),
            "the press waited for the dwell: {:?}",
            arrived.elapsed()
        );
        assert_eq!(heard, vec![region_event(rig.seat, 2, "left", Press)]);
        session.move_pointer(rig.at);
        let heard = wait_for_chords(&batches, 2);
        assert_eq!(heard[1], region_event(rig.seat, 2, "left", Release));
    });
}

#[test]
fn a_competing_claim_of_the_chord_is_refused_and_the_first_holder_keeps_it() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let rig = PointerRig::start(session, &batches);
        claim_chord(&queue, &batches, rig.seat, 1, "<Super>Button1");
        // The second claim of the same chord for every device is refused as a keyboard claim is.
        claim_chord(&queue, &batches, rig.seat, 2, "<Super>Button1");

        session.key(KEY_LEFTMETA, true);
        button_edge(session, BTN_LEFT, true);
        button_edge(session, BTN_LEFT, false);
        let heard = wait_for_pointer_chords(&batches, "one drag", |events| events.len() >= 2);
        assert_eq!(
            drag_shape(&heard),
            vec![shape("start", 1, 1, "<Super>"), shape("end", 1, 1, "<Super>")],
            "the first claim is the holder"
        );

        // Giving up the refused id takes nothing from the holder.
        call_on_plugin(&queue, &batches, rig.seat, "unclaim", vec![2], "");
        button_edge(session, BTN_LEFT, true);
        button_edge(session, BTN_LEFT, false);
        let heard = wait_for_pointer_chords(&batches, "a second drag", |events| events.len() >= 4);
        assert_eq!(heard[2].1.claim, 1, "the holder still holds the chord");
        session.key(KEY_LEFTMETA, false);
    });
}

#[test]
fn a_chord_claimed_for_one_pointer_is_never_taken_from_the_other() {
    use gnoblin_backend::{DeviceInfo, DeviceKind};

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = PointerRig::start(session, &batches);
        let desk = DeviceId::new(1);
        let travel = DeviceId::new(2);
        for (id, name) in [(desk, "Desk Mouse"), (travel, "Travel Mouse")] {
            session.control.inject_input(InputEvent::DeviceAdded {
                device: DeviceInfo::new(id, name, DeviceKind::Mouse),
            });
        }
        claim_chord(&queue, &batches, rig.seat, 1, "Travel Mouse\n<Super>Button1");

        session.key(KEY_LEFTMETA, true);
        button_from(session, desk, BTN_LEFT, true);
        button_from(session, desk, BTN_LEFT, false);
        button_from(session, travel, BTN_LEFT, true);
        button_from(session, travel, BTN_LEFT, false);
        session.key(KEY_LEFTMETA, false);
        let heard = wait_for_pointer_chords(&batches, "the travel mouse's drag", |events| events.len() >= 2);
        let state = rig.client.wait_for(|state| state.pointer_button_edges.len() >= 2);
        assert_eq!(
            state.pointer_button_edges,
            vec![(BTN_LEFT, true), (BTN_LEFT, false)],
            "the desk mouse's click is the client's and the travel mouse's is the plugin's"
        );
        assert_eq!(
            drag_shape(&heard),
            vec![shape("start", 1, 1, "<Super>"), shape("end", 1, 1, "<Super>")]
        );
    });
}

#[test]
fn the_modifier_released_first_does_not_end_the_capture() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = PointerRig::start(session, &batches);
        claim_chord(&queue, &batches, rig.seat, 1, "<Super>Button1");

        session.key(KEY_LEFTMETA, true);
        button_edge(session, BTN_LEFT, true);
        wait_for_pointer_chords(&batches, "the start", |events| !events.is_empty());
        // Super is let go while the button is still held, and the drag goes on.
        session.key(KEY_LEFTMETA, false);
        let end = rig.away(40, 0);
        session.move_pointer(end);
        wait_for_pointer_chords(&batches, "an update after Super was let go", |events| {
            events.iter().any(|(_, event)| {
                event.phase == gnoblin_wayland::PointerChordPhase::Update && event.x == f64::from(end.x)
            })
        });
        button_edge(session, BTN_LEFT, false);
        let heard = wait_for_pointer_chords(&batches, "the end", |events| {
            events
                .last()
                .is_some_and(|(_, event)| event.phase == gnoblin_wayland::PointerChordPhase::End)
        });
        assert_eq!(
            heard.iter().filter(|(_, event)| event.phase.as_str() == "end").count(),
            1,
            "one end, whatever order the keys came up in"
        );

        session.click(rig.at);
        let state = rig.client.wait_for(|state| state.pointer_button_edges.len() >= 2);
        assert_eq!(
            state.pointer_button_edges,
            vec![(BTN_LEFT, true), (BTN_LEFT, false)],
            "only the marker click reached the client"
        );
    });
}

/// Starts a drag with Super+Button1 and waits for the plugin to hear its first update, so the capture is known to
/// be live and the motion before it is known to be reported. Returns where the pointer is.
fn begin_drag(session: &Handle, rig: &PointerRig, batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>) -> Point {
    session.key(KEY_LEFTMETA, true);
    button_edge(session, BTN_LEFT, true);
    let moved = rig.away(25, 15);
    session.move_pointer(moved);
    wait_for_pointer_chords(batches, "an update", |events| {
        events.iter().any(|(_, event)| {
            event.phase == gnoblin_wayland::PointerChordPhase::Update
                && (event.x, event.y) == (f64::from(moved.x), f64::from(moved.y))
        })
    });
    moved
}

/// The node of its own the following plugin moves as a drag goes.
const FOLLOWER: NodeId = NodeId::new(0x501);

/// One update the following plugin answered: where the pointer was, and how many loop turns the session had finished
/// when the update was published and when the plugin's answer to it was.
#[derive(Debug)]
struct Followed {
    x: f64,
    heard: u64,
    answered: u64,
}

/// A plugin that follows a drag, on its own thread as the plugin host is: every update it hears is answered by writing
/// the pointer's `x` to [`FOLLOWER`], one transaction in flight, and each answer it sees applied is reported.
fn follow(
    queue: &gnoblin_wayland::TreeQueue,
    received: &std::sync::mpsc::Receiver<(u64, gnoblin_wayland::TreeBatch)>,
    results: &std::sync::mpsc::Sender<Followed>,
) {
    use gnoblin_render::transaction::{TreeChange, TreeOp, TreeTransaction, TreeValue};
    use gnoblin_wayland::{PointerChordPhase, TreeFrameInput};

    let mut waiting: Option<(f64, u64)> = None;
    while let Ok((turns, batch)) = received.recv_timeout(TIMEOUT) {
        if let Some((x, heard)) = waiting {
            let applied = batch.changes.iter().any(|change| {
                matches!(change, TreeChange::Set { node, key, value: TreeValue::Double(value) }
                    if *node == FOLLOWER && key == "x" && *value == x)
            });
            if applied {
                waiting = None;
                if results
                    .send(Followed {
                        x,
                        heard,
                        answered: turns,
                    })
                    .is_err()
                {
                    return;
                }
            }
        }
        let update = batch.events.iter().rev().find_map(|event| match &event.event {
            TreeFrameInput::PointerChord(chord) if chord.phase == PointerChordPhase::Update => Some(chord.x),
            _ => None,
        });
        let Some(x) = update.filter(|_| waiting.is_none()) else {
            continue;
        };
        let (replied, reply) = std::sync::mpsc::channel();
        queue.submit(
            batch.serial,
            TreeTransaction::new(vec![TreeOp::Set {
                node: FOLLOWER,
                key: "x".to_owned(),
                value: TreeValue::Double(x),
                timing: None,
            }]),
            || true,
            move |_, result| {
                let _ = replied.send(result.is_ok());
            },
        );
        waiting = Some((x, turns));
        // The plugin host keeps one transaction in flight: the reply comes before the next batch is read.
        if reply.recv_timeout(TIMEOUT) != Ok(true) {
            return;
        }
    }
}

/// A plugin that moves something as a drag goes has its answer to each update drawn in the frame that told it of the
/// update: the frame waits for the answer instead of drawing without it and applying it on the next turn.
#[test]
fn a_plugins_answer_to_a_drag_update_lands_in_the_frame_that_published_the_update() {
    use gnoblin_render::transaction::{TreeOp, TreeTransaction};
    use gnoblin_wayland::{FrameStats, TreeBatch, TreeHooks, TreeQueue};

    let stats: Arc<std::sync::OnceLock<Arc<Mutex<FrameStats>>>> = Arc::default();
    let batches: Arc<Mutex<Vec<TreeBatch>>> = Arc::default();
    let (published, received) = std::sync::mpsc::channel::<(u64, TreeBatch)>();
    let queue = TreeQueue::default();
    let tree = TreeHooks {
        queue: queue.clone(),
        classes: Arc::new(ClaimClasses),
        publish: {
            let stats = Arc::clone(&stats);
            let batches = Arc::clone(&batches);
            Arc::new(move |batch: TreeBatch| {
                let turns = stats
                    .get()
                    .map_or(0, |stats| stats.lock().expect("the stats lock").iterations);
                batches.lock().expect("the batch lock").push(batch.clone());
                let _ = published.send((turns, batch));
            })
        },
        ..TreeHooks::default()
    };
    let session = Session::with_config(Config {
        tree,
        ..crate::stock::config()
    });
    assert!(stats.set(session.server.frames()).is_ok(), "the stats are set once");
    session.run(move |session| {
        let rig = PointerRig::start(session, &batches);
        let mut base = batches
            .lock()
            .expect("the batch lock")
            .last()
            .map_or(0, |batch| batch.serial);
        assert!(
            apply_on_plugin(
                &queue,
                &mut base,
                TreeTransaction::new(vec![TreeOp::New {
                    class: "node".to_owned(),
                    id: FOLLOWER,
                }]),
            ),
            "the plugin makes the node it moves"
        );
        claim_chord(&queue, &batches, rig.seat, 1, "<Super>Button1");
        let (results_sender, results) = std::sync::mpsc::channel();
        // The follower ends when the session does, with the hooks that feed it.
        let _follower = {
            let queue = queue.clone();
            thread::spawn(move || follow(&queue, &received, &results_sender))
        };

        session.key(KEY_LEFTMETA, true);
        button_edge(session, BTN_LEFT, true);
        let mut followed = Vec::new();
        for step in 1..=5 {
            let to = rig.away(step * 10, 0);
            session.move_pointer(to);
            let answer = results
                .recv_timeout(TIMEOUT)
                .expect("the plugin's answer to the update was applied");
            assert_eq!(answer.x, f64::from(to.x), "the answer follows the pointer");
            followed.push(answer);
        }
        button_edge(session, BTN_LEFT, false);
        session.key(KEY_LEFTMETA, false);

        for answer in &followed {
            assert_eq!(
                answer.answered, answer.heard,
                "the answer to the update at x {} was applied in the turn that published the update: {followed:?}",
                answer.x
            );
        }
    });
}

/// Finishes what a detached or unclaimed drag left behind and says what the client saw.
///
/// The button is released and Super let go, the pointer moves on, and a click the claim never held follows. The
/// client must see that click and nothing of the drag: not its press, not its release.
fn assert_the_client_never_sees_the_dragged_button(
    session: &Handle,
    rig: &mut PointerRig,
    batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>,
    heard: usize,
) {
    session.move_pointer(rig.away(60, 40));
    button_edge(session, BTN_LEFT, false);
    session.key(KEY_LEFTMETA, false);
    session.click(rig.at);
    let state = rig.client.wait_for(|state| state.pointer_button_edges.len() >= 2);
    assert_eq!(
        state.pointer_button_edges,
        vec![(BTN_LEFT, true), (BTN_LEFT, false)],
        "the client sees the click that followed and no release of a press it never saw"
    );
    thread::sleep(Duration::from_millis(150));
    assert_eq!(
        pointer_chord_events(batches).len(),
        heard,
        "nobody is told of the rest of the drag, `end` least of all"
    );
}

#[test]
fn a_plugin_that_detaches_mid_drag_leaves_no_capture_and_no_stuck_button() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = PointerRig::start(session, &batches);
        claim_chord(&queue, &batches, rig.seat, 1, "<Super>Button1");
        begin_drag(session, &rig, &batches);
        let heard = pointer_chord_events(&batches).len();

        // The plugin goes while the button is down. Its claims were on the compositor's seat, which stays, so the
        // detach releases them. A call after it makes the frame that applies the reap finish before the checks.
        queue.reap_plugin_nodes(std::collections::BTreeSet::new);
        call_on_plugin(&queue, &batches, rig.seat, "unclaim", vec![99], "");

        assert_the_client_never_sees_the_dragged_button(session, &mut rig, &batches, heard);
    });
}

#[test]
fn an_unclaim_mid_drag_ends_the_capture_without_telling_its_owner() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = PointerRig::start(session, &batches);
        claim_chord(&queue, &batches, rig.seat, 1, "<Super>Button1");
        begin_drag(session, &rig, &batches);
        let heard = pointer_chord_events(&batches).len();

        call_on_plugin(&queue, &batches, rig.seat, "unclaim", vec![1], "");

        assert_the_client_never_sees_the_dragged_button(session, &mut rig, &batches, heard);
    });
}

#[test]
fn a_lock_cancels_a_capture_in_progress() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let rig = PointerRig::start(session, &batches);
        claim_chord(&queue, &batches, rig.seat, 1, "<Super>Button1");
        begin_drag(session, &rig, &batches);

        let mut locker = Client::connect(session.socket());
        let manager: ext_session_lock_manager_v1::ExtSessionLockManagerV1 = locker
            .globals
            .bind(&locker.qh, 1..=1, ())
            .expect("the session advertises ext_session_lock_manager_v1");
        let _lock = manager.lock(&locker.qh, ());
        locker.wait_for(|state| state.lock_locked == 1);
        session.wait_for(|observation| observation.lock_state() == LockState::Locked);

        let heard = wait_for_pointer_chords(&batches, "the cancel", |events| {
            events
                .iter()
                .any(|(_, event)| event.phase == gnoblin_wayland::PointerChordPhase::Cancel)
        });
        button_edge(session, BTN_LEFT, false);
        session.key(KEY_LEFTMETA, false);
        thread::sleep(Duration::from_millis(200));
        let after = pointer_chord_events(&batches);
        assert_eq!(
            after.len(),
            heard.len(),
            "nothing follows the cancel, the release included"
        );
        let phases: Vec<&str> = after.iter().map(|(_, event)| event.phase.as_str()).collect();
        assert_eq!(
            phases.iter().filter(|phase| **phase == "cancel").count(),
            1,
            "one cancel: {phases:?}"
        );
        assert!(!phases.contains(&"end"), "a cancelled drag has no end: {phases:?}");
        assert_eq!(phases.last(), Some(&"cancel"));
    });
}

#[test]
fn a_locked_session_never_starts_a_capture_and_the_client_gets_the_press() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let rig = PointerRig::start(session, &batches);
        claim_chord(&queue, &batches, rig.seat, 1, "<Super>Button1");
        let mut locker = Client::connect(session.socket());
        let manager: ext_session_lock_manager_v1::ExtSessionLockManagerV1 = locker
            .globals
            .bind(&locker.qh, 1..=1, ())
            .expect("the session advertises ext_session_lock_manager_v1");
        let _lock = manager.lock(&locker.qh, ());
        locker.wait_for(|state| state.lock_locked == 1);
        session.wait_for(|observation| observation.lock_state() == LockState::Locked);

        session.key(KEY_LEFTMETA, true);
        button_edge(session, BTN_LEFT, true);
        session.move_pointer(rig.away(20, 20));
        button_edge(session, BTN_LEFT, false);
        session.key(KEY_LEFTMETA, false);
        thread::sleep(Duration::from_millis(200));
        assert!(
            pointer_chord_events(&batches).is_empty(),
            "a locked session does not start a pointer chord for the plugin"
        );
    });
}

#[test]
fn a_pointer_that_leaves_mid_drag_cancels_the_capture() {
    use gnoblin_backend::{DeviceInfo, DeviceKind};

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let rig = PointerRig::start(session, &batches);
        let mouse = DeviceId::new(4);
        session.control.inject_input(InputEvent::DeviceAdded {
            device: DeviceInfo::new(mouse, "Desk Mouse", DeviceKind::Mouse),
        });
        claim_chord(&queue, &batches, rig.seat, 1, "<Super>Button1");

        session.key(KEY_LEFTMETA, true);
        button_from(session, mouse, BTN_LEFT, true);
        wait_for_pointer_chords(&batches, "the start", |events| !events.is_empty());
        session.control.inject_input(InputEvent::DeviceRemoved { id: mouse });
        let heard = wait_for_pointer_chords(&batches, "the cancel", |events| {
            events
                .iter()
                .any(|(_, event)| event.phase == gnoblin_wayland::PointerChordPhase::Cancel)
        });
        let phases: Vec<&str> = heard.iter().map(|(_, event)| event.phase.as_str()).collect();
        assert_eq!(
            phases,
            ["start", "cancel"],
            "the release will never come, so the drag is over"
        );
        session.key(KEY_LEFTMETA, false);
    });
}

// ---- Seat input grabs and pointer button claims ---------------------------------------------------------------

/// The plugin's own node a grab is held by, and where it sits: a pointer grab is told the pointer in this node's space.
const GRAB_NODE: NodeId = NodeId::new(0x7101);
const GRAB_AT: (f64, f64) = (10.0, 20.0);

/// Applies `ops` as one transaction of the plugin's, built again on the newest batch when the compositor published
/// meanwhile. Any other refusal fails the test.
fn plugin_ops(
    queue: &gnoblin_wayland::TreeQueue,
    batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>,
    ops: Vec<gnoblin_render::transaction::TreeOp>,
) {
    use gnoblin_render::transaction::{Code, TreeTransaction};

    for _ in 0..100 {
        let base = batches
            .lock()
            .expect("the batch lock")
            .last()
            .map_or(0, |batch| batch.serial);
        let (sender, receiver) = std::sync::mpsc::channel();
        queue.submit(
            base,
            TreeTransaction::new(ops.clone()),
            || true,
            move |_, result| {
                let _ = sender.send(result.map_err(|refusal| refusal.code));
            },
        );
        match receiver
            .recv_timeout(TIMEOUT)
            .expect("the plugin's transaction is answered")
        {
            Ok(_) => return,
            Err(Code::StaleBase) => thread::sleep(Duration::from_millis(10)),
            Err(code) => panic!("the plugin's transaction was refused: {code:?}"),
        }
    }
    panic!("the plugin's transaction stayed stale");
}

/// The scope of the grab the compositor last published on `seat`: empty for none.
fn grab_scope(batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>, seat: NodeId) -> String {
    use gnoblin_render::transaction::{TreeChange, TreeValue};

    batches
        .lock()
        .expect("the batch lock")
        .iter()
        .flat_map(|batch| batch.changes.iter())
        .filter_map(|change| match change {
            TreeChange::Set {
                node,
                key,
                value: TreeValue::Text(scope),
            } if *node == seat && key == "grabbed" => Some(scope.clone()),
            _ => None,
        })
        .next_back()
        .unwrap_or_default()
}

/// Waits until the compositor has published `scope` as the seat's grab.
fn wait_grab(batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>, seat: NodeId, scope: &str) {
    let deadline = Instant::now() + TIMEOUT;
    while grab_scope(batches, seat) != scope {
        assert!(
            Instant::now() < deadline,
            "the seat's grab never became {scope:?}; it is {:?}",
            grab_scope(batches, seat)
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// One edge a plugin node was sent, as text: coordinates to two places, so that the arithmetic of a node's space does not
/// make a test depend on the last bit.
fn describe(input: &gnoblin_wayland::TreeInput) -> String {
    use gnoblin_wayland::TreeInput;

    match *input {
        TreeInput::Press { x, y, button } => format!("press {x:.2} {y:.2} {button:#x}"),
        TreeInput::Release { x, y, button } => format!("release {x:.2} {y:.2} {button:#x}"),
        TreeInput::Motion { x, y } => format!("motion {x:.2} {y:.2}"),
        TreeInput::Scroll { x, y, dx, dy } => format!("scroll {x:.2} {y:.2} {dx:.2} {dy:.2}"),
        TreeInput::Enter { x, y } => format!("enter {x:.2} {y:.2}"),
        TreeInput::Leave => "leave".to_owned(),
        TreeInput::Key { pressed, keysym } => {
            format!("key {} {:#x}", if pressed { "down" } else { "up" }, keysym.get())
        }
        TreeInput::Touch { slot, x, y, .. } => format!("{} {slot} {x:.2} {y:.2}", input.name()),
        TreeInput::Tablet {
            x, y, button, pressed, ..
        } => format!("{} {x:.2} {y:.2} {button:#x} {pressed}", input.name()),
    }
}

/// The pointer and key edges the plugin's `node` was sent, in order, as [`describe`] writes them.
fn node_inputs(batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>, node: NodeId) -> Vec<String> {
    batches
        .lock()
        .expect("the batch lock")
        .iter()
        .flat_map(|batch| batch.events.iter())
        .filter(|event| event.node == node)
        .filter_map(|event| match &event.event {
            gnoblin_wayland::TreeFrameInput::Input(input) => Some(describe(input)),
            _ => None,
        })
        .collect()
}

/// Waits until `node` has been sent `count` edges, and answers them.
fn wait_for_node_inputs(batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>, node: NodeId, count: usize) -> Vec<String> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let heard = node_inputs(batches, node);
        if heard.len() >= count {
            return heard;
        }
        assert!(
            Instant::now() < deadline,
            "the node never heard {count} edges; it heard {heard:?}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// One key edge of the plugin node's `key` event as [`describe`] writes it: whether it went down, and the keysym.
fn key_input(pressed: bool, symbol: u32) -> String {
    describe(&gnoblin_wayland::TreeInput::Key {
        pressed,
        keysym: gnoblin_types::Keysym::new(symbol),
    })
}

/// A press or release of `button` at `(x, y)` as [`describe`] writes it.
fn button_input(pressed: bool, (x, y): (f64, f64), button: u32) -> String {
    describe(&if pressed {
        gnoblin_wayland::TreeInput::Press { x, y, button }
    } else {
        gnoblin_wayland::TreeInput::Release { x, y, button }
    })
}

/// `a` and `b` as the default layout types them.
const KEYSYM_A: u32 = 0x61;
const KEYSYM_B: u32 = 0x62;

/// A session whose plugin holds the tree, with a mapped, focused window, the pointer resting inside it and a node of the
/// plugin's own to hold grabs.
struct GrabRig {
    client: Client,
    _window: Window,
    /// A point inside the window, where the pointer rests.
    at: Point,
    seat: NodeId,
}

impl GrabRig {
    fn start(
        session: &Handle,
        queue: &gnoblin_wayland::TreeQueue,
        batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>,
    ) -> Self {
        use gnoblin_render::transaction::{TreeOp, TreeValue};

        let mut client = Client::app(session.socket());
        let window = client.map_window("org.gnoblin.Claims");
        let geometry = session.focused_window();
        client.wait_for(|state| state.keyboard_enters == 1);
        let at = Point::new(geometry.x + 100, geometry.y + 75);
        session.move_pointer(at);
        client.wait_for(|state| state.pointer_enters == 1);
        // The plugin takes the tree after the window is placed, so the window stays where the fallback put it.
        queue.read(|scene, _| scene.set_holder_attached(true));
        let seat = compositor_seat(batches);
        let set = |key: &str, value: f64| TreeOp::Set {
            node: GRAB_NODE,
            key: key.to_owned(),
            value: TreeValue::Double(value),
            timing: None,
        };
        plugin_ops(
            queue,
            batches,
            vec![
                TreeOp::New {
                    class: "node".to_owned(),
                    id: GRAB_NODE,
                },
                set("x", GRAB_AT.0),
                set("y", GRAB_AT.1),
                set("width", 50.0),
                set("height", 50.0),
            ],
        );
        Self {
            client,
            _window: window,
            at,
            seat,
        }
    }

    /// The plugin takes `scope` as grab `id` for its node.
    fn grab(
        &self,
        queue: &gnoblin_wayland::TreeQueue,
        batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>,
        id: i64,
        scope: &str,
    ) {
        call_on_plugin(
            queue,
            batches,
            self.seat,
            "grab",
            vec![id, GRAB_NODE.get() as i64],
            scope,
        );
    }

    /// The pointer's place in the grab node's space.
    fn local(&self) -> (f64, f64) {
        (f64::from(self.at.x) - GRAB_AT.0, f64::from(self.at.y) - GRAB_AT.1)
    }
}

/// A session that locks: `ext-session-lock-v1` from a client of its own, held until the returned values drop.
fn lock_session(
    session: &Handle,
) -> (
    Client,
    ext_session_lock_manager_v1::ExtSessionLockManagerV1,
    ext_session_lock_v1::ExtSessionLockV1,
) {
    let mut locker = Client::connect(session.socket());
    let manager: ext_session_lock_manager_v1::ExtSessionLockManagerV1 = locker
        .globals
        .bind(&locker.qh, 1..=1, ())
        .expect("the session advertises ext_session_lock_manager_v1");
    let lock = manager.lock(&locker.qh, ());
    locker.wait_for(|state| state.lock_locked == 1);
    session.wait_for(|observation| observation.lock_state() == LockState::Locked);
    (locker, manager, lock)
}

#[test]
fn a_keyboard_grab_sends_every_key_to_its_node_and_none_to_the_client_until_it_ends() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = GrabRig::start(session, &queue, &batches);
        rig.grab(&queue, &batches, 1, "keyboard");
        wait_grab(&batches, rig.seat, "keyboard");

        session.key(KEY_A, true);
        session.key(KEY_A, false);
        assert_eq!(
            wait_for_node_inputs(&batches, GRAB_NODE, 2),
            [key_input(true, KEYSYM_A), key_input(false, KEYSYM_A)],
            "the node hears the key's press and release, as the keysym the layout makes of it"
        );

        call_on_plugin(&queue, &batches, rig.seat, "ungrab", vec![1], "");
        wait_grab(&batches, rig.seat, "");
        session.key(KEY_B, true);
        session.key(KEY_B, false);
        let state = rig.client.wait_for(|state| state.key_edges.len() >= 2);
        assert_eq!(
            state.key_edges,
            vec![(KEY_B, true), (KEY_B, false)],
            "the client heard nothing of the grabbed key and gets the next one"
        );
        assert_eq!(
            node_inputs(&batches, GRAB_NODE).len(),
            2,
            "the node hears no key after the grab"
        );
    });
}

#[test]
fn a_pointer_grab_sends_buttons_motion_and_the_wheel_to_its_node_in_its_own_space() {
    use gnoblin_wayland::TreeInput;

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = GrabRig::start(session, &queue, &batches);
        rig.grab(&queue, &batches, 1, "pointer");
        wait_grab(&batches, rig.seat, "pointer");
        rig.client.wait_for(|state| state.pointer_leaves == 1);
        let motions = rig.client.state.pointer_motions;

        let (x, y) = rig.local();
        button_edge(session, BTN_LEFT, true);
        button_edge(session, BTN_LEFT, false);
        assert_eq!(
            wait_for_node_inputs(&batches, GRAB_NODE, 2),
            [
                button_input(true, (x, y), BTN_LEFT),
                button_input(false, (x, y), BTN_LEFT)
            ],
            "the node hears the click in its own space, though the pointer is nowhere near it"
        );

        session.move_pointer_by(5, 3);
        session.scroll(0, 120);
        let heard = wait_for_node_inputs(&batches, GRAB_NODE, 4);
        assert_eq!(
            heard[2..],
            [
                describe(&TreeInput::Motion { x: x + 5.0, y: y + 3.0 }),
                describe(&TreeInput::Scroll {
                    x: x + 5.0,
                    y: y + 3.0,
                    dx: 0.0,
                    dy: 15.0
                })
            ],
            "the pointer's motion and the wheel go to the node wherever the pointer is"
        );

        call_on_plugin(&queue, &batches, rig.seat, "ungrab", vec![1], "");
        wait_grab(&batches, rig.seat, "");
        let state = rig.client.wait_for(|state| state.pointer_enters == 2);
        assert!(
            state.pointer_button_edges.is_empty() && state.scrolls.is_empty(),
            "the client heard no button and no wheel while the plugin held the pointer: {state:?}"
        );
        assert_eq!(state.pointer_motions, motions, "nor any motion");
        session.click(rig.at);
        let state = rig.client.wait_for(|state| state.pointer_button_edges.len() >= 2);
        assert_eq!(
            state.pointer_button_edges,
            vec![(BTN_LEFT, true), (BTN_LEFT, false)],
            "the pointer is the client's again"
        );
    });
}

#[test]
fn a_grab_of_both_takes_the_keys_and_the_buttons() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = GrabRig::start(session, &queue, &batches);
        rig.grab(&queue, &batches, 1, "both");
        wait_grab(&batches, rig.seat, "both");
        session.key(KEY_A, true);
        button_edge(session, BTN_RIGHT, true);
        let heard = wait_for_node_inputs(&batches, GRAB_NODE, 2);
        assert_eq!(
            heard,
            [key_input(true, KEYSYM_A), button_input(true, rig.local(), BTN_RIGHT)]
        );
        // Both releases are the grab's: the client never saw either press.
        session.key(KEY_A, false);
        button_edge(session, BTN_RIGHT, false);
        wait_for_node_inputs(&batches, GRAB_NODE, 4);
        call_on_plugin(&queue, &batches, rig.seat, "ungrab", vec![1], "");
        wait_grab(&batches, rig.seat, "");
        session.key(KEY_B, true);
        session.key(KEY_B, false);
        let state = rig.client.wait_for(|state| state.key_edges.len() >= 2);
        assert_eq!(state.key_edges, vec![(KEY_B, true), (KEY_B, false)]);
        assert!(state.pointer_button_edges.is_empty(), "{state:?}");
    });
}

#[test]
fn a_second_grab_is_refused_and_the_first_stands() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = GrabRig::start(session, &queue, &batches);
        rig.grab(&queue, &batches, 1, "keyboard");
        wait_grab(&batches, rig.seat, "keyboard");

        rig.grab(&queue, &batches, 2, "pointer");
        // The click is the client's: the pointer was not taken, and the keyboard still is.
        session.click(rig.at);
        let state = rig.client.wait_for(|state| state.pointer_button_edges.len() >= 2);
        assert_eq!(state.pointer_button_edges, vec![(BTN_LEFT, true), (BTN_LEFT, false)]);
        assert_eq!(grab_scope(&batches, rig.seat), "keyboard");
        session.key(KEY_A, true);
        assert_eq!(
            wait_for_node_inputs(&batches, GRAB_NODE, 1),
            [key_input(true, KEYSYM_A)],
            "the first grab still holds the keys"
        );
    });
}

#[test]
fn a_grab_for_a_node_that_is_not_the_plugins_or_with_no_such_scope_is_refused() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = GrabRig::start(session, &queue, &batches);
        // A node that is not there, the compositor's own seat node, and a scope that is nothing.
        call_on_plugin(&queue, &batches, rig.seat, "grab", vec![1, 0xdead], "keyboard");
        call_on_plugin(
            &queue,
            &batches,
            rig.seat,
            "grab",
            vec![2, rig.seat.get() as i64],
            "keyboard",
        );
        rig.grab(&queue, &batches, 3, "everything");

        session.key(KEY_B, true);
        session.key(KEY_B, false);
        let state = rig.client.wait_for(|state| state.key_edges.len() >= 2);
        assert_eq!(
            state.key_edges,
            vec![(KEY_B, true), (KEY_B, false)],
            "no grab took the keys"
        );
        assert_eq!(grab_scope(&batches, rig.seat), "");
        assert!(node_inputs(&batches, GRAB_NODE).is_empty());
    });
}

#[test]
fn a_grab_on_a_seat_that_is_not_the_main_seat_is_refused() {
    use gnoblin_render::transaction::TreeOp;

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = GrabRig::start(session, &queue, &batches);
        plugin_ops(
            &queue,
            &batches,
            vec![TreeOp::New {
                class: "seat".to_owned(),
                id: CLAIM_SEAT,
            }],
        );
        call_on_plugin(
            &queue,
            &batches,
            CLAIM_SEAT,
            "grab",
            vec![1, GRAB_NODE.get() as i64],
            "keyboard",
        );
        session.key(KEY_B, true);
        session.key(KEY_B, false);
        let state = rig.client.wait_for(|state| state.key_edges.len() >= 2);
        assert_eq!(state.key_edges, vec![(KEY_B, true), (KEY_B, false)]);
        assert!(node_inputs(&batches, GRAB_NODE).is_empty(), "the node heard nothing");
    });
}

#[test]
fn a_grab_does_not_take_the_release_of_a_key_that_was_already_down() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = GrabRig::start(session, &queue, &batches);
        session.key(KEY_A, true);
        rig.client.wait_for(|state| !state.key_edges.is_empty());
        rig.grab(&queue, &batches, 1, "keyboard");
        wait_grab(&batches, rig.seat, "keyboard");

        session.key(KEY_A, false);
        session.key(KEY_B, true);
        session.key(KEY_B, false);
        assert_eq!(
            wait_for_node_inputs(&batches, GRAB_NODE, 2),
            [key_input(true, KEYSYM_B), key_input(false, KEYSYM_B)],
            "the node hears the key pressed under the grab and not the release of the one pressed before it"
        );
        let state = rig.client.wait_for(|state| state.key_edges.len() >= 2);
        assert_eq!(
            state.key_edges,
            vec![(KEY_A, true), (KEY_A, false)],
            "the client's key is released: it is never left down"
        );
    });
}

#[test]
fn a_button_the_grab_took_is_released_to_nobody_when_the_grab_has_ended() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = GrabRig::start(session, &queue, &batches);
        rig.grab(&queue, &batches, 1, "pointer");
        wait_grab(&batches, rig.seat, "pointer");
        button_edge(session, BTN_LEFT, true);
        wait_for_node_inputs(&batches, GRAB_NODE, 1);

        call_on_plugin(&queue, &batches, rig.seat, "ungrab", vec![1], "");
        wait_grab(&batches, rig.seat, "");
        button_edge(session, BTN_LEFT, false);

        // A click the client does hear follows, so its state shows every edge before it was routed.
        session.click(rig.at);
        let state = rig.client.wait_for(|state| state.pointer_button_edges.len() >= 2);
        assert_eq!(
            state.pointer_button_edges,
            vec![(BTN_LEFT, true), (BTN_LEFT, false)],
            "the client saw no release of a press it never saw"
        );
        assert_eq!(
            node_inputs(&batches, GRAB_NODE).len(),
            1,
            "the ended grab's node is told no more"
        );
    });
}

#[test]
fn a_grab_ends_with_its_node() {
    use gnoblin_render::transaction::TreeOp;

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = GrabRig::start(session, &queue, &batches);
        rig.grab(&queue, &batches, 1, "both");
        wait_grab(&batches, rig.seat, "both");
        plugin_ops(&queue, &batches, vec![TreeOp::Destroy { node: GRAB_NODE }]);

        session.key(KEY_B, true);
        session.key(KEY_B, false);
        let state = rig.client.wait_for(|state| state.key_edges.len() >= 2);
        assert_eq!(
            state.key_edges,
            vec![(KEY_B, true), (KEY_B, false)],
            "a seat whose input went into a node that is gone would be dead"
        );
        wait_grab(&batches, rig.seat, "");
        session.click(rig.at);
        let state = rig.client.wait_for(|state| state.pointer_button_edges.len() >= 2);
        assert_eq!(state.pointer_button_edges, vec![(BTN_LEFT, true), (BTN_LEFT, false)]);
    });
}

#[test]
fn a_plugin_that_detaches_gives_the_grab_back() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = GrabRig::start(session, &queue, &batches);
        rig.grab(&queue, &batches, 1, "both");
        wait_grab(&batches, rig.seat, "both");

        // The plugin goes. The call after it makes the frame that applies the reap finish before the checks.
        queue.reap_plugin_nodes(std::collections::BTreeSet::new);
        call_on_plugin(&queue, &batches, rig.seat, "unclaim", vec![99], "");
        wait_grab(&batches, rig.seat, "");

        session.key(KEY_B, true);
        session.key(KEY_B, false);
        let state = rig.client.wait_for(|state| state.key_edges.len() >= 2);
        assert_eq!(state.key_edges, vec![(KEY_B, true), (KEY_B, false)]);
    });
}

#[test]
fn a_grab_is_refused_while_locked_and_ends_when_the_session_locks() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let rig = GrabRig::start(session, &queue, &batches);
        rig.grab(&queue, &batches, 1, "both");
        wait_grab(&batches, rig.seat, "both");

        let _locker = lock_session(session);
        wait_grab(&batches, rig.seat, "");

        // A grab asked for while the session is locked is not given, and its node hears nothing of the keys.
        let heard = node_inputs(&batches, GRAB_NODE).len();
        rig.grab(&queue, &batches, 2, "both");
        session.key(KEY_A, true);
        session.key(KEY_A, false);
        thread::sleep(Duration::from_millis(200));
        assert_eq!(grab_scope(&batches, rig.seat), "");
        assert_eq!(
            node_inputs(&batches, GRAB_NODE).len(),
            heard,
            "a locked session's input is the lock's"
        );
    });
}

#[test]
fn a_session_that_unlocks_leaves_no_grab_behind() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = GrabRig::start(session, &queue, &batches);
        rig.grab(&queue, &batches, 1, "keyboard");
        wait_grab(&batches, rig.seat, "keyboard");
        let (mut locker, _manager, lock) = lock_session(session);
        wait_grab(&batches, rig.seat, "");
        lock.unlock_and_destroy();
        locker.roundtrip();
        session.wait_for(|observation| observation.lock_state() == LockState::Unlocked);

        session.key(KEY_B, true);
        session.key(KEY_B, false);
        let state = rig.client.wait_for(|state| state.key_edges.len() >= 2);
        assert_eq!(
            state.key_edges,
            vec![(KEY_B, true), (KEY_B, false)],
            "the grab did not come back"
        );
    });
}

/// The pointer button events the plugin's mirror received, in order, with the seat they were for.
fn pointer_button_events(
    batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>,
) -> Vec<(NodeId, gnoblin_wayland::PointerButtonEvent)> {
    batches
        .lock()
        .expect("the batch lock")
        .iter()
        .flat_map(|batch| batch.events.iter())
        .filter_map(|event| match &event.event {
            gnoblin_wayland::TreeFrameInput::PointerButton(button) => Some((event.node, button.clone())),
            _ => None,
        })
        .collect()
}

/// Waits until the plugin has heard `count` button events, and answers them.
fn wait_for_pointer_buttons(
    batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>,
    count: usize,
) -> Vec<(NodeId, gnoblin_wayland::PointerButtonEvent)> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let heard = pointer_button_events(batches);
        if heard.len() >= count {
            return heard;
        }
        assert!(
            Instant::now() < deadline,
            "the plugin never heard {count} pointer buttons; it heard {heard:?}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// Two mice the seat knows: a pad of side buttons and the desk mouse.
fn announce_mice(session: &Handle) -> (DeviceId, DeviceId) {
    use gnoblin_backend::{DeviceInfo, DeviceKind};

    let (pad, desk) = (DeviceId::new(4), DeviceId::new(5));
    for (id, name) in [(pad, "Side Pad"), (desk, "Desk Mouse")] {
        session.control.inject_input(InputEvent::DeviceAdded {
            device: DeviceInfo::new(id, name, DeviceKind::Mouse),
        });
    }
    (pad, desk)
}

#[test]
fn a_claimed_pointers_every_button_reaches_the_plugin_and_no_client() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = PointerRig::start(session, &batches);
        let (pad, desk) = announce_mice(session);
        call_on_plugin(&queue, &batches, rig.seat, "claim_pointer", vec![1], "Side Pad");

        // The side button, and the ordinary left button that no chord could claim without a modifier.
        button_from(session, pad, BTN_SIDE, true);
        button_from(session, pad, BTN_SIDE, false);
        button_from(session, pad, BTN_LEFT, true);
        button_from(session, pad, BTN_LEFT, false);
        let heard = wait_for_pointer_buttons(&batches, 4);
        let edges: Vec<(i64, u32, bool)> = heard
            .iter()
            .map(|(node, event)| {
                assert_eq!(*node, rig.seat, "the claim's owner hears it on its seat");
                (event.claim, event.button, event.pressed)
            })
            .collect();
        assert_eq!(
            edges,
            [
                (1, BTN_SIDE, true),
                (1, BTN_SIDE, false),
                (1, BTN_LEFT, true),
                (1, BTN_LEFT, false)
            ]
        );

        // The desk mouse is not the pad: its click is the client's, and is the only one the client hears.
        button_from(session, desk, BTN_LEFT, true);
        button_from(session, desk, BTN_LEFT, false);
        let state = rig.client.wait_for(|state| state.pointer_button_edges.len() >= 2);
        assert_eq!(
            state.pointer_button_edges,
            vec![(BTN_LEFT, true), (BTN_LEFT, false)],
            "only the desk mouse's click reached the client"
        );
        assert_eq!(
            pointer_button_events(&batches).len(),
            4,
            "and the plugin heard nothing of it"
        );
    });
}

#[test]
fn a_released_pointer_claim_gives_the_buttons_back_and_withholds_a_release_it_took_the_press_of() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = PointerRig::start(session, &batches);
        let (pad, _desk) = announce_mice(session);
        call_on_plugin(&queue, &batches, rig.seat, "claim_pointer", vec![1], "Side Pad");
        button_from(session, pad, BTN_LEFT, true);
        wait_for_pointer_buttons(&batches, 1);

        call_on_plugin(&queue, &batches, rig.seat, "unclaim", vec![1], "");
        button_from(session, pad, BTN_LEFT, false);
        // The press was the claim's, so its release is withheld from the client, which never saw the press, and the
        // owner, whose claim is gone, is not told of it. A click that is the client's now follows.
        button_from(session, pad, BTN_LEFT, true);
        button_from(session, pad, BTN_LEFT, false);
        let state = rig.client.wait_for(|state| state.pointer_button_edges.len() >= 2);
        assert_eq!(
            state.pointer_button_edges,
            vec![(BTN_LEFT, true), (BTN_LEFT, false)],
            "the client saw the click that came after the claim, and no release before it"
        );
        assert_eq!(
            pointer_button_events(&batches).len(),
            1,
            "the owner heard the press and nothing after the claim"
        );
    });
}

#[test]
fn a_press_while_the_session_is_locked_is_not_a_pointer_claims() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let rig = PointerRig::start(session, &batches);
        let (pad, _desk) = announce_mice(session);
        call_on_plugin(&queue, &batches, rig.seat, "claim_pointer", vec![1], "Side Pad");
        let _locker = lock_session(session);

        button_from(session, pad, BTN_LEFT, true);
        button_from(session, pad, BTN_LEFT, false);
        thread::sleep(Duration::from_millis(200));
        assert!(
            pointer_button_events(&batches).is_empty(),
            "a locked session's buttons are the lock's, not a claim's"
        );
    });
}

#[test]
fn a_pointer_that_leaves_while_its_button_is_held_tells_the_owner_it_was_released() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let rig = PointerRig::start(session, &batches);
        let (pad, _desk) = announce_mice(session);
        call_on_plugin(&queue, &batches, rig.seat, "claim_pointer", vec![1], "Side Pad");
        button_from(session, pad, BTN_SIDE, true);
        wait_for_pointer_buttons(&batches, 1);
        session.control.inject_input(InputEvent::DeviceRemoved { id: pad });
        let heard = wait_for_pointer_buttons(&batches, 2);
        assert_eq!(
            heard
                .iter()
                .map(|(_, event)| (event.button, event.pressed))
                .collect::<Vec<_>>(),
            [(BTN_SIDE, true), (BTN_SIDE, false)],
            "the release will never come, so the owner is not left holding the button"
        );
    });
}

#[test]
fn a_touch_grab_takes_the_points_that_go_down_while_it_holds_and_leaves_the_pointer() {
    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = GrabRig::start(session, &queue, &batches);
        rig.client.touch_device();
        rig.grab(&queue, &batches, 1, "touch");
        wait_grab(&batches, rig.seat, "touch");

        let (x, y) = rig.local();
        session.touch(0, rig.at, TouchPhase::Down);
        session.touch(0, Point::new(rig.at.x + 4, rig.at.y + 2), TouchPhase::Motion);
        session.touch(0, Point::new(rig.at.x + 4, rig.at.y + 2), TouchPhase::Up);
        assert_eq!(
            wait_for_node_inputs(&batches, GRAB_NODE, 3),
            [
                format!("touch_down 0 {x:.2} {y:.2}"),
                format!("touch_motion 0 {:.2} {:.2}", x + 4.0, y + 2.0),
                format!("touch_up 0 {:.2} {:.2}", x + 4.0, y + 2.0),
            ],
            "the node hears the point in its own space, though it went down on the window"
        );
        assert_eq!(
            rig.client.state.pointer_leaves, 0,
            "a touch grab leaves the pointer with its client"
        );

        call_on_plugin(&queue, &batches, rig.seat, "ungrab", vec![1], "");
        wait_grab(&batches, rig.seat, "");
        session.touch(1, rig.at, TouchPhase::Down);
        session.touch(1, rig.at, TouchPhase::Up);
        let state = rig.client.wait_for(|state| !state.touch_downs.is_empty());
        assert_eq!(
            state.touch_downs.len(),
            1,
            "the client heard none of the grabbed point and gets the next one"
        );
        assert_eq!(state.touch_cancels, 0);
        assert_eq!(
            node_inputs(&batches, GRAB_NODE).len(),
            3,
            "the node hears no touch after the grab"
        );
    });
}

#[test]
fn a_tablet_grab_takes_a_tool_that_comes_near_while_it_holds_until_it_leaves() {
    use gnoblin_backend::tablet::{TabletAxes, TabletEvent, TabletTool};
    use gnoblin_types::PointF;

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = GrabRig::start(session, &queue, &batches);
        rig.grab(&queue, &batches, 1, "pointer+tablet");
        wait_grab(&batches, rig.seat, "pointer+tablet");

        let pen = TabletTool::pen(7);
        let device = DeviceId::VIRTUAL;
        let at = PointF::new(f64::from(rig.at.x), f64::from(rig.at.y));
        let moved = PointF::new(at.x + 6.0, at.y);
        let (x, y) = rig.local();
        session.tablet(|output| TabletEvent::ToolIn {
            device,
            output,
            tool: pen,
            position: at,
            axes: TabletAxes::default(),
        });
        session.tablet(|output| TabletEvent::ToolMotion {
            device,
            output,
            tool: pen,
            position: moved,
            axes: TabletAxes::default(),
        });
        session.tablet(|_| TabletEvent::ToolTip {
            device,
            tool: pen,
            down: true,
        });
        session.tablet(|_| TabletEvent::ToolButton {
            device,
            tool: pen,
            button: 0x14b,
            pressed: true,
        });
        session.tablet(|_| TabletEvent::ToolTip {
            device,
            tool: pen,
            down: false,
        });
        session.tablet(|_| TabletEvent::ToolOut { device, tool: pen });
        let (mx, my) = (x + 6.0, y);
        assert_eq!(
            wait_for_node_inputs(&batches, GRAB_NODE, 6),
            [
                format!("tablet_in {x:.2} {y:.2} 0x0 false"),
                format!("tablet_motion {mx:.2} {my:.2} 0x0 false"),
                format!("tablet_down {mx:.2} {my:.2} 0x0 true"),
                format!("tablet_button {mx:.2} {my:.2} 0x14b true"),
                format!("tablet_up {mx:.2} {my:.2} 0x0 false"),
                format!("tablet_out {mx:.2} {my:.2} 0x0 false"),
            ],
            "the node hears the tool's proximity, motion, tip and button in its own space"
        );

        // A pad is never the grab's, and a tool that came near before the grab is not either.
        session.tablet(|_| TabletEvent::PadButton {
            device,
            button: 0,
            pressed: true,
        });
        call_on_plugin(&queue, &batches, rig.seat, "ungrab", vec![1], "");
        wait_grab(&batches, rig.seat, "");
        session.tablet(|output| TabletEvent::ToolIn {
            device,
            output,
            tool: pen,
            position: at,
            axes: TabletAxes::default(),
        });
        session.tablet(|_| TabletEvent::ToolOut { device, tool: pen });
        // The keys come after the tablet events on the same input queue: once the client has them, the seat has routed those.
        session.key(KEY_A, true);
        session.key(KEY_A, false);
        rig.client.wait_for(|state| state.key_edges.len() >= 2);
        assert_eq!(
            node_inputs(&batches, GRAB_NODE).len(),
            6,
            "the node hears no tablet event after the grab"
        );
    });
}

/// The observed copies of the seat's input `seat` was sent, in order.
fn observed(batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>, seat: NodeId) -> Vec<gnoblin_wayland::ObservedInput> {
    batches
        .lock()
        .expect("the batch lock")
        .iter()
        .flat_map(|batch| batch.events.iter())
        .filter(|event| event.node == seat)
        .filter_map(|event| match event.event {
            gnoblin_wayland::TreeFrameInput::Observed(observed) => Some(observed),
            _ => None,
        })
        .collect()
}

/// Waits until `seat` has been sent an observation `done` accepts, and returns every observation so far.
fn wait_observed(
    batches: &Mutex<Vec<gnoblin_wayland::TreeBatch>>,
    seat: NodeId,
    done: impl Fn(&[gnoblin_wayland::ObservedInput]) -> bool,
) -> Vec<gnoblin_wayland::ObservedInput> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let heard = observed(batches, seat);
        if done(&heard) {
            return heard;
        }
        assert!(
            Instant::now() < deadline,
            "the seat never heard the observation; it heard {heard:?}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn an_observation_hears_the_seats_input_takes_none_of_it_and_names_no_key_while_locked() {
    use gnoblin_wayland::ObservedInput;

    let (queue, batches, config) = claim_session();
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = GrabRig::start(session, &queue, &batches);
        call_on_plugin(
            &queue,
            &batches,
            rig.seat,
            "observe",
            vec![1],
            "keys+buttons+motion+scroll",
        );

        session.key(KEY_A, true);
        session.key(KEY_A, false);
        let state = rig.client.wait_for(|state| state.key_edges.len() >= 2);
        assert_eq!(
            state.key_edges,
            vec![(KEY_A, true), (KEY_A, false)],
            "the client still has the keys"
        );
        button_edge(session, BTN_LEFT, true);
        button_edge(session, BTN_LEFT, false);
        session.move_pointer_by(5, 3);
        session.move_pointer_by(5, 3);
        session.scroll(0, 120);
        session.scroll(0, 120);
        let (x, y) = (f64::from(rig.at.x), f64::from(rig.at.y));
        let heard = wait_observed(&batches, rig.seat, |heard| {
            heard
                .iter()
                .filter_map(|observed| match *observed {
                    ObservedInput::Scroll { dy, .. } => Some(dy),
                    _ => None,
                })
                .sum::<f64>()
                >= 30.0
        });
        let keysym = |symbol: u32| Some(gnoblin_types::Keysym::new(symbol));
        assert_eq!(
            heard[..4],
            [
                ObservedInput::Key {
                    pressed: true,
                    keysym: keysym(KEYSYM_A)
                },
                ObservedInput::Key {
                    pressed: false,
                    keysym: keysym(KEYSYM_A)
                },
                ObservedInput::Button {
                    button: BTN_LEFT,
                    pressed: true,
                    x,
                    y
                },
                ObservedInput::Button {
                    button: BTN_LEFT,
                    pressed: false,
                    x,
                    y
                },
            ],
            "the keys as the layout made them, then the click at the pointer: {heard:?}"
        );
        // The motions of one frame are one, and so are its turns of the wheel: however the frames fell, the last motion is
        // where the pointer went and the turns add up to both.
        let motions: Vec<(f64, f64)> = heard
            .iter()
            .filter_map(|observed| match *observed {
                ObservedInput::Motion { x, y } => Some((x, y)),
                _ => None,
            })
            .collect();
        assert!((1..=2).contains(&motions.len()), "{heard:?}");
        assert_eq!(motions.last(), Some(&(x + 10.0, y + 6.0)), "{heard:?}");
        let turns = heard
            .iter()
            .filter(|observed| matches!(observed, ObservedInput::Scroll { .. }))
            .count();
        assert!((1..=2).contains(&turns), "{heard:?}");
        rig.client.wait_for(|state| state.pointer_buttons >= 2);

        let (_locker, _manager, _lock) = lock_session(session);
        session.key(KEY_B, true);
        let heard = wait_observed(&batches, rig.seat, |heard| {
            heard
                .iter()
                .filter(|observed| matches!(observed, ObservedInput::Key { .. }))
                .count()
                >= 3
        });
        assert_eq!(
            heard
                .iter()
                .rev()
                .find(|observed| matches!(observed, ObservedInput::Key { .. })),
            Some(&ObservedInput::Key {
                pressed: true,
                keysym: None
            }),
            "a key typed at the locked session is observed as an edge with no symbol"
        );
    });
}

/// `KEY_Z`, which the German layout types as `y`.
const KEY_Z: u32 = 44;

/// The layouts the main seat's node holds now: its `input_sources` and its `active_input_source`.
fn seat_layouts(queue: &gnoblin_wayland::TreeQueue, seat: NodeId) -> (Vec<String>, i64) {
    use gnoblin_render::transaction::TreeValue;

    let (sender, receiver) = std::sync::mpsc::channel();
    queue.read(move |scene, _| {
        let sources = match scene.value(seat, "input_sources") {
            Some(TreeValue::ListText(items)) => items.clone(),
            _ => Vec::new(),
        };
        let active = match scene.value(seat, "active_input_source") {
            Some(TreeValue::Int(index)) => *index,
            _ => 0,
        };
        let _ = sender.send((sources, active));
    });
    receiver.recv_timeout(TIMEOUT).expect("the scene is read")
}

/// Waits until the seat node's layouts satisfy `done`, and returns them.
fn wait_layouts(
    queue: &gnoblin_wayland::TreeQueue,
    seat: NodeId,
    done: impl Fn(&[String], i64) -> bool,
) -> (Vec<String>, i64) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let (sources, active) = seat_layouts(queue, seat);
        if done(&sources, active) {
            return (sources, active);
        }
        assert!(
            Instant::now() < deadline,
            "the seat never published the layouts: {sources:?}, active {active}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_plugin_reads_the_layouts_switches_them_and_typed_keys_follow() {
    use gnoblin_wayland::ObservedInput;

    let (queue, batches, mut config) = claim_session();
    let source = |id: &str| gnoblin_config::InputSource {
        r#type: Some(gnoblin_config::InputSourceType::Xkb),
        id: Some(id.to_owned()),
    };
    config.input_sources = Some(gnoblin_config::InputSources {
        sources: Some(vec![source("us"), source("de")]),
        per_window: Some(false),
    });
    let session = Session::with_config(config);
    session.run(move |session| {
        let mut rig = GrabRig::start(session, &queue, &batches);
        let keymaps = rig.client.wait_for(|state| !state.keymaps.is_empty()).keymaps.len();
        assert_eq!(
            wait_layouts(&queue, rig.seat, |sources, _| !sources.is_empty()),
            (vec!["xkb:us".to_owned(), "xkb:de".to_owned()], 0),
            "the configured layouts, with the first in use"
        );
        call_on_plugin(&queue, &batches, rig.seat, "observe", vec![1], "keys");

        // The keysyms of the keys pressed so far, as the layout in use made them, after `presses` of them were typed.
        let typed = |presses: usize| -> Vec<Option<gnoblin_types::Keysym>> {
            session.key(KEY_Z, true);
            session.key(KEY_Z, false);
            wait_observed(&batches, rig.seat, |heard| {
                heard
                    .iter()
                    .filter(|observed| matches!(observed, ObservedInput::Key { pressed: true, .. }))
                    .count()
                    >= presses
            })
            .iter()
            .filter_map(|observed| match observed {
                ObservedInput::Key { pressed: true, keysym } => Some(*keysym),
                _ => None,
            })
            .collect()
        };
        let keysym = |symbol: u32| Some(gnoblin_types::Keysym::new(symbol));
        let (z, y) = (0x7a, 0x79);
        assert_eq!(typed(1), vec![keysym(z)], "the first layout types z");

        call_on_plugin(&queue, &batches, rig.seat, "select_input_source", vec![1], "");
        wait_layouts(&queue, rig.seat, |_, active| active == 1);
        rig.client.wait_for(|state| state.keymaps.len() > keymaps);
        assert_eq!(
            typed(2),
            vec![keysym(z), keysym(y)],
            "the second layout types the same key as y"
        );

        // An index outside the list changes nothing: the next key still follows the second layout.
        call_on_plugin(&queue, &batches, rig.seat, "select_input_source", vec![5], "");
        assert_eq!(
            typed(3),
            vec![keysym(z), keysym(y), keysym(y)],
            "a refused index leaves the layout"
        );
        assert_eq!(seat_layouts(&queue, rig.seat).1, 1, "and the active index");

        call_on_plugin(&queue, &batches, rig.seat, "select_input_source", vec![0], "");
        wait_layouts(&queue, rig.seat, |_, active| active == 0);
        assert_eq!(
            typed(4),
            vec![keysym(z), keysym(y), keysym(y), keysym(z)],
            "the first layout is back"
        );
    });
}
