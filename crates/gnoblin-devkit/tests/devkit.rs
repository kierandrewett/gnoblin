//! The devkit's library against a real headless session, with no window: what the toolbar does, checked where it lands.
//!
//! Each test starts the installed layout of the build tree's `gnoblin` (a private prefix with the core, std and services
//! libraries and the bundled plugins, as `cargo xtask dist` lays them out) through [`NestedSession::start`], in a private
//! home, and drives it through [`DevkitLink`] as the devkit's window does:
//!
//! - an output added with `output.add` appears in the graph at the size asked for, and goes with `output.remove`;
//! - a click sent through the devkit's EIS connection reaches a Wayland client's window in the session;
//! - a plugin switched off and on again is written to the session's `config.kdl` and applied by the session.
//!
//! The launcher is `$GNOBLIN_LAUNCHER`, else the `gnoblin` in the target directory beside `gnoblin-devkit`, which
//! `cargo build -p gnoblin-bin` writes; either needs `cargo xtask stage`, which puts the libraries and the bundled plugins
//! beside it.

use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gnoblin_devkit::launch::{LaunchOptions, NestedSession};
use gnoblin_devkit::link::{DevkitLink, DevkitWindow};
use gnoblin_devkit::plugins;
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

/// How long a test waits for a state before it fails. A passing run never waits this long.
const PATIENCE: Duration = Duration::from_secs(60);

/// How often a wait looks again.
const POLL: Duration = Duration::from_millis(20);

/// The evdev code of the left button.
const BTN_LEFT: u32 = 0x110;

/// The size of the test client's buffer.
const CLIENT_SIZE: (i32, i32) = (200, 150);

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

fn prefix() -> &'static Path {
    PREFIX.path()
}

/// A started session in a private home, and the devkit's link to it.
struct Fixture {
    link: DevkitLink,
    session: NestedSession,
    _home: tempfile::TempDir,
}

impl Fixture {
    fn start() -> Self {
        let gnoblin = prefix().join("bin/gnoblin");
        let home = tempfile::Builder::new()
            .prefix("gnoblin-devkit-home-")
            .tempdir()
            .expect("a home");
        let root = home.path();
        let config_dir = root.join("config/gnoblin");
        let config = plugins::devkit_config(&config_dir).expect("devkit.kdl");
        let env = [
            ("XDG_CONFIG_HOME", root.join("config")),
            ("XDG_DATA_HOME", root.join("data")),
            ("XDG_DATA_DIRS", root.join("share")),
            ("HOME", root.join("home")),
        ]
        .into_iter()
        .map(|(key, value)| (key.into(), value.into_os_string()))
        // `cargo test` puts the target directory on `LD_LIBRARY_PATH`, which the loader searches before the launcher's
        // `$ORIGIN/../lib`: the session would map the core from there and miss the prefix's bundled plugins.
        .chain([
            ("GNOBLIN_LOG".into(), "info".into()),
            ("LD_LIBRARY_PATH".into(), "".into()),
        ])
        .collect();
        let session = NestedSession::start(&LaunchOptions {
            gnoblin,
            config,
            // No PipeWire daemon is needed: these tests read no cast.
            pipewire: Some(root.join("no-pipewire")),
            env,
        })
        .unwrap_or_else(|error| panic!("the session starts: {error}"));
        let link = DevkitLink::connect(session.ipc(), session.config().to_path_buf())
            .unwrap_or_else(|error| panic!("the devkit connects: {error}\n{}", session.log().tail(60)));
        Self {
            link,
            session,
            _home: home,
        }
    }

    /// The session's log, for a failure message.
    fn log(&self) -> String {
        self.session.log().tail(80)
    }
}

