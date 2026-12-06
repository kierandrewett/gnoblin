//! Client drag and drop through the session's own seat (gnoblin-03id): real `wayland-client` connections, input injected
//! where a backend injects it, and what each client is told and what the output shows.
//!
//! - `a_drag_icon_is_drawn_at_the_pointer_and_follows_it` — the icon a client names in `wl_data_device.start_drag` is
//!   composited at the pointer plus its offset, follows the pointer without leaving a trail, and goes with the drag
//!   (`drag_icon.rs`), on every renderer the machine offers.
//! - `a_touch_started_drag_drops_on_another_clients_window` — a drag started with a touch point's serial runs as the
//!   touch grab: the point's motion carries it into another client's window, and its lift drops it there
//!   (`glue/wl_data_device_manager.rs`).

use gnoblin_wayland_testkit::session::{Handle, Session, TIMEOUT};

use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use gnoblin_backend::headless::{Headless, HeadlessConfig};
use gnoblin_backend::{InputEvent, TouchPhase};
use gnoblin_types::{DeviceId, Point, Rect};
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source, wl_pointer,
    wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface, wl_touch,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

/// `BTN_LEFT` from `linux/input-event-codes.h`.
const BTN_LEFT: u32 = 0x110;

/// The windows' and the icon's colours as `Argb8888` bytes (blue, green, red, alpha), and as the output shows them.
const RED_BGRA: [u8; 4] = [0, 0, 255, 255];
const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE_BGRA: [u8; 4] = [255, 0, 0, 255];
const GREEN_BGRA: [u8; 4] = [0, 255, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];

/// The size of every window the tests map.
const WINDOW: (i32, i32) = (200, 150);
/// The drag icon's edge, and its offset from the drag point: up and to the left of the pointer, so that no probe of
/// the icon lands on the cursor, which is drawn from the pointer down and to the right.
const ICON: i32 = 40;
const ICON_OFFSET: i32 = -50;

/// What one connection has been told.
#[derive(Default, Debug)]
struct Log {
    /// The serial of the last pointer button press.
    press_serial: Option<u32>,
    /// The serial of the last touch down.
    touch_serial: Option<u32>,
    /// `wl_data_device.enter`, `leave` and `drop` events: a drag over the client's surfaces.
    entered: u32,
    left: u32,
    dropped: u32,
    /// `wl_data_source.dnd_drop_performed` and `cancelled` events: the end of the client's own drag.
    drop_performed: u32,
    cancelled: u32,
}

/// A client with a window, the seat's pointer and touch, and a data device.
struct DragClient {
    #[allow(dead_code)]
    connection: Connection,
    queue: EventQueue<Log>,
    log: Log,
    qh: QueueHandle<Log>,
    compositor: wl_compositor::WlCompositor,
    shm: wl_shm::WlShm,
    wm_base: xdg_wm_base::XdgWmBase,
    manager: wl_data_device_manager::WlDataDeviceManager,
    device: wl_data_device::WlDataDevice,
    /// The window's surface, once mapped.
    surface: Option<wl_surface::WlSurface>,
    /// Objects kept for the client's life: the toplevel's, the buffers', the drags' sources.
    #[allow(dead_code)]
    kept: Vec<Box<dyn std::any::Any>>,
}

