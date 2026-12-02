//! Example 40: the battery, from the services library (`libgnoblin-services`).
//!
//! The shell gets the `Power` service, logs what the battery reads, and logs it again each time it changes. It uses the core and the
//! services library and no std. Every line it logs starts with `battery`, as the TypeScript and Python shells of the same example
//! spell it.

use gnoblin::services::power::Power;
use gnoblin::services::prelude::*;

/// One line of what the battery reads, as the three shells of the example write it.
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