#[test]
fn an_added_output_appears_at_its_size_and_goes_when_removed() {
    let mut fixture = Fixture::start();
    let first = fixture
        .link
        .wait_for("the first output", PATIENCE, |link| link.outputs().into_iter().next())
        .unwrap_or_else(|error| panic!("{error}\n{}", fixture.log()));
    let added = fixture
        .link
        .add_output(800, 600, 150, PATIENCE)
        .unwrap_or_else(|error| panic!("output.add: {error}\n{}", fixture.log()));
    assert_ne!(added.number, first.number);
    assert_eq!(added.pixels(), Some((800, 600)), "{added:?}");
    assert_eq!(added.scale_percent(), 150, "{added:?}");
    assert_eq!(
        (added.width, added.height),
        (533, 400),
        "the logical size is the mode over the scale: {added:?}"
    );
    assert!(added.connector.starts_with("HEADLESS-"), "{added:?}");
    let numbers: Vec<u64> = fixture.link.outputs().iter().map(|output| output.number).collect();
    assert!(
        numbers.contains(&first.number) && numbers.contains(&added.number),
        "{numbers:?}"
    );

    fixture
        .link
        .remove_output(added.number)
        .unwrap_or_else(|error| panic!("output.remove: {error}\n{}", fixture.log()));
    fixture
        .link
        .wait_for("the added output gone", PATIENCE, |link| {
            (!link.outputs().iter().any(|output| output.number == added.number)).then_some(())
        })
        .unwrap_or_else(|error| panic!("{error}\n{}", fixture.log()));
    assert!(
        fixture
            .link
            .outputs()
            .iter()
            .any(|output| output.number == first.number),
        "the first output stays"
    );
}

