//! Example 1: a minimal plugin on `gnoblin-core` alone.
//!
//! What it does, in thirty lines:
//!
//! - every window gets a place the moment it opens (a cascade of 800 by 600 rectangles), including the ones that were open before
//!   the plugin started;
//! - a window that opens takes the keyboard: the core moves the keyboard only when a plugin asks, so with no line like this one no window ever
//!   has it and `<Super>q` has nothing to close (click focus and raise on click are policy, which is `gnoblin-std`'s: see `02-std-prelude`);
//! - `<Super>Return` starts a terminal (`foot`);
//! - `<Super>q` closes the window that has the keyboard.
//!
//! What it is not: it draws nothing, owns no workspaces and links nothing but the core library (`readelf -d` shows
//! `libgnoblin-core.so.1` as the only library of ours, and `nm -D` shows one defined symbol, `gnoplugin_entry_v1`).
//!
//! Build it with `cargo build -p gnoblin-example-minimal-core-plugin`, link it into your plugins folder
//! (`ln -sf "$PWD/target/debug/libminimal_core_plugin.so" ~/.config/gnoblin/plugins/`) and enable it in `config.kdl` with
//! `minimal-core-plugin true`: saving `config.kdl` loads it, and each build reloads it (every enabled plugin's file is watched).

use std::cell::Cell;
use std::rc::Rc;

use gnoblin::{Client, Gnoblin, Rect};

/// Where the `n`th window goes: a cascade that wraps after eight, so no window is ever placed off the screen.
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
    // Every window takes the next place of the cascade.
    let placed = Rc::new(Cell::new(0usize));
    let place = {
        let placed = Rc::clone(&placed);
        move |g: &Gnoblin, window: &Client| {
            let n = placed.get();
            placed.set(n + 1);
            if let Err(error) = window.set_bounds(&cascade(n)) {
                g.log(&format!(
                    "cannot place window {}: {error}",
                    window.id().unwrap_or_default()
                ));
            }
        }
    };
    // The listener hears the windows that are open already as well as the ones that open later.
    g.on_client_created(move |g, window, _| {
        place(g, &window);
        if let Err(error) = window.focus() {
            g.log(&format!(
                "cannot focus window {}: {error}",
                window.id().unwrap_or_default()
            ));
        }
    })?
    .keep();

    // A callback that fails has its error written to the log, so the terminal's start needs no handling here.
    g.bind("<Super>Return", |g| g.spawn(["foot"]))?;

    g.bind("<Super>q", |g| {
        if let Some(window) = g.clients()?.focused()? {
            window.close()?;
        }
        Ok::<(), gnoblin::Fail>(())
    })?;

    g.log("minimal core plugin is running");
    Ok(())
}