impl DragClient {
    /// Connects, binds what a toolkit binds for drag and drop and maps a `WINDOW`-sized window of one colour.
    fn connect(socket: &Path, title: &str, bgra: [u8; 4]) -> Self {
        let stream = UnixStream::connect(socket).expect("the session is listening");
        stream.set_read_timeout(Some(TIMEOUT)).expect("a read timeout");
        let connection = Connection::from_socket(stream).expect("a client connection");
        let (globals, queue): (GlobalList, EventQueue<Log>) =
            registry_queue_init(&connection).expect("the global list");
        let qh = queue.handle();
        // Version 4, where `wl_surface.attach` still carries the offset a drag icon starts at.
        let compositor: wl_compositor::WlCompositor = globals.bind(&qh, 4..=4, ()).expect("wl_compositor 4");
        let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).expect("wl_shm");
        let wm_base: xdg_wm_base::XdgWmBase = globals.bind(&qh, 1..=1, ()).expect("xdg_wm_base");
        let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=7, ()).expect("wl_seat");
        let manager: wl_data_device_manager::WlDataDeviceManager =
            globals.bind(&qh, 3..=3, ()).expect("wl_data_device_manager 3");
        let device = manager.get_data_device(&seat, &qh, ());
        let mut client = Self {
            connection,
            queue,
            log: Log::default(),
            qh,
            compositor,
            shm,
            wm_base,
            manager,
            device,
            surface: None,
            kept: Vec::new(),
        };
        client.roundtrip();
        client.map(title, bgra);
        client
    }

    fn roundtrip(&mut self) {
        self.queue.roundtrip(&mut self.log).expect("a round trip");
    }

    /// Waits, dispatching, until `held` is true of what the client was told.
    #[track_caller]
    fn wait_until(&mut self, what: &str, held: impl Fn(&Log) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            self.roundtrip();
            if held(&self.log) {
                return;
            }
            assert!(Instant::now() < deadline, "the client never saw {what}: {:?}", self.log);
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// A buffer of `size` filled with one colour.
    fn solid_buffer(&mut self, size: (i32, i32), bgra: [u8; 4]) -> wl_buffer::WlBuffer {
        use std::io::Write;
        let (width, height) = size;
        let mut file = tempfile::tempfile().expect("a shared memory file");
        let row: Vec<u8> = bgra.iter().copied().cycle().take(width as usize * 4).collect();
        for _ in 0..height {
            file.write_all(&row).expect("a filled buffer");
        }
        let pool = self.shm.create_pool(file.as_fd(), width * 4 * height, &self.qh, ());
        let buffer = pool.create_buffer(0, width, height, width * 4, wl_shm::Format::Argb8888, &self.qh, ());
        self.kept.push(Box::new(pool));
        buffer
    }

    /// Maps the client's window: a toplevel, its first configure acknowledged, then a buffer.
    fn map(&mut self, title: &str, bgra: [u8; 4]) {
        let surface = self.compositor.create_surface(&self.qh, ());
        let xdg = self.wm_base.get_xdg_surface(&surface, &self.qh, ());
        let toplevel = xdg.get_toplevel(&self.qh, ());
        toplevel.set_title(title.to_owned());
        toplevel.set_app_id(format!("org.gnoblin.Dnd.{title}"));
        surface.commit();
        self.roundtrip();
        let buffer = self.solid_buffer(WINDOW, bgra);
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, WINDOW.0, WINDOW.1);
        surface.commit();
        self.roundtrip();
        self.kept.push(Box::new(buffer));
        self.kept.push(Box::new(toplevel));
        self.kept.push(Box::new(xdg));
        self.surface = Some(surface);
    }

    /// Starts a drag of `text/plain` from the window with `serial`, as a toolkit does when its user drags a
    /// selection, with `icon` as its icon.
    fn start_drag(&mut self, serial: u32, icon: Option<&wl_surface::WlSurface>) {
        let source = self.manager.create_data_source(&self.qh, ());
        source.offer("text/plain".to_owned());
        source.set_actions(wl_data_device_manager::DndAction::Copy);
        let origin = self.surface.as_ref().expect("the window is mapped");
        self.device.start_drag(Some(&source), origin, icon, serial);
        self.kept.push(Box::new(source));
        self.roundtrip();
    }

    /// Draws an `ICON`-sized green drag icon into a surface of its own, offset by `ICON_OFFSET` both ways from the drag
    /// point as the client's `attach` states it.
    fn draw_icon(&mut self, icon: &wl_surface::WlSurface) {
        let buffer = self.solid_buffer((ICON, ICON), GREEN_BGRA);
        icon.attach(Some(&buffer), ICON_OFFSET, ICON_OFFSET);
        icon.damage(0, 0, ICON, ICON);
        icon.commit();
        self.kept.push(Box::new(buffer));
        self.roundtrip();
    }
}

/// The window titled `title`, where the window manager placed it.
fn geometry(session: &Handle, title: &str) -> Rect {
    session
        .wait_for(|observation| observation.titled(title).is_some_and(|window| window.mapped))
        .titled(title)
        .expect("the window is managed")
        .geometry
}

