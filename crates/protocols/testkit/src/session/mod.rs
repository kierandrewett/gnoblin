//! A session on a socket of its own, and the real client the protocol tests drive.
//!
//! Every test in this directory starts a session the same way — a headless backend, a
//! socket in a temporary directory, a worker thread for the client choreography — so
//! the session and the client live here once instead of once per test. The client binds
//! nothing by default: a test binds the globals it exercises, which is also how a test
//! discovers that a global is *not* advertised.
//!
//! The two threads are deliberate: a calloop loop is not `Send` and neither is the
//! backend it drives, so the session runs on the test's own thread and the client
//! choreography runs on a worker. That is also closer to the real arrangement — the
//! compositor is one process and the client is another.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use gnoblin_backend::InputEvent;
use gnoblin_backend::headless::Headless;
use gnoblin_config::Protocols;
use gnoblin_types::{DeviceId, OutputId, Point};
use gnoblin_wayland::{Config, ControlHandle, Ledger, LoopError, MemoryLimits, Server, SessionSnapshot, TreeHooks};
use wayland_client::backend::WaylandError;
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source, wl_keyboard,
    wl_output, wl_pointer, wl_region, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1, ext_data_control_manager_v1, ext_data_control_offer_v1, ext_data_control_source_v1,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1, ext_foreign_toplevel_list_v1,
};
use wayland_protocols::wp::security_context::v1::client::{wp_security_context_manager_v1, wp_security_context_v1};
use wayland_protocols::xdg::activation::v1::client::{xdg_activation_token_v1, xdg_activation_v1};
use wayland_protocols::xdg::decoration::zv1::client::{zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1};
use wayland_protocols::xdg::shell::client::{xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1, zwlr_data_control_manager_v1, zwlr_data_control_offer_v1, zwlr_data_control_source_v1,
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1, zwlr_foreign_toplevel_manager_v1,
};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};

pub mod colour;
pub mod frame;
pub mod kde;
pub mod noops;
pub mod plugin;
pub mod primary;
pub mod tablet;
pub mod workspace;

/// How long a test waits for a state before failing.
pub const TIMEOUT: Duration = Duration::from_secs(10);

/// `BTN_LEFT` from `linux/input-event-codes.h`.
pub const BTN_LEFT: u32 = 0x110;

/// The bytes a test's clipboard source answers a paste with.
pub const CLIPBOARD_BYTES: &[u8] = b"gnoblin clipboard";

/// What a worker thread can reach of a running session.
#[derive(Clone)]
pub struct Handle {
    socket: PathBuf,
    pub control: ControlHandle,
    observation: Arc<Mutex<SessionSnapshot>>,
    /// What each client holds and the bounds on it: the memory budget's ledger.
    pub ledger: Arc<Ledger>,
}

