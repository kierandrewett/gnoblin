//! The real-client capture session: both capture protocols against the server.
//!
//! Every test starts a session on a socket of its own and connects real
//! `wayland-client` connections: an application that maps a window, a capture client
//! that asks for frames, and — for the lock cases — a locker. Nothing here needs a
//! display, a device or a compositor from the environment.
//!
//! The tests are the failure-mode list at the top of
//! `crates/gnoblin-wayland/src/protocols/capture_shared.rs`, one to an item.
//!
//! # Why the client reads its own buffer back
//!
//! A capture writes into a `wl_shm` pool the client owns, so the test reads the pool
//! back through the file it created. That is the only assertion in this workspace that
//! proves a capture produced *those pixels at that place* rather than merely that the
//! protocol finished, which is why every pixel test crops the region it cares about
//! instead of trusting the protocol's `ready`.

use gnoblin_wayland_testkit::stock;

use std::fs::File;
use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use gnoblin_config::Protocols;
use gnoblin_lock::State as LockState;
use gnoblin_render::transaction::{ClassInfo, Code, PropertyInfo, TreeOp, TreeTransaction, TreeValue, ValueType};
use gnoblin_types::NodeId;
use gnoblin_wayland::{
    Config, ControlHandle, Ledger, LoopError, MemoryLimits, Server, SessionSnapshot, TreeHooks, TreeQueue,
};
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_output, wl_registry, wl_shm, wl_shm_pool, wl_subcompositor,
    wl_subsurface, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1, ext_foreign_toplevel_list_v1,
};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1, ext_output_image_capture_source_manager_v1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1, ext_image_copy_capture_manager_v1, ext_image_copy_capture_session_v1,
};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1, ext_session_lock_surface_v1, ext_session_lock_v1,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols::xdg::system_bell::v1::client::xdg_system_bell_v1;
use wayland_protocols_wlr::screencopy::v1::client::{zwlr_screencopy_frame_v1, zwlr_screencopy_manager_v1};

/// How long a test waits for the session to reach a state before failing.
const TIMEOUT: Duration = Duration::from_secs(10);

/// The window's pixels: opaque red, in the byte order `wl_shm` stores `argb8888` in.
const RED: u32 = 0xFFFF_0000;

/// The colour the compositor's background has: opaque black.
const BLACK: u32 = 0xFF00_0000;

/// The second window's pixels: opaque green.
const GREEN: u32 = 0xFF00_FF00;

/// What a worker thread can reach of a running session.
#[derive(Clone)]
struct Handle {
    socket: PathBuf,
    control: ControlHandle,
    /// The plugin's side of the tree: the queue it writes a window node's `secure` through.
    tree: TreeQueue,
    observation: Arc<Mutex<SessionSnapshot>>,
    /// What each client holds, for the tests of the memory budget and the frame cache.
    ledger: Arc<Ledger>,
}

impl Handle {
    fn socket(&self) -> &Path {
        &self.socket
    }

    /// The session state right now.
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

    /// Waits until the lock is in `state`.
    fn wait_for_lock(&self, state: LockState) -> SessionSnapshot {
        self.wait_for(|observation| observation.lock_state() == state)
    }

    /// The geometry of the only window, once it is mapped.
    fn only_window(&self) -> gnoblin_types::Rect {
        let observation = self.wait_for(|observation| observation.only().is_some_and(|window| window.mapped));
        observation.only().expect("one mapped window").geometry
    }