/// A point of `window` that `other` does not cover, ten pixels in from one of its corners.
fn only_in(window: Rect, other: Rect) -> Point {
    let inside = |at: Point, rect: Rect| {
        at.x >= rect.x && at.y >= rect.y && at.x < rect.x + rect.width as i32 && at.y < rect.y + rect.height as i32
    };
    let (left, top) = (window.x + 10, window.y + 10);
    let (right, bottom) = (
        window.x + window.width as i32 - 10,
        window.y + window.height as i32 - 10,
    );
    [(left, top), (right, top), (left, bottom), (right, bottom)]
        .into_iter()
        .map(|(x, y)| Point::new(x, y))
        .find(|at| !inside(*at, other))
        .unwrap_or_else(|| panic!("{other:?} covers every corner of {window:?}"))
}

fn pointer_to(session: &Handle, at: Point) {
    session.control.inject_input(InputEvent::PointerMotion {
        device: DeviceId::VIRTUAL,
        output: session.output(),
        position: at,
    });
}

fn button(session: &Handle, pressed: bool) {
    session.control.inject_input(InputEvent::PointerButton {
        device: DeviceId::VIRTUAL,
        button: BTN_LEFT,
        pressed,
    });
}

fn touch(session: &Handle, at: Point, phase: TouchPhase) {
    session.control.inject_input(InputEvent::Touch {
        device: DeviceId::VIRTUAL,
        output: session.output(),
        slot: 0,
        position: at,
        phase,
    });
}

/// Runs `body` on every renderer this machine offers: the software path, and the GLES path when a surfaceless EGL
/// context can be made.
fn for_each_renderer(body: impl Fn(Headless)) {
    body(Headless::new());
    match Headless::with_config(HeadlessConfig::gles()) {
        Ok(backend) => body(backend),
        Err(error) => println!("skipping the GLES half: {error} (no surfaceless EGL context on this machine)"),
    }
}

#[test]
fn a_drag_icon_is_drawn_at_the_pointer_and_follows_it() {
    for_each_renderer(|backend| {
        let session = Session::start_with_backend(Box::new(backend));
        // The probes read the window once it has landed, not while it fades in.
        session.control().set_reduced_motion(true);
        session.run(|session| {
            let mut client = DragClient::connect(session.socket(), "From", RED_BGRA);
            let window = geometry(session, "From");
            let at = |dx: i32, dy: i32| Point::new(window.x + dx, window.y + dy);
            // Where the icon's middle is when the drag point is `point`.
            let icon_middle =
                |point: Point| Point::new(point.x + ICON_OFFSET + ICON / 2, point.y + ICON_OFFSET + ICON / 2);
            let first = at(120, 90);
            pointer_to(session, first);
            button(session, true);
            client.wait_until("the press", |log| log.press_serial.is_some());
            session.wait_for_pixel(icon_middle(first).x, icon_middle(first).y, RED);

            let icon = client.compositor.create_surface(&client.qh, ());
            let serial = client.log.press_serial.expect("a press");
            client.start_drag(serial, Some(&icon));
            client.draw_icon(&icon);
            session.wait_for_pixel(icon_middle(first).x, icon_middle(first).y, GREEN);
            assert_eq!(client.log.cancelled, 0, "the drag was cancelled as it started");

            // The icon follows the pointer, and where it was shows the window again.
            let second = at(180, 130);
            pointer_to(session, second);
            session.wait_for_pixel(icon_middle(second).x, icon_middle(second).y, GREEN);
            session.wait_for_pixel(icon_middle(first).x, icon_middle(first).y, RED);

            // The drag ends with the release, and its icon with it.
            button(session, false);
            client.wait_until("the end of its drag", |log| log.drop_performed + log.cancelled == 1);
            session.wait_for_pixel(icon_middle(second).x, icon_middle(second).y, RED);
            drop(icon);
        });
    });
}