/// Makes an application sandbox, as Flatpak does: a client on `session_socket` creates a `wp_security_context_v1`
/// listener, and every connection to the returned socket is sandboxed.
pub fn sandbox_socket(session_socket: &Path) -> SandboxSocket {
    use std::os::fd::AsFd;

    let directory = tempfile::tempdir().expect("a temporary directory");
    let path = directory.path().join("sandbox.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).expect("a sandbox listener");
    let (close_reader, close) = std::io::pipe().expect("a pipe");
    let mut engine = Client::connect(session_socket);
    let manager: wp_security_context_manager_v1::WpSecurityContextManagerV1 = engine
        .globals
        .bind(&engine.qh, 1..=1, ())
        .expect("the session socket may create a sandbox");
    let context = manager.create_listener(listener.as_fd(), close_reader.as_fd(), &engine.qh, ());
    context.set_sandbox_engine("org.gnoblin.Test".to_owned());
    context.set_app_id("org.gnoblin.Sandboxed".to_owned());
    context.commit();
    engine.roundtrip();
    SandboxSocket {
        path,
        _engine: engine,
        _context: context,
        _close: close,
        _directory: directory,
    }
}

impl Handle {
    /// The socket an ordinary application connects to.
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Connects a client the compositor treats as one of its own (the trusted role), as the session's launcher or a
    /// plugin's helper is: the role is promised to this process, the client connects, and the promise is taken back.
    pub fn connect_trusted(&self) -> Client {
        let pid = std::process::id();
        self.control.grant_role(pid, gnoblin_wayland::ClientRole::Trusted);
        let _ = self.control.sync();
        let client = Client::connect(self.socket());
        self.control.grant_role(pid, gnoblin_wayland::ClientRole::Unprivileged);
        let _ = self.control.sync();
        client
    }

    /// Makes an application sandbox on this session ([`sandbox_socket`]).
    pub fn sandbox_socket(&self) -> SandboxSocket {
        sandbox_socket(self.socket())
    }

    /// Connects a client inside a new application sandbox ([`Handle::sandbox_socket`]).
    pub fn connect_sandboxed(&self) -> Sandboxed {
        let socket = self.sandbox_socket();
        Sandboxed {
            client: Client::connect(&socket.path),
            _socket: socket,
        }
    }

    /// The window state right now.
    pub fn windows(&self) -> SessionSnapshot {
        self.observation.lock().expect("the observation lock").clone()
    }

    /// Waits for the window state to satisfy `predicate`, or fails with the last one.
    pub fn wait_for(&self, predicate: impl Fn(&SessionSnapshot) -> bool) -> SessionSnapshot {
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

    /// The logical size of the session's only output.
    pub fn screen(&self) -> (i32, i32) {
        (
            gnoblin_backend::headless::DEFAULT_MODE.width as i32,
            gnoblin_backend::headless::DEFAULT_MODE.height as i32,
        )
    }

    /// Injects a pointer press and release at a global position, as a device would.
    pub fn click(&self, at: Point) {
        self.point(at);
        self.press_and_release();
    }

    /// Injects a pointer motion to a global position, as a device would.
    fn point(&self, at: Point) {
        let output = self.windows().outputs().first().copied().expect("an output");
        self.control.inject_input(InputEvent::PointerMotion {
            device: DeviceId::VIRTUAL,
            output,
            position: at,
        });
    }

    /// Injects a press and release of the left button where the pointer is, as a device would.
    fn press_and_release(&self) {
        self.control.inject_input(InputEvent::PointerButton {
            device: DeviceId::VIRTUAL,
            button: BTN_LEFT,
            pressed: true,
        });
        self.control.inject_input(InputEvent::PointerButton {
            device: DeviceId::VIRTUAL,
            button: BTN_LEFT,
            pressed: false,
        });
    }

    /// The only output's identity.
    pub fn output(&self) -> OutputId {
        *self
            .windows()
            .outputs()
            .first()
            .expect("a headless session starts with one output")
    }

    /// The pixels the output shows now, as the screenshot path reads them back.
    pub fn screenshot(&self) -> gnoblin_render_frame::image::Image {
        self.control
            .screenshot(self.output())
            .expect("the loop answers a screenshot request")
    }

    /// The colour the output shows at one point, as red, green, blue and alpha.
    pub fn probe(&self, x: i32, y: i32) -> [u8; 4] {
        self.screenshot()
            .colour_at(x, y)
            .unwrap_or_else(|| panic!("the probe at ({x}, {y}) is inside the output"))
    }

    /// Waits until the output shows `colour` at (`x`, `y`), and fails with the colour it showed last.
    #[track_caller]
    pub fn wait_for_pixel(&self, x: i32, y: i32, colour: [u8; 4]) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let shown = self.probe(x, y);
            if shown == colour {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the output never showed {colour:?} at ({x}, {y}); the last frame showed {shown:?} there"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Clicks the session's only window and returns the serial the button carried to `client`: a serial the session
    /// issued on an input event, the kind a request that names one (a window menu, a move) must hold.
    ///
    /// The button goes down only once `client` has heard the pointer enter its window. A window that has mapped may not
    /// take the pointer yet: while a plugin holds the tree, a new window is kept out of the picture, and out of hits,
    /// until the plugin has placed it, and a press in that time reaches no client.
    pub fn click_for_serial(&self, client: &mut Client) -> u32 {
        let geometry = self
            .wait_for(|observation| observation.only().is_some_and(|candidate| candidate.mapped))
            .only()
            .expect("the clicked window is managed")
            .geometry;
        // The buffer `map_window` draws sits at the frame origin; only it takes pointer input.
        self.point(Point::new(geometry.x + 100, geometry.y + 75));
        client.wait_until("the pointer enter the clicked window", |state| {
            state.pointer_surface.is_some()
        });
        self.press_and_release();
        let deadline = Instant::now() + TIMEOUT;
        loop {
            client.roundtrip();
            if let Some(serial) = client.state.button_serial {
                return serial;
            }
            assert!(Instant::now() < deadline, "the click never reached the client");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Stops the session when the worker finishes, including when it panics: without this a
/// failing assertion would leave the loop running and hang the test.
pub struct StopOnDrop(pub ControlHandle);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// A session that has been created but is not running yet.
pub struct Session {
    /// Kept alive for the session's lifetime: dropping it would unlink the sockets.
    #[allow(dead_code)]
    directory: tempfile::TempDir,
    server: Server,
    handle: Handle,
}

impl Session {
    /// Creates a session with every global the configuration defaults to.
    pub fn start() -> Self {
        Self::start_with(Protocols::default())
    }

    /// Creates a session where a new window takes focus, as a plugin's `focus-new-windows "allow"` does. The default
    /// session asks the provider with `prevent`, the documented default.
    pub fn start_allowing_focus() -> Self {
        Self::launch(Box::new(Headless::new()), crate::stock::config_allowing_focus())
    }

    /// Creates a session whose outputs a test can hotplug.
    pub fn start_detached() -> (Self, gnoblin_backend::headless::HeadlessHandle) {
        let backend = Headless::new();
        let outputs = backend.handle();
        (Self::create(Box::new(backend), Protocols::default()), outputs)
    }

    /// Creates a session with a specific protocol configuration.
    pub fn start_with(protocols: Protocols) -> Self {
        Self::create(Box::new(Headless::new()), protocols)
    }

    /// Creates a session on `backend`, for a test of how the session meets a backend whose behaviour the headless one
    /// does not have (one that reports presentation at a page flip, say).
    pub fn start_with_backend(backend: Box<dyn gnoblin_backend::Backend<gnoblin_wayland::State>>) -> Self {
        Self::create(backend, Protocols::default())
    }

    /// Creates a session that enforces `limits` on what its clients and the session may hold.
    pub fn start_limited(limits: MemoryLimits) -> Self {
        Self::create_configured(
            Box::new(Headless::new()),
            Protocols::default(),
            TreeHooks::default(),
            limits,
        )
    }

    /// Creates a session whose plugin hooks are `hooks`, so a test can serve a plugin's protocol before clients
    /// connect.
    pub fn start_with_hooks(hooks: gnoblin_wayland::PluginHooks) -> Self {
        let config = Config {
            hooks,
            ..crate::stock::config()
        };
        Self::launch(Box::new(Headless::new()), config)
    }

    /// Creates a session with a plugin's tree attached: the hooks' queue is the plugin's way in and its publish hook
    /// the plugin's eyes, as the compositor wires them for a connected plugin.
    pub fn start_with_plugin(tree: TreeHooks) -> Self {
        Self::create_with(Box::new(Headless::new()), Protocols::default(), tree)
    }

    /// [`Session::start_with_plugin`] for a session that also has the plugin hooks `hooks`, so a hit test answers for the points
    /// the compositor picks at while a plugin holds the tree.
    pub fn start_with_plugin_hooks(tree: TreeHooks, hooks: gnoblin_wayland::PluginHooks) -> Self {
        let config = Config {
            hooks,
            tree,
            ..crate::stock::config()
        };
        Self::launch(Box::new(Headless::new()), config)
    }

    /// [`Session::start_with_plugin_detached`] with the memory bounds a test chose.
    pub fn start_with_plugin_limited(
        tree: TreeHooks,
        limits: MemoryLimits,
    ) -> (Self, gnoblin_backend::headless::HeadlessHandle) {
        let backend = Headless::new();
        let outputs = backend.handle();
        (
            Self::create_configured(Box::new(backend), Protocols::default(), tree, limits),
            outputs,
        )
    }

    /// [`Session::start_with_plugin`] for a session whose outputs a test can hotplug.
    pub fn start_with_plugin_detached(tree: TreeHooks) -> (Self, gnoblin_backend::headless::HeadlessHandle) {
        let backend = Headless::new();
        let outputs = backend.handle();
        (
            Self::create_with(Box::new(backend), Protocols::default(), tree),
            outputs,
        )
    }

    /// Builds the session, its sockets and the handle a worker thread uses.
    fn create(backend: Box<dyn gnoblin_backend::Backend<gnoblin_wayland::State>>, protocols: Protocols) -> Self {
        Self::create_with(backend, protocols, TreeHooks::default())
    }

    /// Builds the session with the tree hooks a plugin uses.
    fn create_with(
        backend: Box<dyn gnoblin_backend::Backend<gnoblin_wayland::State>>,
        protocols: Protocols,
        tree: TreeHooks,
    ) -> Self {
        Self::create_configured(backend, protocols, tree, MemoryLimits::default())
    }

    /// Builds the session with the tree hooks a plugin uses and the memory bounds a test chose.
    fn create_configured(
        backend: Box<dyn gnoblin_backend::Backend<gnoblin_wayland::State>>,
        protocols: Protocols,
        tree: TreeHooks,
        limits: MemoryLimits,
    ) -> Self {
        let config = Config {
            protocols,
            tree,
            gpu_limits: limits,
            ..crate::stock::config()
        };
        Self::launch(backend, config)
    }

    /// Creates a session with no window-manager provider, as a core with nothing installed runs: `NullWm` places the
    /// windows and has no focus policy. `tree` is the hooks a plugin would hold the tree through.
    pub fn start_core_only(tree: TreeHooks) -> Self {
        let config = Config {
            tree,
            window_manager: None,
            ..Config::default()
        };
        Self::launch(Box::new(Headless::new()), config)
    }

    /// Creates a session on a given headless backend (the software renderer or the GLES one), with a plugin's tree
    /// attached: the pixel tests run the same body on every renderer the machine offers.
    pub fn start_on(backend: Headless, tree: TreeHooks) -> Self {
        Self::create_with(Box::new(backend), Protocols::default(), tree)
    }

    /// Creates a session on any backend, with a plugin's tree attached: a test that wraps the headless backend to see
    /// what a client has been sent at a point of the frame (before the draw, after it) runs its session on the wrapper.
    pub fn start_on_backend(
        backend: Box<dyn gnoblin_backend::Backend<gnoblin_wayland::State>>,
        tree: TreeHooks,
    ) -> Self {
        Self::create_with(backend, Protocols::default(), tree)
    }

    /// The session's control handle, for what a test sets before the session runs: a pixel test that reads what a
    /// surface looks like once it has landed turns the motion off, so a window that maps is not still fading in.
    pub fn control(&self) -> ControlHandle {
        self.handle.control.clone()
    }

    /// Builds the session from `config`, on sockets of its own in a temporary directory.
    fn launch(backend: Box<dyn gnoblin_backend::Backend<gnoblin_wayland::State>>, config: Config) -> Self {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let socket = directory.path().join("wayland-0.sock");
        let config = Config {
            socket_path: Some(socket.clone()),
            ..config
        };
        let server = Server::new(backend, config).expect("the session starts");
        let handle = Handle {
            socket,
            control: server.control(),
            observation: server.observation(),
            ledger: server.gpu_ledger(),
        };
        Self {
            directory,
            server,
            handle,
        }
    }

    /// Runs the session on this thread and `body` on a worker, then joins both.
    pub fn run(self, body: impl FnOnce(&Handle) + Send + 'static) {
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

/// One workspace as a client of `ext_workspace_v1` was told it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceSeen {
    pub id: String,
    pub name: String,
    /// The `state` bits (1 active, 2 urgent, 4 hidden).
    pub state: u32,
    /// The `capabilities` bits, once sent.
    pub capabilities: Option<u32>,
    /// Whether the compositor said the workspace is gone.
    pub removed: bool,
    /// The handle object, so a test can send it requests.
    pub object: Option<wayland_client::backend::ObjectId>,
}

/// What a client of `ext_workspace_v1` has been told (`tests/ext_workspace.rs`).
#[derive(Default)]
pub struct WorkspaceView {
    /// How many `done` events arrived.
    pub dones: u32,
    /// Whether the manager said it is finished.
    pub finished: bool,
    /// The group's `capabilities`, once sent.
    pub group_capabilities: Option<u32>,
    /// The group object, so a test can send it requests.
    pub group: Option<wayland_client::backend::ObjectId>,
    /// How many `output_enter` and how many `output_leave` the group sent.
    pub outputs_entered: u32,
    pub outputs_left: u32,
    /// The workspaces, by protocol id, in the order they were created.
    pub workspaces: Vec<(u32, WorkspaceSeen)>,
    /// The protocol ids of the workspaces the group entered and has not left.
    pub in_group: Vec<u32>,
}

impl WorkspaceView {
    /// The workspaces still present, as `(id, name, state)`.
    pub fn present(&self) -> Vec<(String, String, u32)> {
        self.workspaces
            .iter()
            .filter(|(_, seen)| !seen.removed)
            .map(|(_, seen)| (seen.id.clone(), seen.name.clone(), seen.state))
            .collect()
    }
}
/// One configure a toplevel received: its size and states, and the serial the client acknowledged it with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Configure {
    pub serial: u32,
    pub width: i32,
    pub height: i32,
    /// The `xdg_toplevel.state` values it carried.
    pub states: Vec<u32>,
}

/// One published foreign toplevel, as a taskbar saw it.
#[derive(Clone, Debug, Default)]
pub struct Toplevel {
    /// The title the compositor last sent.
    pub title: String,
    /// The application id the compositor last sent.
    pub app_id: String,
    /// The state array the compositor last sent.
    pub states: Vec<u8>,
    /// How many `done` events arrived.
    pub dones: u32,
    /// Whether the compositor said it is closed.
    pub closed: bool,
    /// The outputs it entered.
    pub outputs: Vec<u32>,
    /// The identifier, from `ext_foreign_toplevel_list_v1`.
    pub identifier: String,
}

/// What a test's client records from the events it receives.
#[derive(Default)]
pub struct App {
    /// Every global the session advertised to this connection.
    ///
    /// Filled from the live [`GlobalList`] after each round trip rather than from the
    /// `wl_registry` events: `registry_queue_init` consumes the initial burst before
    /// the client state exists, so only the library's own list has it.
    pub globals: BTreeMap<String, u32>,
    /// The keyboard object, created when the seat announced the capability.
    pub keyboard: Option<wl_keyboard::WlKeyboard>,
    /// The pointer object, created when the seat announced the capability.
    pub pointer: Option<wl_pointer::WlPointer>,
    /// The last serial a `wl_pointer.button` carried.
    pub button_serial: Option<u32>,
    /// Every `wl_pointer.button` that arrived, as the button and whether it went down, in order.
    pub pointer_buttons: Vec<(u32, bool)>,
    /// How many times the keyboard entered a surface of this client.
    pub keyboard_enters: u32,
    /// Every keymap the keyboard was sent, as its `xkb_v1` text, in order: the last is the one its keys mean.
    pub keymaps: Vec<String>,
    /// Every `wl_keyboard.key` that arrived, as the protocol's key code and whether it went down, in order.
    pub keys: Vec<(u32, bool)>,
    /// How many times the pointer entered a surface of this client.
    pub pointer_enters: u32,
    /// How many times the pointer left a surface of this client.
    pub pointer_leaves: u32,
    /// The surface the pointer is over, from its last `enter` until its `leave`.
    pub pointer_surface: Option<wl_surface::WlSurface>,
    /// Where the pointer last said it is, in the coordinates of the surface it is over: the point of an `enter` or a
    /// `motion`.
    pub pointer_at: Option<(f64, f64)>,
    /// Every `wl_pointer` axis event that arrived, one line each (`axis`, `source`, `stop`, `value120` and the
    /// `frame` that closes a group), in order (`tests/virtual_pointer.rs`).
    pub pointer_axes: Vec<String>,
    /// The `mode` events KDE server decoration objects heard, in order (`tests/kde_server_decoration.rs`).
    pub kde_modes: Vec<u32>,
    /// The last `default_mode` a KDE server decoration manager announced.
    pub kde_default_mode: Option<u32>,
    /// What the client's `ext_workspace_v1` objects were told (`tests/ext_workspace.rs`).
    pub workspace_view: WorkspaceView,
    /// How many `wl_surface.enter` events arrived: a surface is on an output.
    pub surface_enters: u32,
    /// How many `wl_surface.leave` events arrived.
    pub surface_leaves: u32,
    /// How many `xdg_surface.configure` events arrived.
    pub configures: u32,
    /// The last surface configure serial.
    pub last_serial: u32,
    /// The size the server last suggested for a toplevel; zero when it suggested none.
    pub width: i32,
    pub height: i32,
    /// Whether the server asked a toplevel to close.
    pub closed: bool,
    /// The `xdg_toplevel` state values of the last configure a toplevel received.
    pub states: Vec<u32>,
    /// Every toplevel configure that reached the client, in the order it arrived, each with the serial that closed it.
    pub configure_log: Vec<Configure>,
    /// While set, a toplevel configure is logged but not acknowledged: the test acknowledges it itself, so it can commit first.
    pub hold_acks: bool,
    /// The size a layer surface was last configured with.
    pub layer_size: Option<(u32, u32)>,
    /// The last layer surface configure serial.
    pub layer_serial: Option<u32>,
    /// Whether the server told a layer surface it is closed.
    pub layer_closed: bool,
    /// The position and size of the last popup configure, relative to its parent's window geometry.
    pub popup_placed: Option<(i32, i32, i32, i32)>,
    /// The token of the last `xdg_popup.repositioned`, which answers a `reposition` request.
    pub popup_repositioned: Option<u32>,
    /// Whether the server dismissed a popup.
    pub popup_done: bool,
    /// The minted activation token, once `xdg_activation_token_v1.done` arrived.
    pub token: Option<String>,
    /// The mime types of the current clipboard offer, or `None` for no selection.
    pub selection: Option<Vec<String>>,
    /// The offer object the current selection names, so a test can paste from it.
    pub selection_offer: Option<wl_data_offer::WlDataOffer>,
    /// How many selection events arrived, so a test can wait for a change.
    pub selection_events: u32,
    /// The mime types of every offer this client was given, by object id.
    pub offers: BTreeMap<u32, Vec<String>>,
    /// The mime type a `wl_data_source.send` carried, with the file descriptor.
    pub sends: Vec<String>,
    /// Whether the server cancelled this client's source.
    pub source_cancelled: bool,
    /// The wlr foreign-toplevel handles, so a test can send a taskbar's requests.
    pub handles: BTreeMap<u32, zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1>,
    /// The ext foreign-toplevel handles.
    pub ext_handles: BTreeMap<u32, ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1>,
    /// The wlr foreign-toplevel handles, by object id.
    pub toplevels: BTreeMap<u32, Toplevel>,
    /// The ext foreign-toplevel identifiers, by object id.
    pub ext_toplevels: BTreeMap<u32, Toplevel>,
    /// Every mode each `zxdg_toplevel_decoration_v1` was told, in order, by the decoration object's id.
    pub decoration_modes: BTreeMap<u32, Vec<zxdg_toplevel_decoration_v1::Mode>>,
    /// What this client's tablet objects were told, one line per event, in order (`tests/tablet.rs`).
    pub tablet_log: Vec<String>,
    /// The mime types of the current primary selection offer, or `None` for no selection (`tests/selection_bridge.rs`).
    pub primary: Option<Vec<String>>,
    /// The offer object the current primary selection names.
    pub primary_offer: Option<
        wayland_protocols::wp::primary_selection::zv1::client::zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1,
    >,
    /// The mime types of every primary selection offer this client was given, by object id.
    pub primary_offers: BTreeMap<u32, Vec<String>>,
    /// The mime type each `zwp_primary_selection_source_v1.send` carried.
    pub primary_sends: Vec<String>,
    /// What this client's `wp_color_manager_v1` objects were told, one line per event, in order
    /// (`tests/color_management.rs`).
    pub colour_log: Vec<String>,
}

impl App {
    /// The interface names the session advertised, as of the last round trip.
    pub fn interfaces(&self) -> Vec<String> {
        self.globals.keys().cloned().collect()
    }

    /// Whether the session advertised a global.
    pub fn has(&self, interface: &str) -> bool {
        self.globals.contains_key(interface)
    }
}

/// An application sandbox's socket ([`Handle::sandbox_socket`]), with what keeps the sandbox alive: the creating
/// client, its security context, the close pipe and the socket's directory.
pub struct SandboxSocket {
    /// Where a sandboxed client connects.
    pub path: PathBuf,
    _engine: Client,
    _context: wp_security_context_v1::WpSecurityContextV1,
    _close: std::io::PipeWriter,
    _directory: tempfile::TempDir,
}

/// A client inside an application sandbox ([`Handle::connect_sandboxed`]) and the sandbox that keeps it so.
pub struct Sandboxed {
    /// The sandboxed client.
    pub client: Client,
    _socket: SandboxSocket,
}

/// A real Wayland client for one connection.
pub struct Client {
    /// The client owns its connection so the socket closes when the client is dropped,
    /// which is what the "owner went away" tests rely on.
    #[allow(dead_code)]
    pub connection: Connection,
    pub queue: EventQueue<App>,
    pub state: App,
    pub qh: QueueHandle<App>,
    pub globals: GlobalList,
    pub compositor: wl_compositor::WlCompositor,
    pub shm: wl_shm::WlShm,
    pub wm_base: xdg_wm_base::XdgWmBase,
    pub seat: wl_seat::WlSeat,
    /// The output the client bound, which is what a foreign-toplevel handle's
    /// `output_enter` names: without one the compositor has no object to send.
    pub output: wl_output::WlOutput,
}

impl Client {
    /// Connects to a socket and binds the globals every protocol needs.
    pub fn connect(socket: &Path) -> Self {
        let stream = UnixStream::connect(socket).expect("the session is listening");
        // A socket the server never accepts would block the round trip for ever; a
        // read timeout turns that into a failed test instead of a hung binary.
        stream
            .set_read_timeout(Some(TIMEOUT))
            .expect("a read timeout on the client socket");
        let connection = Connection::from_socket(stream).expect("a client connection");
        let (globals, queue) = registry_queue_init::<App>(&connection).expect("the global list");
        let qh = queue.handle();
        let compositor: wl_compositor::WlCompositor = globals
            .bind(&qh, 1..=6, ())
            .expect("every session advertises wl_compositor");
        let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).expect("every session advertises wl_shm");
        let wm_base: xdg_wm_base::XdgWmBase = globals
            .bind(&qh, 1..=5, ())
            .expect("every session advertises xdg_wm_base");
        let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=7, ()).expect("every session advertises wl_seat");
        let output: wl_output::WlOutput = globals
            .bind(&qh, 1..=4, ())
            .expect("every session advertises wl_output");
        let mut client = Self {
            connection,
            queue,
            state: App::default(),
            qh,
            globals,
            compositor,
            shm,
            wm_base,
            seat,
            output,
        };
        client.roundtrip();
        client
    }

    /// Processes every event the server has sent.
    pub fn roundtrip(&mut self) {
        self.queue.roundtrip(&mut self.state).expect("a round trip");
        self.refresh_globals();
    }

    /// Copies the live global list into the state a test reads.
    fn refresh_globals(&mut self) {
        let mut globals = BTreeMap::new();
        self.globals.contents().with_list(|list| {
            for global in list {
                globals.insert(global.interface.clone(), global.version);
            }
        });
        self.state.globals = globals;
    }

    /// Processes whatever has arrived, then waits for the predicate to hold.
    pub fn wait_until(&mut self, what: &str, predicate: impl Fn(&App) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            self.roundtrip();
            if predicate(&self.state) {
                return;
            }
            assert!(Instant::now() < deadline, "the client never saw {what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Round-trips until the server closes the connection with a protocol error, and returns the interface of the
    /// object the error is posted on and its code. The server may answer on its next loop turn, so the error can
    /// arrive after the first round trip.
    pub fn protocol_error(&mut self) -> (String, u32) {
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

    /// Whether the session advertised a global to this connection.
    pub fn has_global(&self, interface: &str) -> bool {
        self.state.has(interface)
    }

    /// Creates a surface with a shared-memory buffer and returns its size.
    pub fn buffer(&self, width: i32, height: i32) -> wl_buffer::WlBuffer {
        let stride = width * 4;
        let length = stride * height;
        let file = tempfile::tempfile().expect("a shared memory file");
        file.set_len(length as u64).expect("a buffer that big");
        let pool = self.shm.create_pool(file.as_fd(), length, &self.qh, ());
        pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, &self.qh, ())
    }

    /// A buffer filled with one colour, given as the B, G, R, A bytes of `Argb8888` on a little-endian machine.
    pub fn solid_buffer(&self, width: i32, height: i32, bgra: [u8; 4]) -> wl_buffer::WlBuffer {
        use std::io::Write;
        let stride = width * 4;
        let length = stride * height;
        let mut file = tempfile::tempfile().expect("a shared memory file");
        let row: Vec<u8> = bgra.iter().copied().cycle().take(stride as usize).collect();
        for _ in 0..height {
            file.write_all(&row).expect("a filled buffer");
        }
        let pool = self.shm.create_pool(file.as_fd(), length, &self.qh, ());
        pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, &self.qh, ())
    }

    /// Creates a toplevel and maps it with a buffer of one colour.
    pub fn map_solid_window(&mut self, app_id: &str, title: &str, size: (i32, i32), bgra: [u8; 4]) -> Window {
        let window = self.create_window(app_id, title);
        let buffer = self.solid_buffer(size.0, size.1, bgra);
        window.surface.attach(Some(&buffer), 0, 0);
        window.surface.damage(0, 0, size.0, size.1);
        window.surface.commit();
        self.roundtrip();
        window
    }

    /// Creates a toplevel and commits it once, which is what asks for a configure.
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

    /// Creates a toplevel the way a toolkit that speaks `xdg-decoration` does: the decoration object exists, and the
    /// preference `ask` is sent, before the first commit. `None` asks for nothing (the object only). Returns the
    /// window and its decoration object.
    pub fn create_decorated_window(
        &mut self,
        app_id: &str,
        title: &str,
        ask: Option<zxdg_toplevel_decoration_v1::Mode>,
    ) -> (Window, zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1) {
        let manager: zxdg_decoration_manager_v1::ZxdgDecorationManagerV1 = self
            .globals
            .bind(&self.qh, 1..=1, ())
            .expect("every session advertises zxdg_decoration_manager_v1");
        let surface = self.compositor.create_surface(&self.qh, ());
        let xdg_surface = self.wm_base.get_xdg_surface(&surface, &self.qh, ());
        let toplevel = xdg_surface.get_toplevel(&self.qh, ());
        toplevel.set_app_id(app_id.to_owned());
        toplevel.set_title(title.to_owned());
        let decoration = manager.get_toplevel_decoration(&toplevel, &self.qh, ());
        if let Some(mode) = ask {
            decoration.set_mode(mode);
        }
        surface.commit();
        self.roundtrip();
        (
            Window {
                surface,
                xdg_surface,
                toplevel,
            },
            decoration,
        )
    }

    /// The modes the compositor has told a decoration object, in order.
    pub fn decoration_modes(
        &self,
        decoration: &zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1,
    ) -> Vec<zxdg_toplevel_decoration_v1::Mode> {
        self.state
            .decoration_modes
            .get(&decoration.id().protocol_id())
            .cloned()
            .unwrap_or_default()
    }

    /// Waits until the compositor has told a decoration object `count` modes, and returns them.
    #[track_caller]
    pub fn wait_decoration_modes(
        &mut self,
        decoration: &zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1,
        count: usize,
    ) -> Vec<zxdg_toplevel_decoration_v1::Mode> {
        let id = decoration.id().protocol_id();
        self.wait_until(&format!("{count} decoration mode(s)"), |app| {
            app.decoration_modes.get(&id).is_some_and(|modes| modes.len() >= count)
        });
        self.decoration_modes(decoration)
    }

    /// Attaches a shared-memory buffer and commits, which maps the surface.
    pub fn attach_buffer(&mut self, surface: &wl_surface::WlSurface, width: i32, height: i32) {
        let buffer = self.buffer(width, height);
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, width, height);
        surface.commit();
        self.roundtrip();
    }

    /// Creates a toplevel and maps it with a buffer.
    pub fn map_window(&mut self, app_id: &str, title: &str) -> Window {
        let window = self.create_window(app_id, title);
        self.attach_buffer(&window.surface, 200, 150);
        window
    }

    /// Draws a toplevel the way a toolkit answers a configure: a buffer at the size it was told, with the window
    /// geometry set to that size, committed. `own` is the size the client draws at when the compositor named none.
    pub fn draw_configured(&mut self, window: &Window, own: (i32, i32)) {
        self.roundtrip();
        let (width, height) = if self.state.width > 0 && self.state.height > 0 {
            (self.state.width, self.state.height)
        } else {
            own
        };
        let buffer = self.buffer(width, height);
        window.xdg_surface.set_window_geometry(0, 0, width, height);
        window.surface.attach(Some(&buffer), 0, 0);
        window.surface.damage(0, 0, width, height);
        window.surface.commit();
        self.roundtrip();
    }

    /// Destroys a toplevel the way a well-behaved client does.
    pub fn destroy(&mut self, window: Window) {
        window.toplevel.destroy();
        window.xdg_surface.destroy();
        window.surface.destroy();
        self.roundtrip();
    }

    /// The keyboard and pointer objects, created when the seat announces them.
    pub fn seat_devices(&mut self) -> (Option<wl_keyboard::WlKeyboard>, Option<wl_pointer::WlPointer>) {
        self.roundtrip();
        (self.state.keyboard.clone(), self.state.pointer.clone())
    }

    /// Creates a layer surface on an output with no output argument.
    pub fn layer_surface(
        &mut self,
        plugin: &zwlr_layer_shell_v1::ZwlrLayerShellV1,
        namespace: &str,
        layer: zwlr_layer_shell_v1::Layer,
    ) -> LayerWindow {
        let surface = self.compositor.create_surface(&self.qh, ());
        let layer_surface = plugin.get_layer_surface(&surface, None, layer, namespace.to_owned(), &self.qh, ());
        LayerWindow { surface, layer_surface }
    }

    /// A positioner for a popup, built the way `place` says.
    pub fn positioner(&self, place: &PopupPlace) -> xdg_positioner::XdgPositioner {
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
        positioner
    }

    /// Creates a popup of a layer surface, takes its first configure and maps it with a buffer of the size it
    /// asked for.
    ///
    /// A layer surface's popup has no xdg parent: the client creates it with none and hands it to the layer
    /// surface, which is how the protocol makes a bar's menu.
    pub fn layer_popup(&mut self, bar: &LayerWindow, place: &PopupPlace) -> Popup {
        let positioner = self.positioner(place);
        let surface = self.compositor.create_surface(&self.qh, ());
        let xdg_surface = self.wm_base.get_xdg_surface(&surface, &self.qh, ());
        let popup = xdg_surface.get_popup(None, &positioner, &self.qh, ());
        positioner.destroy();
        bar.layer_surface.get_popup(&popup);
        surface.commit();
        self.wait_until("the popup's first configure", |state| state.popup_placed.is_some());
        self.attach_buffer(&surface, place.size.0, place.size.1);
        Popup {
            surface,
            xdg_surface,
            popup,
        }
    }
}

/// The objects of one toplevel.
pub struct Window {
    pub surface: wl_surface::WlSurface,
    pub xdg_surface: xdg_surface::XdgSurface,
    pub toplevel: xdg_toplevel::XdgToplevel,
}

/// The objects of one layer surface.
pub struct LayerWindow {
    pub surface: wl_surface::WlSurface,
    pub layer_surface: zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
}

impl LayerWindow {
    /// Acknowledges the last configure the server sent for this surface.
    pub fn ack(&mut self, client: &mut Client) {
        let serial = client.state.layer_serial.expect("a layer configure arrived");
        self.layer_surface.ack_configure(serial);
    }
}

/// What a popup asks its positioner for.
pub struct PopupPlace {
    /// The anchor rectangle in the parent's window geometry: x, y, width, height.
    pub anchor_rect: (i32, i32, i32, i32),
    /// The popup's size.
    pub size: (i32, i32),
    pub anchor: xdg_positioner::Anchor,
    pub gravity: xdg_positioner::Gravity,
    /// How the compositor may move the popup to keep it where it belongs.
    pub constraint_adjustment: xdg_positioner::ConstraintAdjustment,
    /// Whether the compositor may configure the popup again (`xdg_positioner.set_reactive`): without it the protocol
    /// allows no configure after the first.
    pub reactive: bool,
}

impl PopupPlace {
    /// A popup of `size` whose top left corner is at (`x`, `y`) in its parent's window geometry.
    pub fn at(x: i32, y: i32, size: (i32, i32)) -> Self {
        Self {
            anchor_rect: (x, y, 1, 1),
            size,
            anchor: xdg_positioner::Anchor::TopLeft,
            gravity: xdg_positioner::Gravity::BottomRight,
            constraint_adjustment: xdg_positioner::ConstraintAdjustment::None,
            reactive: false,
        }
    }
}

/// The objects of one popup.
pub struct Popup {
    pub surface: wl_surface::WlSurface,
    pub xdg_surface: xdg_surface::XdgSurface,
    pub popup: xdg_popup::XdgPopup,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for App {
    fn event(
        state: &mut Self,
        _: &wl_registry::WlRegistry,
        event: <wl_registry::WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // The live list in `GlobalListContents` is the record; `Client::roundtrip` copies
        // it, so nothing is collected from the events themselves.
        let _ = (state, event);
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
            if capabilities.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
            if capabilities.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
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
            wl_keyboard::Event::Enter { serial, .. } => {
                state.keyboard_enters += 1;
                state.last_serial = serial;
            }
            wl_keyboard::Event::Keymap { fd, size, .. } => {
                // The descriptor may share its file position with the compositor's copy, so it is read from the start.
                let mut file = std::fs::File::from(fd);
                let mut bytes = vec![0; usize::try_from(size).unwrap_or(0)];
                let read = std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(0))
                    .and_then(|_| std::io::Read::read_exact(&mut file, &mut bytes));
                if read.is_ok() {
                    state
                        .keymaps
                        .push(String::from_utf8_lossy(&bytes).trim_end_matches('\0').to_owned());
                }
            }
            wl_keyboard::Event::Key {
                key, state: pressed, ..
            } => {
                state
                    .keys
                    .push((key, pressed == WEnum::Value(wl_keyboard::KeyState::Pressed)));
            }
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
            wl_pointer::Event::Button {
                serial,
                button,
                state: button_state,
                ..
            } => {
                state.button_serial = Some(serial);
                state
                    .pointer_buttons
                    .push((button, button_state == WEnum::Value(wl_pointer::ButtonState::Pressed)));
            }
            wl_pointer::Event::Enter {
                surface,
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_enters += 1;
                state.pointer_surface = Some(surface);
                state.pointer_at = Some((surface_x, surface_y));
            }
            wl_pointer::Event::Motion {
                surface_x, surface_y, ..
            } => state.pointer_at = Some((surface_x, surface_y)),
            wl_pointer::Event::Leave { .. } => {
                state.pointer_leaves += 1;
                state.pointer_surface = None;
            }
            wl_pointer::Event::Axis { axis, value, .. } => state.pointer_axes.push(format!("axis {axis:?} {value:.2}")),
            wl_pointer::Event::AxisSource { axis_source } => state.pointer_axes.push(format!("source {axis_source:?}")),
            wl_pointer::Event::AxisStop { axis, .. } => state.pointer_axes.push(format!("stop {axis:?}")),
            wl_pointer::Event::AxisValue120 { axis, value120 } => {
                state.pointer_axes.push(format!("value120 {axis:?} {value120}"));
            }
            wl_pointer::Event::AxisDiscrete { axis, discrete } => {
                state.pointer_axes.push(format!("discrete {axis:?} {discrete}"));
            }
            wl_pointer::Event::Frame => state.pointer_axes.push("frame".to_owned()),
            _ => {}
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for App {
    fn event(
        _state: &mut Self,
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
        if let xdg_surface::Event::Configure { serial } = event {
            state.configures += 1;
            state.last_serial = serial;
            state.configure_log.push(Configure {
                serial,
                width: state.width,
                height: state.height,
                states: state.states.clone(),
            });
            if !state.hold_acks {
                xdg_surface.ack_configure(serial);
            }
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
                state.width = width;
                state.height = height;
                state.states = states
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|chunk| u32::from_ne_bytes(*chunk))
                    .collect();
            }
            xdg_toplevel::Event::Close => state.closed = true,
            _ => {}
        }
    }
}

impl Dispatch<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
        _: <zxdg_decoration_manager_v1::ZxdgDecorationManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1, ()> for App {
    fn event(
        state: &mut Self,
        decoration: &zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1,
        event: <zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let zxdg_toplevel_decoration_v1::Event::Configure { mode } = event else {
            return;
        };
        if let WEnum::Value(mode) = mode {
            state
                .decoration_modes
                .entry(decoration.id().protocol_id())
                .or_default()
                .push(mode);
        }
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: <zwlr_layer_surface_v1::ZwlrLayerSurfaceV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                state.layer_serial = Some(serial);
                state.layer_size = Some((width, height));
            }
            zwlr_layer_surface_v1::Event::Closed => state.layer_closed = true,
            _ => {}
        }
    }
}

impl Dispatch<xdg_activation_token_v1::XdgActivationTokenV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &xdg_activation_token_v1::XdgActivationTokenV1,
        event: <xdg_activation_token_v1::XdgActivationTokenV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            state.token = Some(token);
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for App {
    wayland_client::event_created_child!(App, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);

    fn event(
        state: &mut Self,
        device: &wl_data_device::WlDataDevice,
        event: <wl_data_device::WlDataDevice as Proxy>::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::DataOffer { id } => {
                // The offer's mime types arrive on the offer object itself, so it is
                // recorded empty here and filled in by its own `offer` events.
                state.offers.insert(id.id().protocol_id(), Vec::new());
            }
            wl_data_device::Event::Selection { id } => {
                state.selection_events += 1;
                state.selection = id
                    .as_ref()
                    .and_then(|offer| state.offers.get(&offer.id().protocol_id()).cloned());
                state.selection_offer = id.clone();
                let _ = (device, qh);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_data_offer::WlDataOffer, ()> for App {
    fn event(
        state: &mut Self,
        offer: &wl_data_offer::WlDataOffer,
        event: <wl_data_offer::WlDataOffer as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            state
                .offers
                .entry(offer.id().protocol_id())
                .or_default()
                .push(mime_type);
        }
    }
}

impl Dispatch<wl_data_source::WlDataSource, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_data_source::WlDataSource,
        event: <wl_data_source::WlDataSource as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { mime_type, fd } => {
                state.sends.push(mime_type);
                // The source is the client: it answers the request by writing into the
                // pipe the destination was given. Nothing in the compositor copies it.
                let mut file = std::fs::File::from(fd);
                let _ = std::io::Write::write_all(&mut file, CLIPBOARD_BYTES);
            }
            wl_data_source::Event::Cancelled => state.source_cancelled = true,
            _ => {}
        }
    }
}

impl Dispatch<zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1, ()> for App {
    wayland_client::event_created_child!(App, zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE =>
            (zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1, ()),
    ]);

    fn event(
        state: &mut Self,
        _: &zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1,
        event: <zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } => {
                state.toplevels.entry(toplevel.id().protocol_id()).or_default();
                state.handles.insert(toplevel.id().protocol_id(), toplevel);
            }
            zwlr_foreign_toplevel_manager_v1::Event::Finished => {}
            _ => {}
        }
    }
}

