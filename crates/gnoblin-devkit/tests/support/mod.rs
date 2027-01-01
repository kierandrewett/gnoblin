//! What the devkit's integration tests share: the private prefix their sessions run from, and a Wayland client in a
//! session.

#![allow(dead_code)]

use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

/// The size of the test client's buffer.
pub const CLIENT_SIZE: (i32, i32) = (200, 150);

/// The private prefix every test's session runs from, laid out once, before any test starts a process (a copy still open
/// for writing in a forked child would make its exec fail with "text file busy").
///
/// It is a directory in the target directory, of hard links to the staged files: the launcher finds the libraries beside
/// its own file (`$ORIGIN/../lib`) and the core the bundled plugins beside the file it is mapped from
/// (`<libdir>/gnoblin/plugins`), so a symbolic link, which resolves to the target directory, would find neither. A static
/// is never dropped, so the prefixes earlier runs left are removed first; their links would keep old builds on disk.
static PREFIX: LazyLock<tempfile::TempDir> = LazyLock::new(|| {
    const NAME: &str = "gnoblin-devkit-prefix-";
    let launcher = std::env::var_os("GNOBLIN_LAUNCHER").map_or_else(
        || PathBuf::from(env!("CARGO_BIN_EXE_gnoblin-devkit")).with_file_name("gnoblin"),
        PathBuf::from,
    );
    assert!(
        launcher.is_file(),
        "{} is not there: build it (`cargo build -p gnoblin-bin`) and stage it (`cargo xtask stage`), or set GNOBLIN_LAUNCHER",
        launcher.display()
    );
    let built = launcher.parent().expect("the launcher's directory");
    for entry in std::fs::read_dir(built)
        .expect("the launcher's directory lists")
        .flatten()
    {
        if entry.file_name().to_string_lossy().starts_with(NAME) {
            std::fs::remove_dir_all(entry.path()).expect("an earlier run's prefix is removed");
        }
    }
    let root = tempfile::Builder::new()
        .prefix(NAME)
        .tempdir_in(built)
        .expect("a prefix");
    let plugins = root.path().join("lib/gnoblin/plugins");
    std::fs::create_dir_all(root.path().join("bin")).expect("bin");
    std::fs::create_dir_all(&plugins).expect("lib/gnoblin/plugins");
    // The staged names are symbolic links to Cargo's files; the prefix links those files under the staged names.
    let link = |from: PathBuf, to: PathBuf| {
        let file = std::fs::canonicalize(&from).unwrap_or_else(|error| panic!("{}: {error}", from.display()));
        std::fs::hard_link(&file, &to)
            .unwrap_or_else(|error| panic!("{} -> {}: {error}", file.display(), to.display()));
    };
    link(launcher.clone(), root.path().join("bin/gnoblin"));
    for library in [
        "libgnoblin-core.so.1",
        "libgnoblin-std.so.1",
        "libgnoblin-services.so.1",
    ] {
        link(built.join(library), root.path().join("lib").join(library));
    }
    for name in gnoblin_kdl::BUNDLED {
        let file = format!("lib{}.so", name.replace('-', "_"));
        assert!(
            built.join(&file).is_file(),
            "{} is missing: `cargo xtask stage` builds the bundled plugins",
            built.join(&file).display()
        );
        link(built.join(&file), plugins.join(&file));
    }
    root
});

/// The variable a test's child process (`a_term_signal_stops_…`) reads its parent's prefix from, so it does not lay out
/// one of its own (which removes the prefixes it finds, the parent's among them).
pub const PREFIX_VARIABLE: &str = "GNOBLIN_DEVKIT_TEST_PREFIX";

/// The prefix this test process runs sessions from: its parent's when it is a test's child process, else its own.
pub fn prefix() -> &'static Path {
    static SHARED: LazyLock<Option<PathBuf>> = LazyLock::new(|| std::env::var_os(PREFIX_VARIABLE).map(PathBuf::from));
    match SHARED.as_deref() {
        Some(shared) => shared,
        None => PREFIX.path(),
    }
}