    /// Marks the window with `app_id` secure, or clears the mark, the way the stock plugin does: it writes `secure`
    /// on the window's node. Waits for the compositor to make the node and for the frame that applies the write.
    fn mark_secure(&self, app_id: &str, secure: bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let (sender, receiver) = mpsc::channel();
            let wanted = app_id.to_owned();
            self.tree.read(move |scene, serial| {
                let mut stack: Vec<NodeId> = scene.root_ids().to_vec();
                let mut found = None;
                while let Some(node) = stack.pop() {
                    if scene.class(node) == Some("window") && scene.text(node, "app_id") == Some(wanted.as_str()) {
                        found = Some(node);
                        break;
                    }
                    stack.extend(scene.children(node).unwrap_or(&[]));
                }
                let _ = sender.send((found, serial));
            });
            let (found, serial) = receiver.recv_timeout(TIMEOUT).expect("the frame loop ran the read");
            if let Some(node) = found {
                let (reply, answer) = mpsc::channel();
                self.tree.submit(
                    serial,
                    TreeTransaction::new(vec![TreeOp::Set {
                        node,
                        key: "secure".to_owned(),
                        value: TreeValue::Bool(secure),
                        timing: None,
                    }]),
                    || true,
                    move |_, result| {
                        let _ = reply.send(result.map(|_| ()));
                    },
                );
                match answer.recv_timeout(TIMEOUT).expect("the frame loop answered the write") {
                    Ok(()) => return,
                    Err(refusal) if refusal.code == Code::StaleBase && Instant::now() < deadline => continue,
                    Err(refusal) => panic!("the plugin's write was refused: {refusal}"),
                }
            }
            assert!(
                Instant::now() < deadline,
                "the compositor never made a node for {app_id}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Puts a View of `side` by `side` pixels at `(x, y)` that draws the window with `app_id`: the window is taken
    /// under a node of the plugin's own, which is the View's `source`. Waits for the compositor to make the window's
    /// node and for the frame that applies the transaction.
    fn view_of_window(&self, app_id: &str, x: f64, y: f64, side: f64) {
        const SOURCE: NodeId = NodeId::new(0x100);
        const VIEW: NodeId = NodeId::new((1 << 32) | 0x102);
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let (sender, receiver) = mpsc::channel();
            let wanted = app_id.to_owned();
            self.tree.read(move |scene, serial| {
                let mut stack: Vec<NodeId> = scene.root_ids().to_vec();
                let mut found = None;
                while let Some(node) = stack.pop() {
                    if scene.class(node) == Some("window") && scene.text(node, "app_id") == Some(wanted.as_str()) {
                        found = Some(node);
                        break;
                    }
                    stack.extend(scene.children(node).unwrap_or(&[]));
                }
                let _ = sender.send((found.zip(scene.root()), serial));
            });
            let (found, serial) = receiver.recv_timeout(TIMEOUT).expect("the frame loop ran the read");
            if let Some((window, root)) = found {
                let set = |node, key: &str, value| TreeOp::Set {
                    node,
                    key: key.to_owned(),
                    value,
                    timing: None,
                };
                let (reply, answer) = mpsc::channel();
                self.tree.submit(
                    serial,
                    TreeTransaction::new(vec![
                        TreeOp::New {
                            class: "node".to_owned(),
                            id: SOURCE,
                        },
                        TreeOp::Insert {
                            node: SOURCE,
                            parent: root,
                            index: None,
                        },
                        TreeOp::Insert {
                            node: window,
                            parent: SOURCE,
                            index: None,
                        },
                        TreeOp::New {
                            class: "view".to_owned(),
                            id: VIEW,
                        },
                        TreeOp::Insert {
                            node: VIEW,
                            parent: root,
                            index: None,
                        },
                        set(VIEW, "x", TreeValue::Double(x)),
                        set(VIEW, "y", TreeValue::Double(y)),
                        set(VIEW, "width", TreeValue::Double(side)),
                        set(VIEW, "height", TreeValue::Double(side)),
                        set(VIEW, "source", TreeValue::Node(Some(SOURCE))),
                    ]),
                    || true,
                    move |_, result| {
                        let _ = reply.send(result.map(|_| ()));
                    },
                );
                match answer
                    .recv_timeout(TIMEOUT)
                    .expect("the frame loop answered the transaction")
                {
                    Ok(()) => return,
                    Err(refusal) if refusal.code == Code::StaleBase && Instant::now() < deadline => continue,
                    Err(refusal) => panic!("the plugin's transaction was refused: {refusal}"),
                }
            }
            assert!(
                Instant::now() < deadline,
                "the compositor never made a node for {app_id}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The schema the tree checks the test's transactions against: every node takes a `secure` flag and a place, and a View
/// takes a `source`.
struct SecureClasses;

impl ClassInfo for SecureClasses {
    fn has_class(&self, class: &str) -> bool {
        matches!(class, "node" | "window" | "view")
    }

    fn is_a(&self, class: &str, ancestor: &str) -> bool {
        class == ancestor || (ancestor == "node" && matches!(class, "window" | "view"))
    }

    fn property(&self, class: &str, key: &str) -> Option<PropertyInfo> {
        let kind = match (class, key) {
            (_, "secure") => ValueType::Bool,
            (_, "x" | "y" | "width" | "height") => ValueType::Double,
            ("view", "source") => ValueType::Node("node".to_owned()),
            _ => return None,
        };
        Some(PropertyInfo {
            kind,
            readonly: false,
            animated: false,
        })
    }

    fn has_method(&self, _class: &str, _method: &str) -> bool {
        false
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
    /// Creates a session on sockets of its own.
    fn start() -> Self {
        Self::start_with(Protocols::default())
    }

    /// Creates a session with an explicit protocol configuration.
    fn start_with(protocols: Protocols) -> Self {
        Self::start_on(protocols, gnoblin_backend::headless::Headless::new())
    }

    /// Creates a session that enforces the memory bounds a test chose.
    fn start_limited(limits: MemoryLimits) -> Self {
        Self::start_configured(Protocols::default(), gnoblin_backend::headless::Headless::new(), limits)
    }

    /// Creates a session drawn by the GLES renderer, which draws a View on the GPU, or `None` (with the reason
    /// printed) on a machine that has no surfaceless EGL context.
    fn start_gles() -> Option<Self> {
        use gnoblin_backend::headless::{Headless, HeadlessConfig};
        match Headless::with_config(HeadlessConfig::gles()) {
            Ok(backend) => Some(Self::start_on(Protocols::default(), backend)),
            Err(error) => {
                println!("skipping the GPU half of the case: {error} (no surfaceless EGL context on this machine)");
                None
            }
        }
    }

    /// Creates a session on `backend`, on sockets of its own.
    fn start_on(protocols: Protocols, backend: gnoblin_backend::headless::Headless) -> Self {
        Self::start_configured(protocols, backend, MemoryLimits::default())
    }

    /// Creates a session on `backend` with the memory bounds a test chose.
    fn start_configured(
        protocols: Protocols,
        backend: gnoblin_backend::headless::Headless,
        limits: MemoryLimits,
    ) -> Self {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let socket = directory.path().join("wayland-0.sock");
        let tree = TreeQueue::default();
        let config = Config {
            tree: TreeHooks {
                queue: tree.clone(),
                classes: Arc::new(SecureClasses),
                ..TreeHooks::default()
            },
            socket_path: Some(socket.clone()),
            protocols,
            gpu_limits: limits,
            ..crate::stock::config()
        };
        let server = Server::new(Box::new(backend), config).expect("the session starts");
        let handle = Handle {
            socket,
            control: server.control(),
            tree,
            observation: server.observation(),
            ledger: server.gpu_ledger(),
        };
        // Capture tests read the pixels a window has once it has landed, not the fade it
        // starts with; motion runs on real elapsed time, so the fade is off for them. The
        // renderer's own tests cover the fade.
        handle.control.set_reduced_motion(true);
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

/// One toplevel a foreign-toplevel list named.
#[derive(Debug, Clone)]
struct Toplevel {
    /// The handle a capture source is created from.
    handle: ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1,
    /// The identifier the compositor assigned it, which the protocol requires to be
    /// stable per toplevel.
    #[allow(dead_code)]
    identifier: String,
    /// Its title.
    title: String,
    /// Its application id.
    app_id: String,
}

/// One damaged rectangle a frame reported.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Damage {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

/// What a test's clients recorded from the events they received.
#[derive(Debug, Default)]
struct App {
    /// The lock objects that heard `locked` and `finished`.
    locked: usize,
    finished: usize,
    /// Lock-surface configures and the last one's size.
    lock_configures: usize,
    lock_width: i32,
    lock_height: i32,
    /// `xdg_surface` configures and acknowledgements, for mapping a window.
    configures: usize,
    acks: usize,
    toplevel_configures: usize,
    /// The screencopy frame's advertised buffer geometry.
    screencopy_buffer: Option<(u32, u32, u32, u32)>,
    screencopy_buffer_done: bool,
    /// The damage rectangles a screencopy frame reported.
    screencopy_damage: Vec<Damage>,
    screencopy_ready: usize,
    screencopy_failed: usize,
    /// The image-copy session's constraints.
    session_buffer_size: Option<(u32, u32)>,
    session_formats: Vec<u32>,
    session_done: usize,
    session_stopped: usize,
    /// The image-copy frame's outcome and damage.
    frame_ready: usize,
    frame_failed: usize,
    frame_damage: Vec<Damage>,
    /// The foreign toplevels this client was told about.
    toplevels: Vec<Toplevel>,
    toplevels_closed: usize,
    /// The frame callbacks that fired, per surface id.
    frame_callbacks: usize,
    released_buffers: usize,
}

/// A shared-memory buffer a test can fill before the compositor reads it and read after
/// a capture wrote into it.
struct Shm {
    file: File,
    buffer: wl_buffer::WlBuffer,
    width: u32,
    height: u32,
    stride: u32,
}

impl Shm {
    /// A buffer of `width` by `height` pixels, filled with `colour`.
    fn new(client: &Client, width: u32, height: u32, colour: u32) -> Self {
        let stride = width * 4;
        let length = (stride * height) as usize;
        let mut file = tempfile::tempfile().expect("a shared memory file");
        file.set_len(length as u64).expect("a file that big");
        let mut bytes = vec![0u8; length];
        for pixel in bytes.as_chunks_mut::<4>().0 {
            *pixel = colour.to_ne_bytes();
        }
        file.write_all(&bytes).expect("the pixels");
        let pool = client.shm.create_pool(file.as_fd(), length as i32, &client.qh, ());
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

    /// Every pixel is the same colour, which is what "the buffer was never written"
    /// looks like.
    fn is_uniform(&self, colour: u32) -> bool {
        (0..self.height).all(|y| (0..self.width).all(|x| self.pixel(x, y) == colour))
    }
}

/// One managed toplevel, as the client created it.
struct Window {
    surface: wl_surface::WlSurface,
    xdg_surface: xdg_surface::XdgSurface,
    toplevel: xdg_toplevel::XdgToplevel,
    /// The buffer is kept so the client's pool outlives the window.
    #[allow(dead_code)]
    shm: Shm,
}

/// The objects of one lock surface.
struct LockSurface {
    #[allow(dead_code)]
    surface: wl_surface::WlSurface,
    #[allow(dead_code)]
    lock_surface: ext_session_lock_surface_v1::ExtSessionLockSurfaceV1,
    /// Kept so the client's pool outlives the surface's use of it.
    #[allow(dead_code)]
    shm: Shm,
}

/// A real Wayland client for one connection.
struct Client {
    /// The client owns its connection so the socket closes when the client is dropped,
    /// which is how a test makes a capture client disconnect.
    #[allow(dead_code)]
    connection: Connection,
    queue: EventQueue<App>,
    state: App,
    qh: QueueHandle<App>,
    globals: GlobalList,
    compositor: wl_compositor::WlCompositor,
    shm: wl_shm::WlShm,
    wm_base: xdg_wm_base::XdgWmBase,
    outputs: Vec<wl_output::WlOutput>,
    lock_manager: Option<ext_session_lock_manager_v1::ExtSessionLockManagerV1>,
    screens: Option<zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1>,
    image_copy: Option<ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1>,
    output_source: Option<ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1>,
    toplevel_source:
        Option<ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1>,
    toplevel_list: Option<ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1>,
    /// Every lock object this client created.
    locks: Vec<ext_session_lock_v1::ExtSessionLockV1>,
}

impl Client {
    /// Connects and binds the globals an ordinary application uses.
    fn app(socket: &Path) -> Self {
        Self::connect(socket)
    }

    /// Connects and binds the session lock manager.
    fn locker(socket: &Path) -> Self {
        let mut client = Self::connect(socket);
        client.lock_manager = Some(
            client
                .globals
                .bind(&client.qh, 1..=1, ())
                .expect("the session advertises ext_session_lock_manager_v1"),
        );
        client
    }

    /// Connects and binds every capture global.
    fn capturer(socket: &Path) -> Self {
        let mut client = Self::connect(socket);
        client.screens = Some(
            client
                .globals
                .bind(&client.qh, 1..=3, ())
                .expect("the session advertises zwlr_screencopy_manager_v1"),
        );
        client.image_copy = Some(
            client
                .globals
                .bind(&client.qh, 1..=1, ())
                .expect("the session advertises ext_image_copy_capture_manager_v1"),
        );
        client.output_source = Some(
            client
                .globals
                .bind(&client.qh, 1..=1, ())
                .expect("the session advertises ext_output_image_capture_source_manager_v1"),
        );
        let toplevel_source: ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1 =
            client
                .globals
                .bind(&client.qh, 1..=1, ())
                .expect("the session advertises ext_foreign_toplevel_image_capture_source_manager_v1");
        client.toplevel_source = Some(toplevel_source);
        client.toplevel_list = Some(
            client
                .globals
                .bind(&client.qh, 1..=1, ())
                .expect("the session advertises ext_foreign_toplevel_list_v1"),
        );
        client
    }

    /// Connects and binds the globals every client needs.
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
        let mut client = Self {
            connection,
            queue,
            state: App::default(),
            qh,
            globals,
            compositor,
            shm,
            wm_base,
            outputs: Vec::new(),
            lock_manager: None,
            screens: None,
            image_copy: None,
            output_source: None,
            toplevel_source: None,
            toplevel_list: None,
            locks: Vec::new(),
        };
        client.outputs = client.bind_outputs();
        client
    }

    /// Processes every event the server has sent.
    fn roundtrip(&mut self) {
        self.queue.roundtrip(&mut self.state).expect("a round trip");
    }

    /// Every `wl_output` the session advertises right now.
    fn bind_outputs(&self) -> Vec<wl_output::WlOutput> {
        self.globals
            .contents()
            .clone_list()
            .iter()
            .filter(|global| global.interface == "wl_output")
            .map(|global| {
                self.globals.registry().bind::<wl_output::WlOutput, _, _>(
                    global.name,
                    global.version.min(4),
                    &self.qh,
                    (),
                )
            })
            .collect()
    }

    /// The name of every global the session advertised to this connection.
    fn advertised(&self) -> Vec<String> {
        self.globals
            .contents()
            .clone_list()
            .iter()
            .map(|global| global.interface.clone())
            .collect()
    }

    /// Creates a toplevel and maps it with a `width` by `height` buffer of `colour`.
    fn map_window(&mut self, app_id: &str, title: &str, width: u32, height: u32, colour: u32) -> Window {
        let surface = self.compositor.create_surface(&self.qh, ());
        let xdg_surface = self.wm_base.get_xdg_surface(&surface, &self.qh, ());
        let toplevel = xdg_surface.get_toplevel(&self.qh, ());
        toplevel.set_app_id(app_id.to_owned());
        toplevel.set_title(title.to_owned());
        surface.commit();
        self.roundtrip();
        let shm = Shm::new(self, width, height, colour);
        surface.attach(Some(&shm.buffer), 0, 0);
        surface.damage(0, 0, width as i32, height as i32);
        surface.commit();
        self.roundtrip();
        Window {
            surface,
            xdg_surface,
            toplevel,
            shm,
        }
    }

    /// Redraws part of a window and waits until the compositor presented the commit.
    ///
    /// The frame callback is the only signal that says "the frame with this damage
    /// reached the output", which is what makes a damage assertion about the *next*
    /// frame rather than about a race.
    fn damage_and_wait(&mut self, window: &Window, x: u32, y: u32, width: u32, height: u32) {
        let callback = window.surface.frame(&self.qh, ());
        window.surface.damage(x as i32, y as i32, width as i32, height as i32);
        window.surface.commit();
        let deadline = Instant::now() + TIMEOUT;
        while callback.is_alive() {
            assert!(Instant::now() < deadline, "the compositor never presented the commit");
            self.roundtrip();
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Sends `ext_session_lock_manager_v1.lock`.
    fn lock(&mut self) {
        let manager = self.lock_manager.as_ref().expect("a locker client");
        let lock = manager.lock(&self.qh, ());
        self.locks.push(lock);
        self.roundtrip();
    }

    /// Creates the lock surface for output `index` and commits a buffer to it.
    fn lock_surface(&mut self, index: usize) {
        let output = self.outputs.get(index).expect("an output").clone();
        let lock = self.locks.last().expect("a lock request");
        let surface = self.compositor.create_surface(&self.qh, ());
        let lock_surface = lock.get_lock_surface(&surface, &output, &self.qh, ());
        self.roundtrip();
        assert!(self.state.lock_configures >= 1, "the lock surface was configured");
        let (width, height) = (self.state.lock_width as u32, self.state.lock_height as u32);
        let shm = Shm::new(self, width, height, BLACK);
        surface.attach(Some(&shm.buffer), 0, 0);
        surface.damage(0, 0, width as i32, height as i32);
        surface.commit();
        self.roundtrip();
        let _surface = LockSurface {
            surface,
            lock_surface,
            shm,
        };
    }

    /// Waits until this client received `locked`.
    fn wait_for_locked(&mut self) {
        let deadline = Instant::now() + TIMEOUT;
        while self.state.locked == 0 {
            assert!(Instant::now() < deadline, "the locker never received `locked`");
            self.roundtrip();
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Locks the session and covers its only output.
    fn lock_and_cover(&mut self) {
        self.lock();
        self.wait_for_locked();
        self.lock_surface(0);
    }

    /// A screencopy frame of the whole output, without the cursor.
    fn screencopy(&mut self, index: usize) -> zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1 {
        self.screencopy_overlaid(index, 0)
    }

    /// A screencopy frame of the whole output, with the cursor when `overlay_cursor` is 1.
    fn screencopy_overlaid(
        &mut self,
        index: usize,
        overlay_cursor: i32,
    ) -> zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1 {
        let manager = self.screens.as_ref().expect("a capture client");
        let output = self.outputs.get(index).expect("an output").clone();
        let frame = manager.capture_output(overlay_cursor, &output, &self.qh, ());
        self.roundtrip();
        frame
    }

    /// The buffer geometry the last screencopy frame advertised.
    fn screencopy_geometry(&self) -> (u32, u32, u32, u32) {
        let deadline = Instant::now() + TIMEOUT;
        while self.state.screencopy_buffer.is_none() {
            assert!(Instant::now() < deadline, "the frame never advertised a buffer");
            thread::sleep(Duration::from_millis(5));
        }
        self.state.screencopy_buffer.expect("a buffer event")
    }

    /// The image-copy session's constraints, once they arrived.
    fn session_geometry(&self) -> (u32, u32) {
        self.state.session_buffer_size.expect("a buffer size event")
    }

    /// Waits until the toplevel list named a window `title` and answers its handle.
    fn toplevel_handle(&mut self, title: &str) -> ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1 {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(toplevel) = self.state.toplevels.iter().find(|toplevel| toplevel.title == title) {
                return toplevel.handle.clone();
            }
            assert!(Instant::now() < deadline, "the toplevel list never named {title}");
            self.roundtrip();
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// A toplevel capture source for the window `title` names.
    fn toplevel_source_for(
        &mut self,
        title: &str,
    ) -> wayland_protocols::ext::image_capture_source::v1::client::ext_image_capture_source_v1::ExtImageCaptureSourceV1
    {
        let handle = self.toplevel_handle(title);
        let manager = self.toplevel_source.clone().expect("a capture client");
        manager.create_source(&handle, &self.qh, ())
    }

    /// Reads events until `predicate` holds for this client's state.
    fn wait_until(&mut self, predicate: impl Fn(&App) -> bool, what: &str) {
        let deadline = Instant::now() + TIMEOUT;
        while !predicate(&self.state) {
            assert!(
                Instant::now() < deadline,
                "the client never saw {what}; state: {:#?}",
                self.state
            );
            self.roundtrip();
            thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn a_screencopy_of_the_output_returns_the_window_pixels() {
    let session = Session::start();
    session.run(|session| {
        let mut app = Client::app(session.socket());
        let _window = app.map_window("org.gnoblin.Red", "Red", 200, 150, RED);
        let geometry = session.only_window();

        let mut capture = Client::capturer(session.socket());
        let frame = capture.screencopy(0);
        let (width, height, _stride, _format) = capture.screencopy_geometry();
        let shm = Shm::new(&capture, width, height, 0);
        frame.copy(&shm.buffer);
        capture.wait_until(|state| state.screencopy_ready >= 1, "the screencopy frame ready");

        // The window is drawn where the window manager placed it, so the pixel inside it
        // is the client's red and a pixel outside it is the compositor's background.
        let inside = shm.pixel(geometry.x as u32 + 5, geometry.y as u32 + 5);
        assert_eq!(inside, RED, "the capture returned the window's own pixels");
        let outside = shm.pixel(width - 5, height - 5);
        assert_eq!(outside, BLACK, "and the background where the window is not");
    });
}

/// Asks for a frame of the output into `shm` until one is ready, which is what a client does with a copy that failed:
/// the answer to a copy made while the compositor has no frame to give is `failed`, and the next one is served.
fn screencopy_until_ready(capture: &mut Client, shm: &Shm) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let (ready, failed) = (capture.state.screencopy_ready, capture.state.screencopy_failed);
        let frame = capture.screencopy(0);
        frame.copy(&shm.buffer);
        capture.wait_until(
            |state| state.screencopy_ready > ready || state.screencopy_failed > failed,
            "the screencopy frame's answer",
        );
        if capture.state.screencopy_ready > ready {
            return;
        }
        assert!(Instant::now() < deadline, "no copy of the output was ever served");
        thread::sleep(Duration::from_millis(20));
    }
}

/// The memory budget for these tests. The output is 3 MiB of target and keeps 3 MiB of frame while a capture reads it, the
/// window is 0.1 MiB and the capture client's own buffer 3 MiB, so 9.2 MiB are held before the two clients of 16 MiB while
/// a capture reads the frame. They make 41.2 MiB, which is 1.2 MiB past the budget: a refusal while something reads the
/// frame, and room to spare when nothing does, because then no frame is kept.
fn tight_budget() -> MemoryLimits {
    MemoryLimits {
        budget_bytes: 40 << 20,
        client_bytes: 0,
        client_surfaces: 0,
    }
}

/// Starts the session of the two tests below with a red window and a capture client that already holds the 3 MiB buffer it
/// will copy into, once the frame cache was made for it; returns what they need.
fn capturer_with_a_buffer(session: &Handle) -> (Client, Shm, gnoblin_types::Rect, Client) {
    let mut app = Client::app(session.socket());
    app.map_window("org.gnoblin.Red", "Red", 200, 150, RED);
    let geometry = session.only_window();
    let mut capture = Client::capturer(session.socket());
    let frame = capture.screencopy(0);
    let (width, height, _stride, _format) = capture.screencopy_geometry();
    let shm = Shm::new(&capture, width, height, 0);
    // The frame waiting to be copied reads the cache, so the loop makes it.
    let deadline = Instant::now() + TIMEOUT;
    while session.ledger.snapshot().capture_bytes == 0 {
        assert!(Instant::now() < deadline, "the loop never kept a frame for capture");
        thread::sleep(Duration::from_millis(5));
    }
    // The frame is never copied: it only told the client the buffer's size.
    frame.destroy();
    capture.roundtrip();
    (capture, shm, geometry, app)
}

#[test]
fn a_frame_cache_nobody_reads_is_dropped_and_made_again_for_the_next_capture() {
    let session = Session::start_limited(tight_budget());
    session.run(|session| {
        let (mut capture, shm, geometry, _app) = capturer_with_a_buffer(session);

        // Nothing reads the cache any more, so the loop drops it at the end of a turn: the budget has nothing to take back.
        let deadline = Instant::now() + TIMEOUT;
        while session.ledger.snapshot().capture_bytes != 0 {
            assert!(Instant::now() < deadline, "the frame nobody reads was never dropped");
            thread::sleep(Duration::from_millis(5));
        }

        // Two clients of 16 MiB fit without anything given back, because no frame is kept for nobody.
        let mut clients = [Client::app(session.socket()), Client::app(session.socket())];
        let held: Vec<_> = clients
            .iter_mut()
            .map(|client| {
                let shm = Shm::new(client, 2048, 2048, 0);
                client.roundtrip();
                shm
            })
            .collect();
        let snapshot = session.ledger.snapshot();
        assert!(snapshot.evicted == 0 && snapshot.refused == 0, "{snapshot:#?}");

        // The next capture is asked for after the drop: the end of the turn that tracked its frame reads the frame on
        // screen back, and the frame it serves is the window's own pixels, not a stale or an empty one. The cache is made
        // again even though that is over the budget: a capture that has its buffer is never refused for the cache it
        // needs.
        screencopy_until_ready(&mut capture, &shm);
        assert_eq!(
            shm.pixel(geometry.x as u32 + 5, geometry.y as u32 + 5),
            RED,
            "the capture after the drop is the window's pixels"
        );
        drop(held);
    });
}

#[test]
fn a_frame_cache_a_capture_is_reading_is_not_given_back() {
    let session = Session::start_limited(tight_budget());
    session.run(|session| {
        let (mut capture, shm, geometry, _app) = capturer_with_a_buffer(session);

        // A screencopy frame that has been asked for and not yet copied is a reader of the cache.
        let frame = capture.screencopy(0);

        // The budget cannot take the cache back, so the second 16 MiB client is the one that is refused.
        let mut first = Client::app(session.socket());
        let _a = Shm::new(&first, 2048, 2048, 0);
        first.roundtrip();
        let mut second = Client::app(session.socket());
        let _b = Shm::new(&second, 2048, 2048, 0);
        let deadline = Instant::now() + TIMEOUT;
        loop {
            match second.queue.roundtrip(&mut second.state) {
                Ok(_) => {
                    assert!(Instant::now() < deadline, "the second client was never refused");
                    thread::sleep(Duration::from_millis(5));
                }
                Err(wayland_client::DispatchError::Backend(wayland_client::backend::WaylandError::Protocol(error))) => {
                    assert_eq!((error.object_interface.as_str(), error.code), ("wl_display", 2));
                    break;
                }
                Err(other) => panic!("the round trip failed for another reason: {other}"),
            }
        }
        let snapshot = session.ledger.snapshot();
        assert_eq!(snapshot.evicted, 0, "a cache a capture reads is never given back");
        assert_eq!(snapshot.refused, 1);
        assert!(snapshot.capture_bytes > 0);

        // The capture the cache was kept for is served from it.
        frame.copy(&shm.buffer);
        capture.wait_until(|state| state.screencopy_ready >= 1, "the screencopy frame ready");
        assert_eq!(shm.pixel(geometry.x as u32 + 5, geometry.y as u32 + 5), RED);
    });
}

/// Maps a red window of 200 by 150 with a green subsurface that overlaps its right edge and hangs 40 pixels past it,
/// marks the window secure when `secure` is set, and captures the output through `wlr-screencopy`. Returns the
/// capture's pixels and the window's origin.
fn capture_output_with_subsurface(session: &Handle, secure: bool) -> (Shm, u32, u32) {
    let mut app = Client::app(session.socket());
    let window = app.map_window("org.gnoblin.Red", "Red", 200, 150, RED);
    let geometry = session.only_window();
    let subcompositor: wl_subcompositor::WlSubcompositor = app
        .globals
        .bind(&app.qh, 1..=1, ())
        .expect("the session advertises wl_subcompositor");
    let child = app.compositor.create_surface(&app.qh, ());
    let subsurface = subcompositor.get_subsurface(&child, &window.surface, &app.qh, ());
    subsurface.set_position(180, 100);
    let shm = Shm::new(&app, 60, 40, GREEN);
    child.attach(Some(&shm.buffer), 0, 0);
    child.damage(0, 0, 60, 40);
    child.commit();
    // The parent's commit applies the synchronized subsurface's, and its frame callback says the frame that draws
    // them reached the output.
    app.damage_and_wait(&window, 0, 0, 1, 1);
    if secure {
        session.mark_secure("org.gnoblin.Red", true);
    }

    let mut capture = Client::capturer(session.socket());
    let frame = capture.screencopy(0);
    let (width, height, _stride, _format) = capture.screencopy_geometry();
    let pixels = Shm::new(&capture, width, height, 0);
    frame.copy(&pixels.buffer);
    capture.wait_until(|state| state.screencopy_ready >= 1, "the screencopy frame ready");
    (pixels, geometry.x as u32, geometry.y as u32)
}

/// A client's subsurface hangs past its window's edge, and the output's capture shows it: the capture reads the
/// same frame the output does, which draws the window's whole surface tree (`gnoblin-1whg`).
#[test]
fn a_screencopy_of_the_output_returns_a_subsurface_hanging_past_its_window() {
    let session = Session::start();
    session.run(|session| {
        let (pixels, x, y) = capture_output_with_subsurface(session, false);
        assert_eq!(pixels.pixel(x + 5, y + 5), RED, "the window's own pixels");
        assert_eq!(
            pixels.pixel(x + 190, y + 110),
            GREEN,
            "the subsurface is above the window where they overlap"
        );
        assert_eq!(
            pixels.pixel(x + 220, y + 120),
            GREEN,
            "and is captured past the window's edge"
        );
        assert_eq!(pixels.pixel(x + 245, y + 120), BLACK, "with the background beyond it");
    });
}

/// A secure window masks everything it draws, its subsurfaces and popups included: the capture must not show the
/// part of the tree that hangs past the window's edge, where the window's own rectangle would not cover it.
#[test]
fn a_secure_window_masks_a_subsurface_hanging_past_it_in_a_capture_of_the_output() {
    let session = Session::start();
    session.run(|session| {
        let (pixels, x, y) = capture_output_with_subsurface(session, true);
        assert_ne!(pixels.pixel(x + 5, y + 5), RED, "the secure window is masked");
        assert_ne!(
            pixels.pixel(x + 220, y + 120),
            GREEN,
            "and so is its subsurface, where it hangs past the window"
        );
        assert_eq!(
            pixels.pixel(x + 245, y + 120),
            BLACK,
            "beyond which the background shows"
        );
    });
}

#[test]
fn a_screencopy_with_overlay_cursor_draws_the_cursor_and_one_without_does_not() {
    let session = Session::start();
    session.run(|session| {
        let mut app = Client::app(session.socket());
        let _window = app.map_window("org.gnoblin.Red", "Red", 200, 150, RED);
        let geometry = session.only_window();

        let mut capture = Client::capturer(session.socket());
        let plain = capture.screencopy_overlaid(0, 0);
        let (width, height, _stride, _format) = capture.screencopy_geometry();
        let plain_shm = Shm::new(&capture, width, height, 0);
        plain.copy(&plain_shm.buffer);
        capture.wait_until(|state| state.screencopy_ready >= 1, "the plain screencopy frame ready");

        let overlaid = capture.screencopy_overlaid(0, 1);
        let overlaid_shm = Shm::new(&capture, width, height, 0);
        overlaid.copy(&overlaid_shm.buffer);
        capture.wait_until(
            |state| state.screencopy_ready >= 2,
            "the overlaid screencopy frame ready",
        );

        // Every sampled pixel inside the window is the client's red when the cursor is left
        // out, wherever the pointer is.
        for dy in 0..5 {
            for dx in 0..5 {
                let x = geometry.x as u32 + 10 + dx * 30;
                let y = geometry.y as u32 + 10 + dy * 30;
                assert_eq!(
                    plain_shm.pixel(x, y),
                    RED,
                    "the plain capture keeps the window at ({x}, {y})"
                );
            }
        }
        // The overlaid capture is the same frame with the cursor drawn on it somewhere.
        let differs = (0..height).any(|y| (0..width).any(|x| plain_shm.pixel(x, y) != overlaid_shm.pixel(x, y)));
        assert!(
            differs,
            "the overlaid capture draws the cursor the plain one leaves out"
        );
    });
}

#[test]
fn a_second_image_copy_frame_reports_only_the_changed_region() {
    let session = Session::start();
    session.run(|session| {
        let mut app = Client::app(session.socket());
        let window = app.map_window("org.gnoblin.Damaged", "Damaged", 200, 150, RED);
        let geometry = session.only_window();

        let mut capture = Client::capturer(session.socket());
        let output = capture.outputs.first().expect("an output").clone();
        let manager = capture.image_copy.clone().expect("a capture client");
        let sources = capture.output_source.clone().expect("a capture client");
        let source = sources.create_source(&output, &capture.qh, ());
        let copy_session = manager.create_session(
            &source,
            ext_image_copy_capture_manager_v1::Options::empty(),
            &capture.qh,
            (),
        );
        capture.wait_until(|state| state.session_done >= 1, "the session constraints");
        let (width, height) = capture.session_geometry();

        // The first frame of a session always carries full damage.
        let shm = Shm::new(&capture, width, height, 0);
        let frame = copy_session.create_frame(&capture.qh, ());
        frame.attach_buffer(&shm.buffer);
        frame.damage_buffer(0, 0, width as i32, height as i32);
        frame.capture();
        capture.wait_until(|state| state.frame_ready >= 1, "the first frame ready");
        assert_eq!(
            capture.state.frame_damage,
            vec![Damage {
                x: 0,
                y: 0,
                width: width as i32,
                height: height as i32
            }],
            "the first frame damages the whole buffer"
        );
        assert_eq!(shm.pixel(geometry.x as u32 + 5, geometry.y as u32 + 5), RED);
        frame.destroy();

        // The client redraws one corner of its window; only that rectangle changed.
        app.damage_and_wait(&window, 0, 0, 40, 30);
        capture.state.frame_damage.clear();
        let frame = copy_session.create_frame(&capture.qh, ());
        frame.attach_buffer(&shm.buffer);
        frame.damage_buffer(0, 0, width as i32, height as i32);
        let before = capture.state.frame_ready;
        frame.capture();
        capture.wait_until(|state| state.frame_ready > before, "the second frame ready");

        let damage = &capture.state.frame_damage;
        assert!(!damage.is_empty(), "the second frame reports the region that changed");
        let whole_output = Damage {
            x: 0,
            y: 0,
            width: width as i32,
            height: height as i32,
        };
        assert_ne!(
            damage.as_slice(),
            &[whole_output],
            "the second frame does not damage the whole output"
        );
        for rect in damage {
            assert!(
                rect.x >= geometry.x && rect.y >= geometry.y,
                "every damaged rectangle is inside the window that changed, got {rect:?} for {geometry:?}"
            );
        }
        // The client's buffer still holds the window's pixels where it did not change.
        assert_eq!(shm.pixel(geometry.x as u32 + 5, geometry.y as u32 + 5), RED);
    });
}

#[test]
fn a_capture_during_the_lock_is_refused() {
    let session = Session::start();
    session.run(|session| {
        let mut app = Client::app(session.socket());
        let _window = app.map_window("org.gnoblin.Hidden", "Hidden", 200, 150, RED);
        session.only_window();

        let mut locker = Client::locker(session.socket());
        locker.lock_and_cover();
        session.wait_for_lock(LockState::Locked);

        let mut capture = Client::capturer(session.socket());
        let frame = capture.screencopy(0);
        // The frame object exists and is refused: the client may not even allocate a
        // buffer for an output it cannot see.
        capture.wait_until(|state| state.screencopy_failed >= 1, "the refused screencopy frame");
        assert_eq!(capture.state.screencopy_ready, 0, "no frame was produced");
        assert_eq!(
            capture.state.screencopy_buffer, None,
            "a covered session advertises no buffer"
        );
        let _ = frame;

        // The modern protocol refuses the session itself, before any geometry reaches it.
        let output = capture.outputs.first().expect("an output").clone();
        let manager = capture.image_copy.clone().expect("a capture client");
        let sources = capture.output_source.clone().expect("a capture client");
        let source = sources.create_source(&output, &capture.qh, ());
        let _copy_session = manager.create_session(
            &source,
            ext_image_copy_capture_manager_v1::Options::empty(),
            &capture.qh,
            (),
        );
        capture.roundtrip();
        capture.roundtrip();
        assert_eq!(
            capture.state.session_buffer_size, None,
            "a locked session learns no geometry"
        );
        assert_eq!(capture.state.session_done, 0, "and receives no constraints");
    });
}

#[test]
fn a_refused_frame_never_repeats_the_previous_pixels() {
    let session = Session::start();
    session.run(|session| {
        let mut app = Client::app(session.socket());
        let _window = app.map_window("org.gnoblin.Stale", "Stale", 200, 150, RED);
        let geometry = session.only_window();

        let mut capture = Client::capturer(session.socket());
        let frame = capture.screencopy(0);
        let (width, height, _stride, _format) = capture.screencopy_geometry();
        let first = Shm::new(&capture, width, height, 0);
        frame.copy(&first.buffer);
        capture.wait_until(|state| state.screencopy_ready >= 1, "the screencopy frame ready");
        assert_eq!(first.pixel(geometry.x as u32 + 5, geometry.y as u32 + 5), RED);
        frame.destroy();

        let mut locker = Client::locker(session.socket());
        locker.lock_and_cover();
        session.wait_for_lock(LockState::Locked);

        // A second capture, into a fresh buffer: it fails and the buffer keeps whatever
        // the client left in it, which is zero. A compositor that answered from the
        // previous frame would leave red here.
        let frame = capture.screencopy(0);
        let refused = Shm::new(&capture, width, height, 0);
        frame.copy(&refused.buffer);
        capture.wait_until(|state| state.screencopy_failed >= 1, "the refused frame");
        assert_eq!(capture.state.screencopy_ready, 1, "and no new frame was produced");
        assert!(
            refused.is_uniform(0),
            "a refused capture leaves the client's buffer untouched"
        );
    });
}

#[test]
fn a_stream_started_before_the_lock_stops() {
    let session = Session::start();
    session.run(|session| {
        let mut app = Client::app(session.socket());
        let _window = app.map_window("org.gnoblin.Streamed", "Streamed", 200, 150, RED);
        session.only_window();

        let mut capture = Client::capturer(session.socket());
        let output = capture.outputs.first().expect("an output").clone();
        let manager = capture.image_copy.clone().expect("a capture client");
        let sources = capture.output_source.clone().expect("a capture client");
        let source = sources.create_source(&output, &capture.qh, ());
        let copy_session = manager.create_session(
            &source,
            ext_image_copy_capture_manager_v1::Options::empty(),
            &capture.qh,
            (),
        );
        capture.wait_until(|state| state.session_done >= 1, "the session constraints");
        let (width, height) = capture.session_geometry();
        let shm = Shm::new(&capture, width, height, 0);
        let frame = copy_session.create_frame(&capture.qh, ());
        frame.attach_buffer(&shm.buffer);
        frame.damage_buffer(0, 0, width as i32, height as i32);
        frame.capture();
        capture.wait_until(|state| state.frame_ready >= 1, "the first frame before the lock");
        frame.destroy();

        let mut locker = Client::locker(session.socket());
        locker.lock_and_cover();
        session.wait_for_lock(LockState::Locked);

        // The stream was opened before the lock and is cut by it: the client hears
        // `stopped` without asking for another frame.
        capture.wait_until(|state| state.session_stopped >= 1, "the session stopped");
        let next = copy_session.create_frame(&capture.qh, ());
        next.attach_buffer(&shm.buffer);
        next.capture();
        capture.wait_until(|state| state.frame_failed >= 1, "the frame of a stopped session");
        assert_eq!(capture.state.frame_ready, 1, "no frame survived the lock");
    });
}

#[test]
fn a_session_ends_when_its_client_disconnects() {
    let session = Session::start();
    session.run(|session| {
        let mut app = Client::app(session.socket());
        let _window = app.map_window("org.gnoblin.Leaving", "Leaving", 200, 150, RED);
        session.only_window();

        {
            let mut capture = Client::capturer(session.socket());
            let output = capture.outputs.first().expect("an output").clone();
            let manager = capture.image_copy.clone().expect("a capture client");
            let sources = capture.output_source.clone().expect("a capture client");
            let source = sources.create_source(&output, &capture.qh, ());
            let _copy_session = manager.create_session(
                &source,
                ext_image_copy_capture_manager_v1::Options::empty(),
                &capture.qh,
                (),
            );
            capture.wait_until(|state| state.session_done >= 1, "the session constraints");
            assert_eq!(
                session
                    .wait_for(|observation| observation.capture_sessions() == 1)
                    .capture_sessions(),
                1,
                "the session is in the table"
            );
            // Dropping the client closes the connection, which is a crashed adapter.
        }

        let observation = session.wait_for(|observation| observation.capture_sessions() == 0);
        assert_eq!(observation.capture_sessions(), 0, "the session went with its client");
    });
}

#[test]
fn a_window_source_follows_its_window_and_ends_with_it() {
    let session = Session::start();
    session.run(|session| {
        let mut app = Client::app(session.socket());
        let window = app.map_window("org.gnoblin.Followed", "Followed", 200, 150, RED);
        let geometry = session.only_window();

        let mut capture = Client::capturer(session.socket());
        let manager = capture.image_copy.clone().expect("a capture client");
        let source = capture.toplevel_source_for("Followed");
        let copy_session = manager.create_session(
            &source,
            ext_image_copy_capture_manager_v1::Options::empty(),
            &capture.qh,
            (),
        );
        capture.wait_until(|state| state.session_done >= 1, "the session constraints");
        let (width, height) = capture.session_geometry();
        // The constraints are the window's own rectangle, which is what a toplevel source
        // asks for: the frame it returns is the window, not the output it sits on.
        assert_eq!(
            (width, height),
            (geometry.width, geometry.height),
            "the constraints are the window's own size"
        );

        let shm = Shm::new(&capture, width, height, 0);
        let frame = copy_session.create_frame(&capture.qh, ());
        frame.attach_buffer(&shm.buffer);
        frame.damage_buffer(0, 0, width as i32, height as i32);
        frame.capture();
        capture.wait_until(|state| state.frame_ready >= 1, "the first window frame");
        assert_eq!(shm.pixel(5, 5), RED, "the frame is the window's own pixels");
        frame.destroy();

        // Move the window across the output. A copy that remembered the rectangle from
        // when the session opened would now return the background the window covered before.
        let moved = gnoblin_types::Rect::new(geometry.x + 100, geometry.y + 60, geometry.width, geometry.height);
        session.control.move_window(gnoblin_types::WindowId::new(1), moved);
        session.wait_for(|observation| {
            observation
                .only()
                .is_some_and(|window| window.geometry.x == moved.x && window.geometry.y == moved.y)
        });
        let frame = copy_session.create_frame(&capture.qh, ());
        frame.attach_buffer(&shm.buffer);
        frame.damage_buffer(0, 0, width as i32, height as i32);
        let before = capture.state.frame_ready;
        frame.capture();
        capture.wait_until(|state| state.frame_ready > before, "the frame after the move");
        assert_eq!(shm.pixel(5, 5), RED, "the capture followed the window");
        frame.destroy();

        // Closing the window ends the session: the frame fails and the client is told
        // the session stopped.
        window.toplevel.destroy();
        window.xdg_surface.destroy();
        window.surface.destroy();
        app.roundtrip();
        capture.wait_until(|state| state.session_stopped >= 1, "the session of the closed window");
        // The toplevel list says the window is gone too, which is what a taskbar sees.
        capture.wait_until(|state| state.toplevels_closed >= 1, "the toplevel closed");
    });
}

#[test]
fn a_sandboxed_client_cannot_bind_the_capture_globals() {
    // A sandboxed connection may not see another client's pixels, and the roster is the one
    // answer both capture protocols read.
    let session = Session::start();
    session.run(|session| {
        let sandbox = gnoblin_wayland_testkit::session::sandbox_socket(session.socket());
        let client = Client::app(&sandbox.path);
        let advertised = client.advertised();
        for global in [
            "zwlr_screencopy_manager_v1",
            "ext_image_copy_capture_manager_v1",
            "ext_output_image_capture_source_manager_v1",
            "ext_foreign_toplevel_image_capture_source_manager_v1",
            "ext_foreign_toplevel_list_v1",
        ] {
            assert!(
                !advertised.iter().any(|name| name == global),
                "{global} must not reach a sandboxed connection; it saw {advertised:?}"
            );
        }
        // And binding it anyway fails, because the global is not in the registry list.
        let screens: Result<zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1, _> =
            client.globals.bind(&client.qh, 1..=3, ());
        assert!(screens.is_err(), "a sandboxed connection cannot bind screencopy");

        // The same globals are exactly what the session socket sees, so the denial
        // is the role and not a missing feature.
        let mut capturer = Client::capturer(session.socket());
        let seen = capturer.advertised();
        for global in [
            "zwlr_screencopy_manager_v1",
            "ext_image_copy_capture_manager_v1",
            "ext_output_image_capture_source_manager_v1",
            "ext_foreign_toplevel_image_capture_source_manager_v1",
        ] {
            assert!(
                seen.iter().any(|name| name == global),
                "a connection on the session socket sees {global}; it saw {seen:?}"
            );
        }
        capturer.roundtrip();
    });
}

#[test]
fn a_disabled_protocol_is_not_advertised() {
    // The configured half of the same gate: turning a protocol off in the document
    // hides it from a client that would otherwise see it.
    let mut protocols = gnoblin_config::Protocols::default();
    protocols.toggles.insert(gnoblin_config::Protocol::WlrScreencopy, false);
    let session = Session::start_with(protocols);
    session.run(|session| {
        // Only the registry list is read: binding the capture globals would bind the one
        // this test turned off.
        let mut client = Client::connect(session.socket());
        let advertised = client.advertised();
        assert!(
            !advertised.iter().any(|name| name == "zwlr_screencopy_manager_v1"),
            "a disabled protocol is advertised to nobody; saw {advertised:?}"
        );
        // The other capture globals stay: the configuration names them separately.
        assert!(
            advertised
                .iter()
                .any(|name| name == "ext_image_copy_capture_manager_v1"),
            "the modern protocol is still advertised"
        );
        client.roundtrip();
    });
}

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

impl Dispatch<wl_subcompositor::WlSubcompositor, ()> for App {
    fn event(
        _: &mut Self,
        _: &wl_subcompositor::WlSubcompositor,
        _: <wl_subcompositor::WlSubcompositor as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_subsurface::WlSubsurface, ()> for App {
    fn event(
        _: &mut Self,
        _: &wl_subsurface::WlSubsurface,
        _: <wl_subsurface::WlSubsurface as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_output::WlOutput, ()> for App {
    fn event(
        _: &mut Self,
        _: &wl_output::WlOutput,
        _: <wl_output::WlOutput as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: <wl_callback::WlCallback as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.frame_callbacks += 1;
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_buffer::WlBuffer,
        event: <wl_buffer::WlBuffer as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            state.released_buffers += 1;
        }
    }
}

impl Dispatch<wl_shm::WlShm, ()> for App {
    fn event(
        _: &mut Self,
        _: &wl_shm::WlShm,
        _: <wl_shm::WlShm as Proxy>::Event,
        _: &(),
        _: &Connection,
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
        _: &Connection,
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
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for App {
    fn event(
        _: &mut Self,
        _: &wl_compositor::WlCompositor,
        _: <wl_compositor::WlCompositor as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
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
            let _ = state;
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for App {
    fn event(
        state: &mut Self,
        surface: &xdg_surface::XdgSurface,
        event: <xdg_surface::XdgSurface as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            state.configures += 1;
            state.acks += 1;
            surface.ack_configure(serial);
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
        if let xdg_toplevel::Event::Configure { .. } = event {
            state.toplevel_configures += 1;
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
        match event {
            ext_session_lock_v1::Event::Locked => state.locked += 1,
            ext_session_lock_v1::Event::Finished => state.finished += 1,
            _ => {}
        }
    }
}

impl Dispatch<ext_session_lock_surface_v1::ExtSessionLockSurfaceV1, ()> for App {
    fn event(
        state: &mut Self,
        surface: &ext_session_lock_surface_v1::ExtSessionLockSurfaceV1,
        event: <ext_session_lock_surface_v1::ExtSessionLockSurfaceV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure { serial, width, height } = event {
            state.lock_configures += 1;
            state.lock_width = width as i32;
            state.lock_height = height as i32;
            surface.ack_configure(serial);
        }
    }
}

impl Dispatch<zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
        _: <zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1,
        event: <zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer {
                format: WEnum::Value(format),
                width,
                height,
                stride,
            } => state.screencopy_buffer = Some((width, height, stride, format as u32)),
            zwlr_screencopy_frame_v1::Event::BufferDone => state.screencopy_buffer_done = true,
            zwlr_screencopy_frame_v1::Event::Damage { x, y, width, height } => state.screencopy_damage.push(Damage {
                x: x as i32,
                y: y as i32,
                width: width as i32,
                height: height as i32,
            }),
            zwlr_screencopy_frame_v1::Event::Ready { .. } => state.screencopy_ready += 1,
            zwlr_screencopy_frame_v1::Event::Failed => state.screencopy_failed += 1,
            _ => {}
        }
    }
}

impl Dispatch<ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1,
        _: <ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Each handle carries its own events; the list itself only names them.
    }

    wayland_client::event_created_child!(App, ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1, ()),
    ]);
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
        let handle = ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1::clone(handle);
        match event {
            ext_foreign_toplevel_handle_v1::Event::Identifier { identifier } => {
                state.toplevels.push(Toplevel {
                    handle,
                    identifier,
                    title: String::new(),
                    app_id: String::new(),
                });
            }
            ext_foreign_toplevel_handle_v1::Event::Title { title } => {
                if let Some(entry) = state.toplevels.iter_mut().find(|entry| entry.handle == handle) {
                    entry.title = title;
                }
            }
            ext_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                if let Some(entry) = state.toplevels.iter_mut().find(|entry| entry.handle == handle) {
                    entry.app_id = app_id;
                }
            }
            ext_foreign_toplevel_handle_v1::Event::Closed => state.toplevels_closed += 1,
            _ => {}
        }
    }
}

impl Dispatch<ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
        _: <ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1, ()>
    for App
{
    fn event(
        _: &mut Self,
        _: &ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
        _: <ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl
    Dispatch<
        wayland_protocols::ext::image_capture_source::v1::client::ext_image_capture_source_v1::ExtImageCaptureSourceV1,
        (),
    > for App
{
    fn event(
        _: &mut Self,
        _: &wayland_protocols::ext::image_capture_source::v1::client::ext_image_capture_source_v1::ExtImageCaptureSourceV1,
        _: <wayland_protocols::ext::image_capture_source::v1::client::ext_image_capture_source_v1::ExtImageCaptureSourceV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1,
        _: <ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1,
        event: <ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                state.session_buffer_size = Some((width, height));
            }
            ext_image_copy_capture_session_v1::Event::ShmFormat {
                format: WEnum::Value(format),
            } => state.session_formats.push(format as u32),
            ext_image_copy_capture_session_v1::Event::Done => state.session_done += 1,
            ext_image_copy_capture_session_v1::Event::Stopped => state.session_stopped += 1,
            _ => {}
        }
    }
}

impl Dispatch<ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1,
        event: <ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_frame_v1::Event::Damage { x, y, width, height } => {
                state.frame_damage.push(Damage { x, y, width, height })
            }
            ext_image_copy_capture_frame_v1::Event::Ready => state.frame_ready += 1,
            ext_image_copy_capture_frame_v1::Event::Failed { .. } => state.frame_failed += 1,
            _ => {}
        }
    }
}

/// Captures the window `title` through an image-copy session and returns the frame it wrote.
fn capture_window(capture: &mut Client, title: &str) -> Shm {
    let source = capture.toplevel_source_for(title);
    let manager = capture.image_copy.clone().expect("a capture client");
    let copy_session = manager.create_session(
        &source,
        ext_image_copy_capture_manager_v1::Options::empty(),
        &capture.qh,
        (),
    );
    let sessions = capture.state.session_done;
    capture.wait_until(|state| state.session_done > sessions, "the session constraints");
    let (width, height) = capture.session_geometry();
    let shm = Shm::new(capture, width, height, 0);
    let frame = copy_session.create_frame(&capture.qh, ());
    frame.attach_buffer(&shm.buffer);
    frame.damage_buffer(0, 0, width as i32, height as i32);
    let ready = capture.state.frame_ready;
    frame.capture();
    capture.wait_until(|state| state.frame_ready > ready, "the captured frame");
    frame.destroy();
    shm
}

#[test]
fn a_capture_of_a_placed_window_is_its_placed_rectangle() {
    let session = Session::start();
    session.run(|session| {
        let mut left_app = Client::app(session.socket());
        let mut right_app = Client::app(session.socket());
        let _left = left_app.map_window("org.gnoblin.Left", "Left", 512, 768, RED);
        let _right = right_app.map_window("org.gnoblin.Right", "Right", 512, 768, GREEN);
        // Place the windows side by side, the left one on the left half of the output.
        let observation = session
            .wait_for(|observation| observation.titled("Left").is_some() && observation.titled("Right").is_some());
        let left_id = observation.titled("Left").expect("the left window").id;
        let right_id = observation.titled("Right").expect("the right window").id;
        session
            .control
            .move_window(left_id, gnoblin_types::Rect::new(0, 0, 512, 768));
        session
            .control
            .move_window(right_id, gnoblin_types::Rect::new(512, 0, 512, 768));
        session.wait_for(|observation| {
            observation
                .titled("Left")
                .is_some_and(|window| window.geometry == gnoblin_types::Rect::new(0, 0, 512, 768))
                && observation
                    .titled("Right")
                    .is_some_and(|window| window.geometry == gnoblin_types::Rect::new(512, 0, 512, 768))
        });

        let mut capture = Client::capturer(session.socket());
        // A capture is the window's placed size, not the 800 by 600 cascade a floating window gets.
        let left = capture_window(&mut capture, "Left");
        assert_eq!(
            (left.width, left.height),
            (512, 768),
            "the first capture is the tiled size"
        );
        assert_eq!(
            left.pixel(5, 5),
            RED,
            "the first capture holds the first window's colour"
        );
        assert_eq!(
            left.pixel(506, 762),
            RED,
            "the first capture covers the whole tiled rectangle"
        );

        let right = capture_window(&mut capture, "Right");
        assert_eq!(
            (right.width, right.height),
            (512, 768),
            "the second capture is the tiled size"
        );
        assert_eq!(
            right.pixel(5, 5),
            GREEN,
            "the second capture holds the second window's colour"
        );
        assert_eq!(
            right.pixel(506, 762),
            GREEN,
            "the second capture covers the whole tiled rectangle"
        );
    });
}

/// A window's capture is the window and not the output it is on: what hangs past the window is in it, and a window that
/// lies over it is not.
#[test]
fn a_capture_of_a_window_holds_its_popup_and_not_the_window_over_it() {
    let session = Session::start();
    session.run(|session| {
        let mut app = Client::app(session.socket());
        let window = app.map_window("org.gnoblin.Red", "Red", 200, 150, RED);
        let subcompositor: wl_subcompositor::WlSubcompositor = app
            .globals
            .bind(&app.qh, 1..=1, ())
            .expect("the session advertises wl_subcompositor");
        let child = app.compositor.create_surface(&app.qh, ());
        let subsurface = subcompositor.get_subsurface(&child, &window.surface, &app.qh, ());
        subsurface.set_position(180, 100);
        let shm = Shm::new(&app, 60, 40, GREEN);
        child.attach(Some(&shm.buffer), 0, 0);
        child.damage(0, 0, 60, 40);
        child.commit();
        app.damage_and_wait(&window, 0, 0, 1, 1);
        let mut over_app = Client::app(session.socket());
        let _over = over_app.map_window("org.gnoblin.Over", "Over", 200, 150, 0xFF00_00FF);
        let observation =
            session.wait_for(|observation| observation.titled("Red").is_some() && observation.titled("Over").is_some());
        let red_id = observation.titled("Red").expect("the red window").id;
        let over_id = observation.titled("Over").expect("the window over it").id;
        session
            .control
            .move_window(red_id, gnoblin_types::Rect::new(0, 0, 200, 150));
        session
            .control
            .move_window(over_id, gnoblin_types::Rect::new(100, 0, 200, 150));
        session.wait_for(|observation| {
            observation
                .titled("Over")
                .is_some_and(|window| window.geometry == gnoblin_types::Rect::new(100, 0, 200, 150))
        });

        let mut capture = Client::capturer(session.socket());
        let picture = capture_window(&mut capture, "Red");
        assert_eq!(
            (picture.width, picture.height),
            (240, 150),
            "the window and the part of its subsurface that hangs past it"
        );
        assert_eq!(picture.pixel(5, 5), RED, "the window's own pixels");
        assert_eq!(picture.pixel(150, 50), RED, "not the window that lies over it");
        assert_eq!(picture.pixel(220, 120), GREEN, "what hangs past the window is in it");
        assert_eq!(picture.pixel(220, 20), 0, "and what nothing covers is clear");
    });
}

#[test]
fn a_window_the_plugin_marks_secure_is_masked_in_its_capture() {
    let session = Session::start();
    session.run(|session| {
        let mut secret_app = Client::app(session.socket());
        let mut plain_app = Client::app(session.socket());
        let _secret = secret_app.map_window("org.gnoblin.Secret", "Secret", 512, 768, RED);
        let _plain = plain_app.map_window("org.gnoblin.Plain", "Plain", 512, 768, GREEN);
        let observation = session
            .wait_for(|observation| observation.titled("Secret").is_some() && observation.titled("Plain").is_some());
        let secret_id = observation.titled("Secret").expect("the secure window").id;
        session
            .control
            .move_window(secret_id, gnoblin_types::Rect::new(0, 0, 512, 768));
        session.wait_for(|observation| {
            observation
                .titled("Secret")
                .is_some_and(|window| window.geometry == gnoblin_types::Rect::new(0, 0, 512, 768))
        });

        // The plugin marks the window the way a stock rule does: it writes `secure` on the window's node.
        session.mark_secure("org.gnoblin.Secret", true);

        let mut capture = Client::capturer(session.socket());
        let secret = capture_window(&mut capture, "Secret");
        assert_ne!(
            secret.pixel(5, 5),
            RED,
            "the secure window's capture does not hold its colour"
        );
        assert_ne!(
            secret.pixel(506, 762),
            RED,
            "the whole secure window is masked, not only its corner"
        );

        // The unmarked window beside it still captures its colour, so the masking is the plugin's doing.
        let plain = capture_window(&mut capture, "Plain");
        assert_eq!(
            plain.pixel(5, 5),
            GREEN,
            "the window the plugin did not mark keeps its colour"
        );
    });
}

#[test]
fn a_plugin_that_clears_the_secure_mark_unmasks_the_window() {
    let session = Session::start();
    session.run(|session| {
        let mut secret_app = Client::app(session.socket());
        let _secret = secret_app.map_window("org.gnoblin.Secret", "Secret", 512, 768, RED);
        session.wait_for(|observation| observation.titled("Secret").is_some());

        session.mark_secure("org.gnoblin.Secret", true);
        let mut capture = Client::capturer(session.socket());
        assert_ne!(
            capture_window(&mut capture, "Secret").pixel(5, 5),
            RED,
            "the plugin's mark masks the window"
        );

        // The plugin's write is applied by the compositor loop, which the capture also waits on, so the
        // window is captured again until the cleared mark shows, under a deadline rather than a fixed sleep.
        session.mark_secure("org.gnoblin.Secret", false);
        let deadline = Instant::now() + Duration::from_secs(5);
        while capture_window(&mut capture, "Secret").pixel(5, 5) != RED {
            assert!(
                Instant::now() < deadline,
                "the cleared mark did not unmask the window within 5 seconds"
            );
            thread::sleep(Duration::from_millis(20));
        }
    });
}

/// A View over a secure window is masked in a capture of the output: the View draws the window's pixels above
/// everything, and an output capture, which is what the portal's screen cast and screenshot read, must not carry them.
#[test]
fn a_view_of_a_secure_window_is_masked_in_a_capture_of_the_output() {
    a_view_over_a_secure_window_is_masked_in_an_output_capture(Session::start());
}

/// The same with the View drawn on the GPU: the GLES renderer draws the View as a texture, and the capture of the
/// output replaces that layer, whose texture holds the window's real pixels, as it replaces the window.
#[test]
fn a_view_drawn_on_the_gpu_over_a_secure_window_is_masked_in_a_capture_of_the_output() {
    if let Some(session) = Session::start_gles() {
        a_view_over_a_secure_window_is_masked_in_an_output_capture(session);
    }
}

fn a_view_over_a_secure_window_is_masked_in_an_output_capture(session: Session) {
    session.run(|session| {
        let mut app = Client::app(session.socket());
        let _secret = app.map_window("org.gnoblin.Secret", "Secret", 512, 768, RED);
        let observation = session.wait_for(|observation| observation.titled("Secret").is_some());
        let secret_id = observation.titled("Secret").expect("the window").id;
        session
            .control
            .move_window(secret_id, gnoblin_types::Rect::new(0, 0, 512, 768));
        session.wait_for(|observation| {
            observation
                .titled("Secret")
                .is_some_and(|window| window.geometry == gnoblin_types::Rect::new(0, 0, 512, 768))
        });
        // The View sits beside the window, so the pixel read below is the View's and never the window's own.
        session.view_of_window("org.gnoblin.Secret", 600.0, 0.0, 64.0);
        let view = gnoblin_types::Rect::new(600, 0, 64, 64);

        let mut capture = Client::capturer(session.socket());
        assert_eq!(
            screencopy_window_pixel_until(&mut capture, view, RED),
            RED,
            "the View shows the window while it is not secure, so the test reads the View"
        );

        session.mark_secure("org.gnoblin.Secret", true);
        assert_ne!(
            screencopy_window_pixel_where(&mut capture, view, |pixel| pixel != RED),
            RED,
            "the secure window's pixels, drawn through the View, never reach a capture of the output"
        );
        for _ in 0..5 {
            assert_ne!(
                screencopy_window_pixel_where(&mut capture, view, |_| true),
                RED,
                "a later capture of the output is masked too"
            );
        }

        session.mark_secure("org.gnoblin.Secret", false);
        assert_eq!(
            screencopy_window_pixel_until(&mut capture, view, RED),
            RED,
            "a cleared mark shows the window through the View again"
        );
    });
}

/// The red window's pixels under the colour filter: red inverts to cyan.
const CYAN: u32 = 0xFF00_FFFF;

/// Screencopies the output until the pixel inside the window reads `expected`, or fails.
fn screencopy_window_pixel_until(capture: &mut Client, geometry: gnoblin_types::Rect, expected: u32) -> u32 {
    screencopy_window_pixel_where(capture, geometry, |pixel| pixel == expected)
}

/// Screencopies the output until `done` accepts the pixel inside the window, or times out, and
/// returns the pixel read last.
fn screencopy_window_pixel_where(
    capture: &mut Client,
    geometry: gnoblin_types::Rect,
    done: impl Fn(u32) -> bool,
) -> u32 {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let frame = capture.screencopy(0);
        let (width, height, _stride, _format) = capture.screencopy_geometry();
        let shm = Shm::new(capture, width, height, 0);
        frame.copy(&shm.buffer);
        let ready_before = capture.state.screencopy_ready;
        capture.wait_until(
            |state| state.screencopy_ready > ready_before,
            "the screencopy frame ready",
        );
        let pixel = shm.pixel(geometry.x as u32 + 5, geometry.y as u32 + 5);
        if done(pixel) || Instant::now() >= deadline {
            return pixel;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn with_no_accessibility_section_the_window_pixels_are_not_filtered() {
    let session = Session::start();
    session.run(|session| {
        let mut app = Client::app(session.socket());
        let _window = app.map_window("org.gnoblin.Red", "Red", 200, 150, RED);
        let geometry = session.only_window();

        let mut capture = Client::capturer(session.socket());
        let pixel = screencopy_window_pixel_until(&mut capture, geometry, RED);
        assert_eq!(pixel, RED, "an empty last-good leaves the window's colours alone");
    });
}

#[test]
fn a_ring_is_counted_and_the_core_draws_nothing_for_it() {
    // The visual bell is the bundled `visual-bell` plugin's: the core counts the ring, which the `session` object tells
    // plugins, and draws no flash of its own.
    let session = Session::start();
    session.run(|session| {
        let mut app = Client::app(session.socket());
        let _window = app.map_window("org.gnoblin.Red", "Red", 200, 150, RED);
        let geometry = session.only_window();
        let bell: xdg_system_bell_v1::XdgSystemBellV1 = app
            .globals
            .bind(&app.qh, 1..=1, ())
            .expect("the session advertises xdg_system_bell_v1");

        let mut capture = Client::capturer(session.socket());
        let before = screencopy_window_pixel_until(&mut capture, geometry, RED);
        assert_eq!(before, RED, "the window starts unflashed");

        bell.ring(None);
        app.roundtrip();
        session.wait_for(|snapshot| snapshot.bells() == 1);
        let unflashed = screencopy_window_pixel_until(&mut capture, geometry, RED);
        assert_eq!(unflashed, RED, "the core flashes nothing for a ring");
    });
}

impl Dispatch<xdg_system_bell_v1::XdgSystemBellV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &xdg_system_bell_v1::XdgSystemBellV1,
        _: xdg_system_bell_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

#[test]
fn a_committed_colour_filter_applies_to_the_next_frame_without_a_restart() {
    let session = Session::start();
    session.run(|session| {
        let mut app = Client::app(session.socket());
        let _window = app.map_window("org.gnoblin.Red", "Red", 200, 150, RED);
        let geometry = session.only_window();

        let mut capture = Client::capturer(session.socket());
        let before = screencopy_window_pixel_until(&mut capture, geometry, RED);
        assert_eq!(before, RED, "the window starts unfiltered");

        // The invert transform: each channel becomes 1 minus itself.
        let invert = [
            [-1.0, 0.0, 0.0, 0.0, 1.0],
            [0.0, -1.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, -1.0, 0.0, 1.0],
            [0.0, 0.0, 0.0, 1.0, 0.0],
        ];
        session
            .control
            .setting_set(gnoblin_wayland::Setting::ColourFilter(Some(invert)));
        let after = screencopy_window_pixel_until(&mut capture, geometry, CYAN);
        assert_eq!(after, CYAN, "the committed invert filter reaches the next frame");
    });
}