#[test]
fn a_click_sent_through_the_devkits_input_reaches_a_client() {
    let mut fixture = Fixture::start();
    let client = TestClient::start(fixture.session.wayland(), "devkit-click");
    let window: DevkitWindow = fixture
        .link
        .wait_for("the test client's window", PATIENCE, |link| {
            link.windows()
                .into_iter()
                .find(|window| window.title == "devkit-click" && window.width > 0)
        })
        .unwrap_or_else(|error| panic!("{error}\n{}", fixture.log()));
    let (session, mut sender) = fixture
        .link
        .connect_input()
        .unwrap_or_else(|error| panic!("the devkit's input connects: {error}\n{}", fixture.log()));
    let deadline = Instant::now() + PATIENCE;
    while !sender.is_ready() {
        sender.pump();
        assert!(
            sender.ended().is_none(),
            "the EI connection ended: {:?}\n{}",
            sender.ended(),
            fixture.log()
        );
        assert!(Instant::now() < deadline, "no EI device resumed\n{}", fixture.log());
        std::thread::sleep(POLL);
    }
    // The middle of the buffer the client committed, which is what the pointer hits, whether the window's place is its
    // content's or a frame's a little above it.
    let (x, y) = (
        window.x as f64 + f64::from(CLIENT_SIZE.0) / 2.0,
        window.y as f64 + f64::from(CLIENT_SIZE.1) / 2.0,
    );
    let deadline = Instant::now() + PATIENCE;
    while !client.saw(|event| matches!(event, Seen::Enter)) {
        assert!(sender.motion_absolute(x, y), "the pointer motion is sent");
        sender.pump();
        assert!(
            Instant::now() < deadline,
            "the client never saw the pointer: {:?}\n{}",
            client.seen(),
            fixture.log()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(sender.button(BTN_LEFT, true), "the press is sent");
    assert!(sender.button(BTN_LEFT, false), "the release is sent");
    let deadline = Instant::now() + PATIENCE;
    while !(client.saw(|event| *event == Seen::Button(BTN_LEFT, true))
        && client.saw(|event| *event == Seen::Button(BTN_LEFT, false)))
    {
        sender.pump();
        assert!(
            Instant::now() < deadline,
            "the client never saw the click: {:?}\n{}",
            client.seen(),
            fixture.log()
        );
        std::thread::sleep(POLL);
    }
    fixture.link.end_input(&session).expect("the input grant ends");
}

#[test]
fn a_plugin_switch_is_written_to_config_kdl_and_applied_by_the_session() {
    const PLUGIN: &str = "window-menu";
    let mut fixture = Fixture::start();
    // Waits until the session reports the plugin `wanted` (`plugin.list` needs the link mutably, so this is a loop of
    // its own rather than `wait_for`).
    let state = |fixture: &mut Fixture, wanted: &'static str| {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let rows = fixture
                .link
                .plugins()
                .unwrap_or_else(|error| panic!("plugin.list: {error}\n{}", fixture.log()));
            let row = rows.iter().find(|row| row.name == PLUGIN);
            if row.is_some_and(|row| row.state == wanted) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{PLUGIN} never became {wanted}: {row:?}\n{}",
                fixture.log()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    state(&mut fixture, "running");
    assert!(fixture.link.plugin_enabled(PLUGIN).expect("devkit.kdl reads"));

    fixture
        .link
        .set_plugin(PLUGIN, false)
        .unwrap_or_else(|error| panic!("the switch is written: {error}"));
    let text = std::fs::read_to_string(fixture.session.config()).expect("devkit.kdl");
    assert!(text.ends_with(&format!("{PLUGIN} false\n")), "{text}");
    assert!(!fixture.link.plugin_enabled(PLUGIN).expect("devkit.kdl reads"));
    state(&mut fixture, "disabled");

    fixture
        .link
        .set_plugin(PLUGIN, true)
        .unwrap_or_else(|error| panic!("the switch is written: {error}"));
    let text = std::fs::read_to_string(fixture.session.config()).expect("devkit.kdl");
    assert!(
        text.ends_with(&format!("{PLUGIN} true\n")),
        "the same line, changed in place: {text}"
    );
    state(&mut fixture, "running");
}

// ---- a Wayland client in the session ----------------------------------------------------------------------------------

/// What the test client saw of the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seen {
    Enter,
    Button(u32, bool),
}

/// A toplevel with a `CLIENT_SIZE` buffer, dispatched on a thread of its own until the session ends.
struct TestClient {
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl TestClient {
    fn start(socket: &Path, title: &str) -> Self {
        let stream = UnixStream::connect(socket).expect("the session's Wayland socket");
        let connection = Connection::from_socket(stream).expect("a Wayland connection");
        let mut queue: EventQueue<ClientState> = connection.new_event_queue();
        let handle = queue.handle();
        connection.display().get_registry(&handle, ());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut state = ClientState {
            seen: Arc::clone(&seen),
            compositor: None,
            shm: None,
            wm_base: None,
            seat: None,
            pointer: None,
            surface: None,
            buffer: None,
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
        state.buffer = Some(buffer(shm, &handle));
        state.surface = Some(surface);
        std::thread::Builder::new()
            .name("devkit-test-client".to_owned())
            .spawn(move || {
                let _keep = (xdg, toplevel);
                while queue.blocking_dispatch(&mut state).is_ok() {}
            })
            .expect("the client thread");
        Self { seen }
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn saw(&self, test: impl Fn(&Seen) -> bool) -> bool {
        self.seen().iter().any(test)
    }
}

/// A `CLIENT_SIZE` opaque grey `argb8888` buffer in a temporary file.
fn buffer(shm: &wl_shm::WlShm, handle: &QueueHandle<ClientState>) -> wl_buffer::WlBuffer {
    use std::io::Write as _;
    let (width, height) = CLIENT_SIZE;
    let stride = width * 4;
    let size = stride * height;
    let mut file = tempfile::tempfile().expect("a buffer file");
    let pixels: Vec<u8> = [0x80, 0x80, 0x80, 0xff]
        .into_iter()
        .cycle()
        .take(usize::try_from(size).expect("a small buffer"))
        .collect();
    file.write_all(&pixels).expect("the pixels");
    let pool = shm.create_pool(file.as_fd(), size, handle, ());
    let buffer = pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, handle, ());
    pool.destroy();
    buffer
}

struct ClientState {
    seen: Arc<Mutex<Vec<Seen>>>,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    surface: Option<wl_surface::WlSurface>,
    buffer: Option<wl_buffer::WlBuffer>,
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
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            if let (Some(surface), Some(buffer)) = (&state.surface, &state.buffer) {
                surface.attach(Some(buffer), 0, 0);
                surface.damage(0, 0, CLIENT_SIZE.0, CLIENT_SIZE.1);
                surface.commit();
            }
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