// ---- a Wayland client in the session ----------------------------------------------------------------------------------

/// What the test client saw of the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    Enter,
    Button(u32, bool),
}

/// A toplevel with a `CLIENT_SIZE` buffer, dispatched on a thread of its own until the session ends.
pub struct TestClient {
    seen: Arc<Mutex<Vec<Seen>>>,
    frames: Arc<AtomicU64>,
}

impl TestClient {
    /// A client that draws its buffer once.
    pub fn start(socket: &Path, title: &str) -> Self {
        Self::connect(socket, title, false, None)
    }

    /// A client that draws a new picture for every frame callback the session sends, as an animation does: its frame
    /// count grows while the session draws its output, and stops when the session stops.
    pub fn start_animated(socket: &Path, title: &str) -> Self {
        Self::connect(socket, title, true, None)
    }

    /// [`TestClient::start_animated`] for a client that redraws only `region` (x, y, width, height) of its picture after
    /// the first frame, and damages only that, as a clock or a progress bar does.
    pub fn start_animated_region(socket: &Path, title: &str, region: (i32, i32, i32, i32)) -> Self {
        Self::connect(socket, title, true, Some(region))
    }

    fn connect(socket: &Path, title: &str, animate: bool, region: Option<(i32, i32, i32, i32)>) -> Self {
        let stream = UnixStream::connect(socket).expect("the session's Wayland socket");
        let connection = Connection::from_socket(stream).expect("a Wayland connection");
        let mut queue: EventQueue<ClientState> = connection.new_event_queue();
        let handle = queue.handle();
        connection.display().get_registry(&handle, ());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let frames = Arc::new(AtomicU64::new(0));
        let mut state = ClientState {
            seen: Arc::clone(&seen),
            frames: animate.then(|| Arc::clone(&frames)),
            compositor: None,
            shm: None,
            wm_base: None,
            seat: None,
            pointer: None,
            surface: None,
            buffers: Vec::new(),
            region,
        };
        queue.roundtrip(&mut state).expect("the registry");
        let (Some(compositor), Some(shm), Some(wm_base)) = (&state.compositor, &state.shm, &state.wm_base) else {
            panic!("the session offers wl_compositor, wl_shm and xdg_wm_base");
        };
        let surface = compositor.create_surface(&handle, ());
        let xdg = wm_base.get_xdg_surface(&surface, &handle, ());
        let toplevel = xdg.get_toplevel(&handle, ());
        toplevel.set_title(title.to_owned());
        toplevel.set_app_id(title.to_owned());
        surface.commit();
        // A client that redraws a region has pictures that differ there only; any other differs everywhere.
        let second = if region.is_some() { 0x80 } else { 0x60 };
        state.buffers = vec![
            buffer(shm, &handle, 0x80, region, 0x80),
            buffer(shm, &handle, second, region, 0x60),
        ];
        state.surface = Some(surface);
        std::thread::Builder::new()
            .name("devkit-test-client".to_owned())
            .spawn(move || {
                let _keep = (xdg, toplevel);
                while queue.blocking_dispatch(&mut state).is_ok() {}
            })
            .expect("the client thread");
        Self { seen, frames }
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn saw(&self, test: impl Fn(&Seen) -> bool) -> bool {
        self.seen().iter().any(test)
    }

    /// How many frame callbacks an animated client has drawn for.
    pub fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }
}

