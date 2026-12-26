//! The smallest plugin: core only. It prints when the lock is requested and panics when the tree attaches, so the scenario
//! tests can show a panic in a callback is contained and the next event still arrives.

use std::io::Write as _;

use gnoblin::Gnoblin;

fn say(line: &str) {
    let _ = writeln!(std::io::stdout().lock(), "{line}");
}

#[gnoblin::main]
fn main(root: &Gnoblin) -> gnoblin::Result<(), gnoblin::CoreError> {
    let g = root.host();
    g.log("plugin-min init (core only)");
    g.on_signal_named("lock", "requested", |_, _event| say("[plugin-min] lock.requested"))?;
    g.on_signal_named("tree", "attached", |_, _event| panic!("boom from the plugin callback"))?;
    #[cfg(feature = "next-minor")]
    say(&format!("[plugin-min] uptime_ms={:?}", g.uptime_ms()));
    Ok(())
}
