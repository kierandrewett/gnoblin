# Battery

The `Power` service reads the battery from [UPower](https://upower.freedesktop.org/), the system service most Linux
desktops already run on the system bus. It gives a [shell module](/starting-gnoblin#run-your-own-shell-module) the charge,
whether the machine runs on battery, what the battery is doing and the time left, and tells the module each time one of
them changes.

Setup, the `available` and `reason` states and reloads are the same for every service; see the
[services library](/services/overview).

## Read the battery

`Power::get` gives the service. This module logs the battery once, then again each time it changes:

```rust
use gnoblin::services::power::Power;
use gnoblin::services::prelude::*;

fn show(g: &Gnoblin) -> gnoblin::Result<()> {
    let power = Power::get(&g.objects()?.services()?)?;
    g.log(&format!("battery: {}% {}", power.percentage()?, power.state()?.as_str()));
    Ok(())
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    show(g)?;
    // `changed` fires once per turn in which any property changed, so one handler is enough.
    let power = Power::get(&g.objects()?.services()?)?;
    power
        .on_changed(|g| {
            let _ = show(g);
        })?
        .keep();
    Ok(())
}
```

## How the readings work

- `percentage` is the charge of all the machine's batteries together, from 0 to 100. UPower makes one battery out of
  them, its display device.
- `state` is `unknown`, `charging`, `discharging`, `empty`, `fully-charged`, `pending-charge` or `pending-discharge`. The
  two pending states mean the machine waits to charge or discharge, for example because of a charge limit.
- `time_left` is the seconds until empty while discharging, or until full while charging. It is 0 in every other state.
- `has_battery` is `false` on a desktop computer, and `on_battery` is `true` while the machine runs on its battery.

The service only reads. Suspending and powering off the machine are the session's verbs, not this service's.

Every property, event and type is in the [Power reference](/reference/services/power).
