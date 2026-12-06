//! The client of example 47: makes counters of `example_counter_v1` and adds to them.
//!
//! - `counter-client START [AMOUNT...]` connects to the session in `WAYLAND_DISPLAY`, binds `example_counter_manager_v1`, makes a
//!   counter at `START`, adds each `AMOUNT` and prints each total the compositor sends, one `total N` line each.
//! - `counter-client split START` makes a counter at `START` and splits it: it prints `total START`, then `split` when the event
//!   `split` makes the new counter, `half total N` for the new counter's total and `total N` for the rest.
//! - `counter-client identify` maps a small window and asks `identify` about its surface and toplevel, the first output and the seat:
//!   it prints `identified` with the nodes the compositor named, and `same` when every object it was sent back is its own.
//! - `counter-client hold START` makes a counter at `START`, lets the manager go and prints `holding`; when the plugin stops, the
//!   counter's destructor event prints `discarded`, and a round trip after it prints `alive`.
//! - `counter-client hold-manager` keeps the manager, prints `holding` and waits for the protocol error the plugin's end posts.
//!
//! It exits 2 when the session does not advertise the global (the plugin is not running), and 1 when the connection fails or the
//! server posts an error.

use std::io::Write as _;
use std::os::fd::AsFd as _;
use std::process::ExitCode;
use std::time::Duration;

use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_output, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

/// The code `wayland-scanner` writes from the protocol the plugin serves.
#[allow(missing_docs, clippy::all, clippy::pedantic, unreachable_pub)]
mod protocol {
    use wayland_client;
    use wayland_client::protocol::*;
    use wayland_protocols::xdg::shell::client::*;

    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        use wayland_protocols::xdg::shell::client::__interfaces::*;
        wayland_scanner::generate_interfaces!("../protocol.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("../protocol.xml");
}

use protocol::example_counter_manager_v1::{self, ExampleCounterManagerV1};
use protocol::example_counter_v1::{self, ExampleCounterV1};

/// Which counter an event is for: the first one made, or one a split made.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Counter {
    First,
    Half,
}

/// What the compositor sent, in order.
#[derive(Default)]
struct Client {
    /// The totals of the first counter.
    totals: Vec<i32>,
    /// The totals of the counters splits made.
    halves: Vec<i32>,
    /// The counters splits made, kept so they live.
    made: Vec<ExampleCounterV1>,
    /// Whether the first counter was discarded.
    discarded: bool,
    /// The answer to `identify`: the objects named back and the nodes.
    identified: Option<Identified>,
    /// Whether the window's surface was configured.
    configured: bool,
}