#[test]
fn a_touch_started_drag_drops_on_another_clients_window() {
    let session = Session::start();
    session.run(|session| {
        let mut source = DragClient::connect(session.socket(), "From", RED_BGRA);
        let mut target = DragClient::connect(session.socket(), "On", BLUE_BGRA);
        let (from, on) = (geometry(session, "From"), geometry(session, "On"));
        let start = only_in(from, on);
        let end = only_in(on, from);

        touch(session, start, TouchPhase::Down);
        source.wait_until("the touch down", |log| log.touch_serial.is_some());
        let serial = source.log.touch_serial.expect("a touch down");
        source.start_drag(serial, None);
        assert_eq!(source.log.cancelled, 0, "the drag was cancelled as it started");

        // The point moves onto the other client's window in steps, as a finger does.
        for step in 1..=4 {
            let x = start.x + (end.x - start.x) * step / 4;
            let y = start.y + (end.y - start.y) * step / 4;
            touch(session, Point::new(x, y), TouchPhase::Motion);
        }
        target.wait_until("the drag enter its window", |log| log.entered >= 1);
        // The target answered the enter (`accept`, `set_actions`) while dispatching it; a round trip sends the answer
        // and waits until the session has read it, as a toolkit's answer reaches it long before the finger lifts.
        target.roundtrip();

        touch(session, end, TouchPhase::Up);
        target.wait_until("the drop", |log| log.dropped == 1);
        source.wait_until("the drop performed", |log| log.drop_performed == 1);
        assert_eq!(source.log.cancelled, 0, "a performed drop was also cancelled");
    });
}

wayland_client::delegate_noop!(Log: ignore wl_compositor::WlCompositor);
wayland_client::delegate_noop!(Log: ignore wl_surface::WlSurface);
wayland_client::delegate_noop!(Log: ignore wl_shm::WlShm);
wayland_client::delegate_noop!(Log: ignore wl_shm_pool::WlShmPool);
wayland_client::delegate_noop!(Log: ignore wl_buffer::WlBuffer);
wayland_client::delegate_noop!(Log: ignore xdg_toplevel::XdgToplevel);
wayland_client::delegate_noop!(Log: ignore wl_data_device_manager::WlDataDeviceManager);
wayland_client::delegate_noop!(Log: ignore wl_data_offer::WlDataOffer);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Log {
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

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Log {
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

impl Dispatch<xdg_surface::XdgSurface, ()> for Log {
    fn event(
        _: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Log {
    fn event(
        _: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        {
            if capabilities.contains(wl_seat::Capability::Pointer) {
                seat.get_pointer(qh, ());
            }
            if capabilities.contains(wl_seat::Capability::Touch) {
                seat.get_touch(qh, ());
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Log {
    fn event(
        log: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Button {
            serial,
            state: WEnum::Value(wl_pointer::ButtonState::Pressed),
            ..
        } = event
        {
            log.press_serial = Some(serial);
        }
    }
}

impl Dispatch<wl_touch::WlTouch, ()> for Log {
    fn event(
        log: &mut Self,
        _: &wl_touch::WlTouch,
        event: wl_touch::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_touch::Event::Down { serial, .. } = event {
            log.touch_serial = Some(serial);
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for Log {
    fn event(
        log: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::Enter { serial, id, .. } => {
                log.entered += 1;
                // The drag is accepted as text, copied, as a text field accepts dropped text.
                if let Some(offer) = id {
                    offer.accept(serial, Some("text/plain".to_owned()));
                    offer.set_actions(
                        wl_data_device_manager::DndAction::Copy,
                        wl_data_device_manager::DndAction::Copy,
                    );
                }
            }
            wl_data_device::Event::Leave => log.left += 1,
            wl_data_device::Event::Drop => log.dropped += 1,
            _ => {}
        }
    }

    wayland_client::event_created_child!(Log, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<wl_data_source::WlDataSource, ()> for Log {
    fn event(
        log: &mut Self,
        _: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::DndDropPerformed => log.drop_performed += 1,
            wl_data_source::Event::Cancelled => log.cancelled += 1,
            // The bytes a target asks for: the pipe is closed, an empty text.
            wl_data_source::Event::Send { fd, .. } => drop(fd),
            _ => {}
        }
    }
}
