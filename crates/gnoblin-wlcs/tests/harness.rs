//! The harness against a real Wayland client: the descriptor tells the truth about the registry, a window is placed where
//! wlcs asks, and injected input reaches the client before the call returns.
//!
//! Each test starts the shipped binary with its plugins. The build directory this test executable is in must hold `gnoblin`
//! with its staged core and the bundled plugins: `cargo xtask stage` and the binary, as `just test` and `scripts/wlcs.sh`
//! build them. The harness's own plugin is built here, into a target directory of the tests' own, as the plugin-host tests
//! build their fixture plugins: a workspace `cargo test` builds no `cdylib` it does not test.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use gnoblin_wlcs::harness::HARNESS_GLOBAL;
use gnoblin_wlcs::{ConformanceSession, TouchPhase, extensions};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface, wl_touch,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

const TIMEOUT: Duration = Duration::from_secs(10);
const BTN_LEFT: u32 = 0x110;

/// The build directory: the profile directory this test executable's `deps/` is in.
fn build_dir() -> PathBuf {
    let executable = std::env::current_exe().expect("the test's own path");
    executable
        .parent()
        .and_then(|deps| deps.parent())
        .expect("the test runs from <profile>/deps")
        .to_path_buf()
}

/// The harness's plugin, built once into a target directory of the tests' own, so this does not wait for the lock of the one
/// the test run holds. A failed build fails every test that needs the plugin.
fn harness_plugin() -> &'static Path {
    static PLUGIN: LazyLock<Result<PathBuf, String>> = LazyLock::new(build_harness_plugin);
    match &*PLUGIN {
        Ok(path) => path,
        Err(why) => panic!("cannot build the harness's plugin: {why}"),
    }
}

fn build_harness_plugin() -> Result<PathBuf, String> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("plugin/Cargo.toml");
    let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("wlcs-harness-plugin");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .args(["build", "--locked", "--manifest-path"])
        .arg(&manifest)
        .arg("--target-dir")
        .arg(&target)
        .output()
        .map_err(|error| format!("cannot run cargo: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    Ok(target.join("debug/libwlcs_harness.so"))
}

/// A session of this build, with the harness's plugin built here.
fn start() -> ConformanceSession {
    ConformanceSession::start_with(&build_dir(), harness_plugin())
        .unwrap_or_else(|why| panic!("the session starts: {why}"))
}

/// What the client saw: pointer enters and button presses, with surface-local coordinates, and touch downs.
#[derive(Default)]
struct App {
    pointer_enters: Vec<(f64, f64)>,
    buttons: Vec<u32>,
    touch_downs: Vec<(f64, f64)>,
    frames_done: u32,
}

impl Dispatch<wl_callback::WlCallback, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.frames_done += 1;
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

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for App {
    fn event(
        _: &mut Self,
        base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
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
            wl_pointer::Event::Enter {
                surface_x, surface_y, ..
            } => state.pointer_enters.push((surface_x, surface_y)),
            wl_pointer::Event::Button {
                button,
                state: WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } => state.buttons.push(button),
            _ => {}
        }
    }
}

impl Dispatch<wl_touch::WlTouch, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_touch::WlTouch,
        event: wl_touch::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_touch::Event::Down { x, y, .. } = event {
            state.touch_downs.push((x, y));
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for App {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

delegate_noop!(App: wl_compositor::WlCompositor);
delegate_noop!(App: ignore wl_shm::WlShm);
delegate_noop!(App: wl_shm_pool::WlShmPool);
delegate_noop!(App: ignore wl_buffer::WlBuffer);
delegate_noop!(App: ignore wl_surface::WlSurface);
delegate_noop!(App: ignore xdg_toplevel::XdgToplevel);

/// A client of a harness with one mapped toplevel.
struct Mapped {
    queue: EventQueue<App>,
    app: App,
    surface: wl_surface::WlSurface,
    compositor: wl_compositor::WlCompositor,
    connection: Connection,
    // Keep the protocol objects alive for the window's lifetime.
    _keep: Vec<Box<dyn std::any::Any>>,
}

impl Mapped {
    fn roundtrip(&mut self) {
        self.queue.roundtrip(&mut self.app).expect("a round trip");
    }
}

/// Connects a client, maps a `width` x `height` toplevel and waits until the plugins have answered its mapping.
fn map_toplevel(harness: &ConformanceSession, width: i32, height: i32) -> Mapped {
    let stream = harness.client_stream().expect("a client connection");
    stream.set_read_timeout(Some(TIMEOUT)).expect("a read timeout");
    let connection = Connection::from_socket(stream).expect("a client connection");
    let (globals, mut queue) = registry_queue_init::<App>(&connection).expect("the registry");
    let qh = queue.handle();
    let compositor: wl_compositor::WlCompositor = globals.bind(&qh, 1..=6, ()).expect("wl_compositor");
    let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).expect("wl_shm");
    let base: xdg_wm_base::XdgWmBase = globals.bind(&qh, 1..=5, ()).expect("xdg_wm_base");
    let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=7, ()).expect("wl_seat");
    let pointer = seat.get_pointer(&qh, ());
    let touch = seat.get_touch(&qh, ());

    let surface = compositor.create_surface(&qh, ());
    let xdg = base.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, ());
    surface.commit();
    let mut app = App::default();
    queue.roundtrip(&mut app).expect("the first configure");

    let stride = width * 4;
    let length = stride * height;
    let mut file = tempfile::tempfile().expect("a shared memory file");
    file.write_all(&vec![0xff; usize::try_from(length).expect("a size")])
        .expect("the pixels");
    let pool = shm.create_pool(file.as_fd(), length, &qh, ());
    let buffer = pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, &qh, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.frame(&qh, ());
    surface.commit();
    queue.roundtrip(&mut app).expect("the mapping commit");

    let deadline = Instant::now() + TIMEOUT;
    while app.frames_done == 0 {
        assert!(
            Instant::now() < deadline,
            "the frame callback of the mapping commit never came"
        );
        queue.roundtrip(&mut app).expect("a round trip");
        std::thread::sleep(Duration::from_millis(5));
    }
    harness.settle();
    Mapped {
        queue,
        app,
        surface,
        compositor,
        connection,
        _keep: vec![
            Box::new(xdg),
            Box::new(toplevel),
            Box::new(pool),
            Box::new(buffer),
            Box::new(pointer),
            Box::new(touch),
            Box::new(seat),
            Box::new(base),
            Box::new(shm),
            Box::new(file),
        ],
    }
}