impl Dispatch<zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1, ()> for App {
    fn event(
        state: &mut Self,
        handle: &zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1,
        event: <zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let entry = state.toplevels.entry(handle.id().protocol_id()).or_default();
        match event {
            zwlr_foreign_toplevel_handle_v1::Event::Title { title } => entry.title = title,
            zwlr_foreign_toplevel_handle_v1::Event::AppId { app_id } => entry.app_id = app_id,
            zwlr_foreign_toplevel_handle_v1::Event::State { state: states } => entry.states = states,
            zwlr_foreign_toplevel_handle_v1::Event::Done => entry.dones += 1,
            zwlr_foreign_toplevel_handle_v1::Event::Closed => entry.closed = true,
            zwlr_foreign_toplevel_handle_v1::Event::OutputEnter { output } => {
                entry.outputs.push(output.id().protocol_id());
            }
            zwlr_foreign_toplevel_handle_v1::Event::OutputLeave { output } => {
                entry.outputs.retain(|known| *known != output.id().protocol_id());
            }
            _ => {}
        }
    }
}

impl Dispatch<ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1, ()> for App {
    wayland_client::event_created_child!(App, ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE =>
            (ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1, ()),
    ]);

    fn event(
        state: &mut Self,
        _: &ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1,
        event: <ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } = event {
            state.ext_toplevels.entry(toplevel.id().protocol_id()).or_default();
            state.ext_handles.insert(toplevel.id().protocol_id(), toplevel);
        }
    }
}