/// A `CLIENT_SIZE` opaque `argb8888` buffer of grey `level` in a temporary file, with `region` (x, y, width, height) in
/// grey `inside` when there is one.
fn buffer(
    shm: &wl_shm::WlShm,
    handle: &QueueHandle<ClientState>,
    level: u8,
    region: Option<(i32, i32, i32, i32)>,
    inside: u8,
) -> wl_buffer::WlBuffer {
    use std::io::Write as _;
    let (width, height) = CLIENT_SIZE;
    let stride = width * 4;
    let size = stride * height;
    let mut file = tempfile::tempfile().expect("a buffer file");
    let mut pixels: Vec<u8> = [level, level, level, 0xff]
        .into_iter()
        .cycle()
        .take(usize::try_from(size).expect("a small buffer"))
        .collect();
    if let Some((x, y, region_width, region_height)) = region {
        for row in y..y + region_height {
            for column in x..x + region_width {
                let at = usize::try_from((row * width + column) * 4).expect("a pixel of the buffer");
                pixels[at..at + 3].fill(inside);
            }
        }
    }
    file.write_all(&pixels).expect("the pixels");
    let pool = shm.create_pool(file.as_fd(), size, handle, ());
    let buffer = pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, handle, ());
    pool.destroy();
    buffer
}

struct ClientState {
    seen: Arc<Mutex<Vec<Seen>>>,
    /// The frame callbacks drawn for, when the client animates.
    frames: Option<Arc<AtomicU64>>,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    surface: Option<wl_surface::WlSurface>,
    /// The pictures it draws, in turn when it animates.
    buffers: Vec<wl_buffer::WlBuffer>,
    /// The rectangle an animated client redraws after its first frame, when it redraws only part of its picture.
    region: Option<(i32, i32, i32, i32)>,
}

impl ClientState {
    /// Draws picture `index` and, when the client animates, asks for the frame callback that draws the next.
    fn draw(&self, index: usize, handle: &QueueHandle<Self>) {
        let (Some(surface), Some(buffer)) = (&self.surface, self.buffers.get(index % self.buffers.len().max(1))) else {
            return;
        };
        surface.attach(Some(buffer), 0, 0);
        // The first picture is damaged whole; a client that redraws a region damages only it from then on.
        match self.region {
            Some((x, y, width, height)) if index > 0 => surface.damage(x, y, width, height),
            _ => surface.damage(0, 0, CLIENT_SIZE.0, CLIENT_SIZE.1),
        }
        if self.frames.is_some() {
            surface.frame(handle, ());
        }
        surface.commit();
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for ClientState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => state.compositor = Some(registry.bind(name, version.min(4), handle, ())),
                "wl_shm" => state.shm = Some(registry.bind(name, 1, handle, ())),
                "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 1, handle, ())),
                "wl_seat" if state.seat.is_none() => state.seat = Some(registry.bind(name, version.min(5), handle, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for ClientState {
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

impl Dispatch<xdg_surface::XdgSurface, ()> for ClientState {
    fn event(
        state: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            state.draw(0, handle);
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for ClientState {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
            && capabilities.contains(wl_seat::Capability::Pointer)
            && state.pointer.is_none()
        {
            state.pointer = Some(seat.get_pointer(handle, ()));
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for ClientState {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let seen = match event {
            wl_pointer::Event::Enter { .. } => Seen::Enter,
            wl_pointer::Event::Button {
                button,
                state: WEnum::Value(button_state),
                ..
            } => Seen::Button(button, button_state == wl_pointer::ButtonState::Pressed),
            _ => return,
        };
        state.seen.lock().unwrap_or_else(PoisonError::into_inner).push(seen);
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for ClientState {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let (wl_callback::Event::Done { .. }, Some(frames)) = (event, &state.frames) {
            let drawn = frames.fetch_add(1, Ordering::Relaxed) + 1;
            state.draw(usize::try_from(drawn).unwrap_or(0), handle);
        }
    }
}

/// The objects whose events the client does not read.
macro_rules! ignore_events {
    ($($interface:ty),*) => {
        $(
            impl Dispatch<$interface, ()> for ClientState {
                fn event(
                    _: &mut Self,
                    _: &$interface,
                    _: <$interface as wayland_client::Proxy>::Event,
                    _: &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                }
            }
        )*
    };
}

ignore_events!(
    wl_compositor::WlCompositor,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
    wl_surface::WlSurface,
    xdg_toplevel::XdgToplevel
);
