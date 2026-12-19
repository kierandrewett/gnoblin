//! A std plugin that stands for a bar of its own: it reserves room along the edges of every output with `desks.reserve`.
//!
//! Its block of `config.kdl` says how much, in whole pixels, and a side it leaves out is 0:
//!
//! ```kdl
//! plugin_reserve {
//!     top 30
//!     left 48
//! }
//! ```
//!
//! An edit of the block reserves again (the new room replaces the old), an output that appears gets the room too, and the room goes
//! back with the plugin when it stops.

use gnoblin::Gnoblin;
use gnoblin::config::Block;
use gnoblin::stdlib::Desks;
use gnoblin::stdlib::prelude::*;

/// The sides of a reservation, in the order `desks.reserve` takes them.
const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];

/// Reserves what `block` says on every output.
fn reserve(g: &Gnoblin, block: &Block) -> gnoblin::Result<()> {
    let desks = Desks::get(&g.objects()?.std()?)?;
    let [top, right, bottom, left] = SIDES.map(|name| {
        block
            .get(name)
            .ok()
            .flatten()
            .and_then(|node| node.int().ok())
            .map_or(0, |pixels| u64::try_from(pixels).unwrap_or(0))
    });
    for output in g.host().outputs()? {
        desks.reserve(output.node().id().0, top, right, bottom, left)?;
    }
    g.log(&format!(
        "reserve: top {top}, right {right}, bottom {bottom}, left {left}"
    ));
    Ok(())
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    reserve(g, &g.config()?)?;
    g.on_config(|g, block| {
        if let Err(error) = reserve(g, block) {
            g.log(&format!("reserve: {error}"));
        }
    })?;
    let own = g.clone();
    g.host().on_output_created(move |_, _| {
        if let Ok(block) = own.config() {
            let _ = reserve(&own, &block);
        }
    })?;
    Ok(())
}