#[test]
fn the_descriptor_lists_what_a_client_sees_in_the_registry() {
    let harness = start();
    let stream = harness.client_stream().expect("a client connection");
    let connection = Connection::from_socket(stream).expect("a client connection");
    let (globals, _queue) = registry_queue_init::<App>(&connection).expect("the registry");
    let mut advertised = BTreeMap::new();
    globals.contents().with_list(|list| {
        for global in list {
            advertised.insert(global.interface.clone(), global.version);
        }
    });
    // The harness's own global is the harness's plugin's, which no wlcs test is about.
    assert!(
        advertised.remove(HARNESS_GLOBAL).is_some(),
        "the harness's plugin serves its global"
    );
    let described: BTreeMap<String, u32> = extensions()
        .into_iter()
        .map(|(name, version)| (name.to_owned(), version))
        .collect();
    assert_eq!(
        described, advertised,
        "the wlcs descriptor must list exactly the globals the session advertises"
    );
}

/// The placement is exact, even where the bottom of the window is past the output, and the size stays: the pointer finds the
/// window where it was placed, at the point of it the placement says.
#[test]
fn a_window_is_placed_where_wlcs_asks() {
    let harness = start();
    let mut mapped = map_toplevel(&harness, 200, 100);
    harness.place(&mapped.connection, &mapped.surface, 300, 700);
    let injector = harness.injector();
    injector.pointer_move_to(310, 710);
    mapped.roundtrip();
    assert_eq!(mapped.app.pointer_enters.last(), Some(&(10.0, 10.0)));
}

/// A surface with no window is not placed, and the session goes on serving.
#[test]
fn a_surface_with_no_window_is_not_placed() {
    let harness = start();
    let mut mapped = map_toplevel(&harness, 200, 100);
    let bare = mapped.compositor.create_surface(&mapped.queue.handle(), ());
    harness.place(&mapped.connection, &bare, 10, 10);
    harness.place(&mapped.connection, &mapped.surface, 100, 100);
    harness.injector().pointer_move_to(150, 120);
    mapped.roundtrip();
    assert_eq!(mapped.app.pointer_enters.last(), Some(&(50.0, 20.0)));
}

#[test]
fn injected_pointer_input_reaches_the_client_before_the_call_returns() {
    let harness = start();
    let mut mapped = map_toplevel(&harness, 200, 100);
    harness.place(&mapped.connection, &mapped.surface, 100, 100);
    let injector = harness.injector();
    injector.pointer_move_to(150, 120);
    mapped.roundtrip();
    assert_eq!(mapped.app.pointer_enters.last(), Some(&(50.0, 20.0)));
    injector.pointer_button(BTN_LEFT, true);
    injector.pointer_button(BTN_LEFT, false);
    mapped.roundtrip();
    assert_eq!(mapped.app.buttons, vec![BTN_LEFT]);
}

#[test]
fn injected_touch_input_reaches_the_client_in_surface_coordinates() {
    let harness = start();
    let mut mapped = map_toplevel(&harness, 200, 100);
    harness.place(&mapped.connection, &mapped.surface, 100, 100);
    let injector = harness.injector();
    let slot = harness.next_touch_slot();
    injector.touch(slot, 130, 110, TouchPhase::Down);
    mapped.roundtrip();
    injector.touch(slot, 130, 110, TouchPhase::Up);
    assert_eq!(mapped.app.touch_downs, vec![(30.0, 10.0)]);
}

#[test]
fn two_touch_devices_get_different_slots() {
    let harness = start();
    assert_ne!(harness.next_touch_slot(), harness.next_touch_slot());
}

/// A session dropped the moment it serves ends its compositor: the next one starts in a fresh home with nothing left over, and
/// none of them hangs the drop.
#[test]
fn a_session_dropped_right_after_it_starts_ends() {
    const ROUNDS: usize = 5;
    // A hang fails the test on this limit instead of holding the run: the sessions are made and dropped on one thread,
    // and the test waits for that thread.
    const WATCHDOG: Duration = Duration::from_secs(120);
    let (build, plugin) = (build_dir(), harness_plugin());
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for _ in 0..ROUNDS {
            let session = ConformanceSession::start_with(&build, plugin)
                .unwrap_or_else(|why| panic!("the session starts: {why}"));
            let home = session.home().to_path_buf();
            drop(session);
            assert!(!home.exists(), "the session's home is removed with it");
        }
        let _ = done.send(());
    });
    finished
        .recv_timeout(WATCHDOG)
        .expect("every session dropped right after it started was stopped");
}
