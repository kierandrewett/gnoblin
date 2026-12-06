//! The client of example 47: makes a counter of `example_counter_v1` and adds to it.
//!
//! `counter-client START [AMOUNT...]` connects to the session in `WAYLAND_DISPLAY`, binds `example_counter_manager_v1`, makes a
//! counter at `START`, adds each `AMOUNT` and prints each total the compositor sends, one `total N` line each. It exits 2 when the
//! session does not advertise the global (the plugin is not running), and 1 when the connection fails or the server posts an error.

use std::process::ExitCode;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, QueueHandle};

/// The code `wayland-scanner` writes from the protocol the plugin serves.
#[allow(missing_docs, clippy::all, clippy::pedantic, unreachable_pub)]
mod protocol {
    use wayland_client;

    pub mod __interfaces {
        wayland_scanner::generate_interfaces!("../protocol.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("../protocol.xml");
}

use protocol::example_counter_manager_v1::ExampleCounterManagerV1;
use protocol::example_counter_v1::{self, ExampleCounterV1};

/// The totals the compositor sent, in order.
#[derive(Default)]
struct Totals(Vec<i32>);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Totals {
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

impl Dispatch<ExampleCounterManagerV1, ()> for Totals {
    fn event(
        _: &mut Self,
        _: &ExampleCounterManagerV1,
        _: <ExampleCounterManagerV1 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExampleCounterV1, ()> for Totals {
    fn event(
        totals: &mut Self,
        _: &ExampleCounterV1,
        event: example_counter_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let example_counter_v1::Event::Total { value } = event;
        println!("total {value}");
        totals.0.push(value);
    }
}

fn run(start: i32, amounts: &[i32]) -> Result<(), (u8, String)> {
    let connection =
        Connection::connect_to_env().map_err(|error| (1, format!("cannot connect to the session: {error}")))?;
    let (globals, mut queue) =
        registry_queue_init::<Totals>(&connection).map_err(|error| (1, format!("cannot read the globals: {error}")))?;
    let qh = queue.handle();
    let manager: ExampleCounterManagerV1 = globals.bind(&qh, 1..=1, ()).map_err(|error| {
        (
            2,
            format!("the session does not serve example_counter_manager_v1: {error}"),
        )
    })?;
    let counter = manager.get_counter(start, &qh, ());
    for amount in amounts {
        counter.add(*amount);
    }
    let mut totals = Totals::default();
    // The first total answers the counter's making, and one more answers each add.
    while totals.0.len() < amounts.len() + 1 {
        queue
            .blocking_dispatch(&mut totals)
            .map_err(|error| (1, format!("the connection ended: {error}")))?;
    }
    counter.destroy();
    manager.destroy();
    queue
        .roundtrip(&mut totals)
        .map_err(|error| (1, format!("the connection ended: {error}")))?;
    Ok(())
}

fn main() -> ExitCode {
    let numbers: Result<Vec<i32>, _> = std::env::args().skip(1).map(|arg| arg.parse::<i32>()).collect();
    let Ok(numbers) = numbers else {
        eprintln!("usage: counter-client START [AMOUNT...] (whole numbers)");
        return ExitCode::from(1);
    };
    let Some((start, amounts)) = numbers.split_first() else {
        eprintln!("usage: counter-client START [AMOUNT...]");
        return ExitCode::from(1);
    };
    match run(*start, amounts) {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, message)) => {
            eprintln!("counter-client: {message}");
            ExitCode::from(code)
        }
    }
}