/// The event `identified`.
struct Identified {
    surface: Option<wl_surface::WlSurface>,
    toplevel: Option<xdg_toplevel::XdgToplevel>,
    output: Option<wl_output::WlOutput>,
    seat: Option<wl_seat::WlSeat>,
    nodes: String,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Client {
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

impl Dispatch<ExampleCounterManagerV1, ()> for Client {
    fn event(
        client: &mut Self,
        _: &ExampleCounterManagerV1,
        event: example_counter_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let example_counter_manager_v1::Event::Identified {
            surface,
            toplevel,
            output,
            seat,
            nodes,
        } = event;
        client.identified = Some(Identified {
            surface,
            toplevel,
            output,
            seat,
            nodes,
        });
    }
}

impl Dispatch<ExampleCounterV1, Counter> for Client {
    fn event(
        client: &mut Self,
        _: &ExampleCounterV1,
        event: example_counter_v1::Event,
        which: &Counter,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            example_counter_v1::Event::Total { value } if *which == Counter::Half => {
                println!("half total {value}");
                client.halves.push(value);
            }
            example_counter_v1::Event::Total { value } => {
                println!("total {value}");
                client.totals.push(value);
            }
            example_counter_v1::Event::Split { half } => {
                println!("split");
                client.made.push(half);
            }
            example_counter_v1::Event::Discarded => {
                println!("discarded");
                client.discarded = true;
            }
        }
    }

    wayland_client::event_created_child!(Client, ExampleCounterV1, [
        example_counter_v1::EVT_SPLIT_OPCODE => (ExampleCounterV1, Counter::Half),
    ]);
}

/// Events of the window `identify` asks about: a configure is acknowledged and a ping answered; the rest are not read.
macro_rules! ignore {
    ($($interface:ty),* $(,)?) => {$(
        impl Dispatch<$interface, ()> for Client {
            fn event(
                _: &mut Self,
                _: &$interface,
                _: <$interface as Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }
    )*};
}

ignore!(
    wl_compositor::WlCompositor,
    wl_surface::WlSurface,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
    wl_output::WlOutput,
    wl_seat::WlSeat,
    xdg_toplevel::XdgToplevel,
);

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Client {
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

impl Dispatch<xdg_surface::XdgSurface, ()> for Client {
    fn event(
        client: &mut Self,
        surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            client.configured = true;
        }
    }
}

/// A failure: the exit code and what to print.
type Failure = (u8, String);

/// A connection to the session with the global bound.
struct Session {
    _connection: Connection,
    globals: GlobalList,
    queue: EventQueue<Client>,
    qh: QueueHandle<Client>,
    manager: ExampleCounterManagerV1,
    client: Client,
}

impl Session {
    fn connect() -> Result<Self, Failure> {
        let connection =
            Connection::connect_to_env().map_err(|error| (1, format!("cannot connect to the session: {error}")))?;
        let (globals, queue) = registry_queue_init::<Client>(&connection)
            .map_err(|error| (1, format!("cannot read the globals: {error}")))?;
        let qh = queue.handle();
        let manager: ExampleCounterManagerV1 = globals.bind(&qh, 1..=1, ()).map_err(|error| {
            (
                2,
                format!("the session does not serve example_counter_manager_v1: {error}"),
            )
        })?;
        Ok(Self {
            _connection: connection,
            globals,
            queue,
            qh,
            manager,
            client: Client::default(),
        })
    }

    /// Reads events until `done` says so.
    fn until(&mut self, done: impl Fn(&Client) -> bool) -> Result<(), Failure> {
        while !done(&self.client) {
            self.queue
                .blocking_dispatch(&mut self.client)
                .map_err(|error| (1, format!("the connection ended: {error}")))?;
        }
        Ok(())
    }

    fn roundtrip(&mut self) -> Result<(), Failure> {
        self.queue
            .roundtrip(&mut self.client)
            .map(drop)
            .map_err(|error| (1, format!("the connection ended: {error}")))
    }

    fn bind<I: Proxy + 'static>(&self, versions: std::ops::RangeInclusive<u32>) -> Result<I, Failure>
    where
        Client: Dispatch<I, ()>,
    {
        self.globals.bind(&self.qh, versions, ()).map_err(|error| {
            (
                1,
                format!("the session does not advertise {}: {error}", I::interface().name),
            )
        })
    }
}

fn count(start: i32, amounts: &[i32]) -> Result<(), Failure> {
    let mut session = Session::connect()?;
    let counter = session.manager.get_counter(start, &session.qh, Counter::First);
    for amount in amounts {
        counter.add(*amount);
    }
    // The first total answers the counter's making, and one more answers each add.
    session.until(|client| client.totals.len() > amounts.len())?;
    counter.destroy();
    session.manager.destroy();
    session.roundtrip()
}

fn split(start: i32) -> Result<(), Failure> {
    let mut session = Session::connect()?;
    let counter = session.manager.get_counter(start, &session.qh, Counter::First);
    session.until(|client| !client.totals.is_empty())?;
    counter.split();
    session.until(|client| client.totals.len() == 2 && client.halves.len() == 1)?;
    for half in std::mem::take(&mut session.client.made) {
        half.destroy();
    }
    counter.destroy();
    session.manager.destroy();
    session.roundtrip()
}

/// A 64 by 64 buffer of the window, in a shared memory file of its own.
fn buffer(session: &Session, shm: &wl_shm::WlShm) -> Result<wl_buffer::WlBuffer, Failure> {
    let (side, stride): (u32, u32) = (64, 64 * 4);
    let path = std::env::temp_dir().join(format!("counter-client-{}", std::process::id()));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|error| {
            (
                1,
                format!("cannot make the window's buffer at {}: {error}", path.display()),
            )
        })?;
    let _ = std::fs::remove_file(&path);
    file.set_len(u64::from(stride * side))
        .map_err(|error| (1, format!("cannot size the window's buffer: {error}")))?;
    let size = i32::try_from(stride * side).unwrap_or(i32::MAX);
    let pool = shm.create_pool(file.as_fd(), size, &session.qh, ());
    let side = i32::try_from(side).unwrap_or(64);
    let stride = i32::try_from(stride).unwrap_or(256);
    Ok(pool.create_buffer(0, side, side, stride, wl_shm::Format::Argb8888, &session.qh, ()))
}

fn identify() -> Result<(), Failure> {
    let mut session = Session::connect()?;
    let compositor: wl_compositor::WlCompositor = session.bind(1..=1)?;
    let shm: wl_shm::WlShm = session.bind(1..=1)?;
    let base: xdg_wm_base::XdgWmBase = session.bind(1..=1)?;
    let output: wl_output::WlOutput = session.bind(1..=1)?;
    let seat: wl_seat::WlSeat = session.bind(1..=1)?;
    let surface = compositor.create_surface(&session.qh, ());
    let window = base.get_xdg_surface(&surface, &session.qh, ());
    let toplevel = window.get_toplevel(&session.qh, ());
    toplevel.set_app_id("counter-client".to_owned());
    surface.commit();
    session.until(|client| client.configured)?;
    let buffer = buffer(&session, &shm)?;
    surface.attach(Some(&buffer), 0, 0);
    surface.damage(0, 0, 64, 64);
    surface.commit();
    session.roundtrip()?;
    // The window becomes a node of the tree once it is mapped, which may take a turn of the compositor after the commit.
    for _ in 0..100 {
        session.client.identified = None;
        session.manager.identify(&surface, &toplevel, &output, &seat);
        session.until(|client| client.identified.is_some())?;
        if session
            .client
            .identified
            .as_ref()
            .is_some_and(|identified| identified.surface.is_some())
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let Some(identified) = session.client.identified.take() else {
        return Err((1, "the compositor never answered identify".to_owned()));
    };
    println!("identified {}", identified.nodes);
    let same = identified.surface.as_ref() == Some(&surface)
        && identified.toplevel.as_ref() == Some(&toplevel)
        && identified.output.as_ref() == Some(&output)
        && identified.seat.as_ref() == Some(&seat);
    println!("{}", if same { "same" } else { "different" });
    session.manager.destroy();
    session.roundtrip()
}

/// Prints `holding` at once, for a parent that reads the output while this runs.
fn holding() {
    println!("holding");
    let _ = std::io::stdout().flush();
}

fn hold(start: i32) -> Result<(), Failure> {
    let mut session = Session::connect()?;
    let _counter = session.manager.get_counter(start, &session.qh, Counter::First);
    session.manager.destroy();
    session.until(|client| !client.totals.is_empty())?;
    holding();
    session.until(|client| client.discarded)?;
    session.roundtrip()?;
    println!("alive");
    Ok(())
}

fn hold_manager() -> Result<(), Failure> {
    let mut session = Session::connect()?;
    session.roundtrip()?;
    holding();
    session.until(|_| false)
}

fn numbers(args: &[String]) -> Result<Vec<i32>, Failure> {
    args.iter()
        .map(|arg| arg.parse::<i32>())
        .collect::<Result<_, _>>()
        .map_err(|_| (1, "the numbers must be whole numbers".to_owned()))
}

fn run(args: &[String]) -> Result<(), Failure> {
    const USAGE: &str =
        "usage: counter-client START [AMOUNT...] | split START | identify | hold START | hold-manager (whole numbers)";
    match args {
        [mode, start] if mode == "split" => split(numbers(std::slice::from_ref(start))?[0]),
        [mode] if mode == "identify" => identify(),
        [mode, start] if mode == "hold" => hold(numbers(std::slice::from_ref(start))?[0]),
        [mode] if mode == "hold-manager" => hold_manager(),
        [] => Err((1, USAGE.to_owned())),
        numbers_given => {
            let given = numbers(numbers_given).map_err(|_| (1, USAGE.to_owned()))?;
            let (start, amounts) = given.split_first().ok_or_else(|| (1, USAGE.to_owned()))?;
            count(*start, amounts)
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, message)) => {
            eprintln!("counter-client: {message}");
            ExitCode::from(code)
        }
    }
}