impl Dispatch<ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1, ()> for App {
    fn event(
        state: &mut Self,
        handle: &ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1,
        event: <ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let entry = state.ext_toplevels.entry(handle.id().protocol_id()).or_default();
        match event {
            ext_foreign_toplevel_handle_v1::Event::Identifier { identifier } => {
                entry.identifier.clone_from(&identifier);
            }
            ext_foreign_toplevel_handle_v1::Event::Title { title } => entry.title = title,
            ext_foreign_toplevel_handle_v1::Event::AppId { app_id } => entry.app_id = app_id,
            ext_foreign_toplevel_handle_v1::Event::Done => entry.dones += 1,
            ext_foreign_toplevel_handle_v1::Event::Closed => entry.closed = true,
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(App: ignore wl_compositor::WlCompositor);

impl Dispatch<wl_surface::WlSurface, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_surface::WlSurface,
        event: <wl_surface::WlSurface as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_surface::Event::Enter { .. } => state.surface_enters += 1,
            wl_surface::Event::Leave { .. } => state.surface_leaves += 1,
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(App: ignore wl_shm::WlShm);
wayland_client::delegate_noop!(App: ignore wl_shm_pool::WlShmPool);
wayland_client::delegate_noop!(App: ignore wl_buffer::WlBuffer);
wayland_client::delegate_noop!(App: ignore wl_output::WlOutput);
wayland_client::delegate_noop!(App: ignore wl_region::WlRegion);
wayland_client::delegate_noop!(App: ignore xdg_positioner::XdgPositioner);

impl Dispatch<xdg_popup::XdgPopup, ()> for App {
    fn event(
        state: &mut Self,
        _: &xdg_popup::XdgPopup,
        event: <xdg_popup::XdgPopup as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_popup::Event::Configure { x, y, width, height } => state.popup_placed = Some((x, y, width, height)),
            xdg_popup::Event::Repositioned { token } => state.popup_repositioned = Some(token),
            xdg_popup::Event::PopupDone => state.popup_done = true,
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(App: ignore wl_data_device_manager::WlDataDeviceManager);
wayland_client::delegate_noop!(App: ignore zwlr_layer_shell_v1::ZwlrLayerShellV1);
wayland_client::delegate_noop!(App: ignore xdg_activation_v1::XdgActivationV1);
wayland_client::delegate_noop!(App: ignore ext_data_control_manager_v1::ExtDataControlManagerV1);
wayland_client::delegate_noop!(App: ignore ext_data_control_device_v1::ExtDataControlDeviceV1);
wayland_client::delegate_noop!(App: ignore ext_data_control_offer_v1::ExtDataControlOfferV1);
wayland_client::delegate_noop!(App: ignore ext_data_control_source_v1::ExtDataControlSourceV1);
wayland_client::delegate_noop!(App: ignore zwlr_data_control_manager_v1::ZwlrDataControlManagerV1);
wayland_client::delegate_noop!(App: ignore zwlr_data_control_device_v1::ZwlrDataControlDeviceV1);
wayland_client::delegate_noop!(App: ignore zwlr_data_control_offer_v1::ZwlrDataControlOfferV1);
wayland_client::delegate_noop!(App: ignore zwlr_data_control_source_v1::ZwlrDataControlSourceV1);
wayland_client::delegate_noop!(App: ignore wp_security_context_manager_v1::WpSecurityContextManagerV1);
wayland_client::delegate_noop!(App: ignore wp_security_context_v1::WpSecurityContextV1);
