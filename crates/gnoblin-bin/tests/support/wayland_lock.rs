//! A Wayland session locker, as a real lock program is: `ext_session_lock_v1` with a lock surface on every output, each filled
//! with one colour at the size it was configured to. It takes the lock the way a locker does and gives it back the way a locker
//! does once its user is satisfied (`unlock_and_destroy`), which is how a test of the real binary, whose password check is PAM's,
//! unlocks the session.
#![allow(dead_code)]

use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::path::Path;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_buffer, wl_compositor, wl_output, wl_registry, wl_shm, wl_shm_pool, wl_surface};
use wayland_client::{Connection as WaylandConnection, Dispatch, EventQueue, Proxy as _, QueueHandle};
use wayland_protocols::ext::session_lock::v1::client::ext_session_lock_manager_v1::ExtSessionLockManagerV1;
use wayland_protocols::ext::session_lock::v1::client::ext_session_lock_surface_v1::{self, ExtSessionLockSurfaceV1};
use wayland_protocols::ext::session_lock::v1::client::ext_session_lock_v1::{self, ExtSessionLockV1};

/// What every lock surface is filled with (opaque, dark).
const FILL: u32 = 0xff10_1018;

/// One lock surface, and the size it was last configured to.
struct LockSurface {
    surface: wl_surface::WlSurface,
    lock_surface: ExtSessionLockSurfaceV1,
}

#[derive(Default)]
struct App {
    /// Whether the session said `locked`: the cover is proven on every output.
    locked: bool,
    /// Whether the session said `finished`: it will not honour this lock.
    finished: bool,
    /// Configures not answered yet: the lock surface, its serial and size.
    configures: Vec<(ExtSessionLockSurfaceV1, u32, u32, u32)>,
}

/// A locker connected to the session.
pub struct Locker {
    _connection: WaylandConnection,
    queue: EventQueue<App>,
    qh: QueueHandle<App>,
    app: App,
    compositor: wl_compositor::WlCompositor,
    shm: wl_shm::WlShm,
    manager: ExtSessionLockManagerV1,
    outputs: Vec<wl_output::WlOutput>,
    lock: Option<ExtSessionLockV1>,
    surfaces: Vec<LockSurface>,
}

impl Locker {
    pub fn connect(socket: &Path) -> Locker {
        let stream = UnixStream::connect(socket).expect("the session is listening");
        let connection = WaylandConnection::from_socket(stream).expect("a client connection");
        let (globals, queue) = registry_queue_init::<App>(&connection).expect("the global list");
        let qh = queue.handle();
        let compositor = globals.bind(&qh, 4..=4, ()).expect("wl_compositor");
        let shm = globals.bind(&qh, 1..=1, ()).expect("wl_shm");
        let manager = globals.bind(&qh, 1..=1, ()).expect("ext_session_lock_manager_v1");
        let outputs: Vec<(u32, u32)> = globals.contents().with_list(|list| {
            list.iter()
                .filter(|global| global.interface == "wl_output")
                .map(|global| (global.name, global.version.min(4)))
                .collect()
        });
        let outputs = outputs
            .into_iter()
            .map(|(name, version)| globals.registry().bind(name, version, &qh, ()))
            .collect();
        Locker {
            _connection: connection,
            queue,
            qh,
            app: App::default(),
            compositor,
            shm,
            manager,
            outputs,
            lock: None,
            surfaces: Vec::new(),
        }
    }

    /// Asks for the lock and makes a lock surface on every output, as a lock program does at once.
    pub fn lock(&mut self) {
        self.app.locked = false;
        self.app.finished = false;
        let lock = self.manager.lock(&self.qh, ());
        for output in &self.outputs {
            let surface = self.compositor.create_surface(&self.qh, ());
            let lock_surface = lock.get_lock_surface(&surface, output, &self.qh, ());
            self.surfaces.push(LockSurface { surface, lock_surface });
        }
        self.lock = Some(lock);
        self.roundtrip();
    }

    /// Gives the lock back, as the owner does once its user is satisfied.
    pub fn unlock(&mut self) {
        self.lock.take().expect("a lock").unlock_and_destroy();
        self.roundtrip();
        for LockSurface { surface, lock_surface } in self.surfaces.drain(..) {
            lock_surface.destroy();
            surface.destroy();
        }
        self.roundtrip();
    }

    /// Whether the session has proven its cover and said `locked`.
    pub fn is_locked(&self) -> bool {
        self.app.locked
    }

    /// Whether the session refused the lock.
    pub fn is_finished(&self) -> bool {
        self.app.finished
    }

    /// Reads what the session sent and draws every lock surface it configured.
    pub fn roundtrip(&mut self) {
        self.queue.roundtrip(&mut self.app).expect("the locker's round trip");
        for (lock_surface, serial, width, height) in std::mem::take(&mut self.app.configures) {
            lock_surface.ack_configure(serial);
            let size = (
                i32::try_from(width).expect("a width"),
                i32::try_from(height).expect("a height"),
            );
            if let Some(entry) = self.surfaces.iter().find(|entry| entry.lock_surface == lock_surface) {
                draw(&self.shm, &self.qh, &entry.surface, size);
            }
        }
        self.queue.roundtrip(&mut self.app).expect("the locker's round trip");
    }
}

/// Commits a buffer of `size` filled with [`FILL`] to `surface`.
fn draw(shm: &wl_shm::WlShm, qh: &QueueHandle<App>, surface: &wl_surface::WlSurface, (width, height): (i32, i32)) {
    let mut file = tempfile::tempfile().expect("a shared memory file");
    let pixels = FILL
        .to_le_bytes()
        .repeat(usize::try_from(width * height).expect("a size"));
    std::io::Write::write_all(&mut file, &pixels).expect("the locker's pixels");
    let pool = shm.create_pool(file.as_fd(), width * height * 4, qh, ());
    let buffer = pool.create_buffer(0, width, height, width * 4, wl_shm::Format::Argb8888, qh, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.damage_buffer(0, 0, width, height);
    surface.commit();
}

wayland_client::delegate_noop!(App: ignore wl_compositor::WlCompositor);
wayland_client::delegate_noop!(App: ignore wl_surface::WlSurface);
wayland_client::delegate_noop!(App: ignore wl_shm::WlShm);
wayland_client::delegate_noop!(App: ignore wl_shm_pool::WlShmPool);
wayland_client::delegate_noop!(App: ignore wl_buffer::WlBuffer);
wayland_client::delegate_noop!(App: ignore wl_output::WlOutput);
wayland_client::delegate_noop!(App: ignore ExtSessionLockManagerV1);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for App {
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

impl Dispatch<ExtSessionLockV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        _: &(),
        _: &WaylandConnection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_session_lock_v1::Event::Locked => app.locked = true,
            ext_session_lock_v1::Event::Finished => app.finished = true,
            _ => {}
        }
    }
}

impl Dispatch<ExtSessionLockSurfaceV1, ()> for App {
    fn event(
        app: &mut Self,
        lock_surface: &ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        _: &(),
        _: &WaylandConnection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure { serial, width, height } = event {
            app.configures
                .retain(|(known, ..)| known.id().protocol_id() != lock_surface.id().protocol_id());
            app.configures.push((lock_surface.clone(), serial, width, height));
        }
    }
}
