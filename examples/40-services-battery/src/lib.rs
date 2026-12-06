//! Example 40: the battery, from the services library (`libgnoblin-services`).
//!
//! The plugin gets the `Power` service, logs what the battery reads, and logs it again each time it changes. It uses the core and the
//! services library and no std. Every line it logs starts with `battery`.
//!
//! Build it with `cargo build -p gnoblin-example-services-battery` and turn it on with a `services-battery` block in `config.kdl`;
//! `examples/README.md` shows how.

use gnoblin::services::power::Power;
use gnoblin::services::prelude::*;

/// One line of what the battery reads, as the three plugins of the example write it.
fn show(g: &Gnoblin, why: &str) -> gnoblin::Result<()> {
    let power = Power::get(&g.objects()?.services()?)?;
    g.log(&format!(
        "battery {why}: available={} reason={} on_battery={} percentage={} state={} time_left={}",
        power.available()?,
        power.reason()?,
        power.on_battery()?,
        power.percentage()?,
        power.state()?.as_str(),
        power.time_left()?,
    ));
    Ok(())
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    show(g, "read")?;
    let power = Power::get(&g.objects()?.services()?)?;
    power
        .on_changed(|g| {
            let _ = show(g, "changed");
        })?
        .keep();
    Ok(())
}
