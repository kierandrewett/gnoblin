//! Golden plugin of example 12, core only.
//!
//! It is built once, against ABI 1.0, and stored as a binary. Every later core runs that file unchanged, so the one thing it
//! says about itself matters: at start it logs the ABI it was built for and the ABI of the core it finds installed, which is
//! how a test sees that a core of a later minor or patch is the one serving it. It then does what a small plugin does: it gives
//! each window a place in a cascade, so the test sees that it runs and not only that it loaded.

use std::cell::Cell;
use std::rc::Rc;

use gnoblin::{Client, Gnoblin, Rect};

/// Where the `n`th window goes: a cascade that wraps after eight.
fn cascade(n: usize) -> Rect {
    let step = 40.0 * (n % 8) as f64;
    Rect {
        x: 60.0 + step,
        y: 60.0 + step,
        width: 800.0,
        height: 600.0,
    }
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let (major, minor, patch) = gnoblin::installed_abi();
    g.log(&format!(
        "golden-core-plugin: built for ABI {}.{}; installed core ABI {major}.{minor}.{patch}",
        gnoblin::ABI_MAJOR,
        gnoblin::ABI_MINOR
    ));

    let placed = Rc::new(Cell::new(0usize));
    let place = move |g: &Gnoblin, window: &Client| {
        let n = placed.get();
        placed.set(n + 1);
        if let Err(error) = window.set_bounds(&cascade(n)) {
            g.log(&format!(
                "golden-core-plugin: cannot place window {}: {error}",
                window.id().unwrap_or_default()
            ));
        }
    };
    // The listener hears the windows that are open already as well as the ones that open later.
    g.on_client_created(move |g, window, _| place(g, &window))?.keep();

    g.log("golden-core-plugin: running");
    Ok(())
}
