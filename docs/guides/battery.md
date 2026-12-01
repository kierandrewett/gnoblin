# Show the battery in your shell

A shell reads the battery from the `Power` service of the services library. The service shows the charge, whether the
machine runs on battery, what the battery is doing and the time left. It tells your shell each time one of them changes.
The values come from [UPower](https://upower.freedesktop.org/), the system service most Linux desktops already run.

## Before you start

The services library is a separate library, `libgnoblin-services.so.1`. It sits beside the std library and needs only
the core, so a shell that does not use std can still read the battery.

- A TypeScript or Python shell imports the service from `gnoblin/services/power` or `gnoblin.services.power`. Gnoblin
  opens the library on that first import, and the import fails with `gnoblin-services is not installed` when the library
  is missing.
- A Rust shell turns on the feature `services` of the `gnoblin` crate:
  `gnoblin = { version = "0.2", features = ["services"] }`.
- UPower must run on the system bus. If it does not, the service says so, and it starts reading when UPower appears.

## Read the battery

`Power.get()` gives the service. Read its properties at any time, and listen to `changed` to redraw when something changes:

::: tabs

```typescript
import { Power } from "gnoblin/services/power";

const power = Power.get();
const show = () => console.log(`battery: ${power.percentage}% ${power.state}`);
show();
power.on("changed", show);
```

```python
from gnoblin import gnoblin
from gnoblin.services.power import Power

power = Power.get()


def show():
    gnoblin.log(f"battery: {power.percentage:g}% {power.state.name.lower()}")


show()
power.on("changed", show)
```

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
    let power = Power::get(&g.objects()?.services()?)?;
    power
        .on_changed(|g| {
            let _ = show(g);
        })?
        .keep();
    Ok(())
}
```

:::

Every property also has its own change event, which carries the new value: `percentageChanged` in TypeScript,
`percentage_changed` in Python and `on_percentage_changed` in Rust.

## What the service reads

| Property      | Value                                                                                                    |
| ------------- | -------------------------------------------------------------------------------------------------------- |
| `available`   | `true` while UPower is on the system bus and has answered.                                               |
| `reason`      | Why `available` is `false`; empty while it is `true`.                                                    |
| `on_battery`  | `true` while the machine runs on its battery.                                                            |
| `has_battery` | `true` when the machine has a battery at all. A desktop computer reads `false`.                          |
| `percentage`  | The charge of all batteries together, from 0 to 100.                                                     |
| `state`       | `unknown`, `charging`, `discharging`, `empty`, `fully-charged`, `pending-charge` or `pending-discharge`. |
| `time_left`   | Seconds until empty while discharging, or until full while charging. 0 otherwise.                        |

The names are `onBattery`, `hasBattery` and `timeLeft` in TypeScript. The battery is UPower's display device, the one
battery UPower makes from all the batteries of the machine.

### When the service cannot read UPower

While `available` is `false`, the other properties read `false`, 0 or `unknown`, and `reason` says why:

| Reason        | Meaning                                                                                     |
| ------------- | ------------------------------------------------------------------------------------------- |
| `starting`    | The service has not had an answer yet. It is the first value after the first `Power.get()`. |
| `not-running` | UPower is not on the system bus. The service starts reading the battery when UPower starts. |
| `no-bus: ...` | The system bus cannot be reached. The text after the colon is the error.                    |
| `unsupported` | The library was built without D-Bus, so it never reads.                                     |

Each change of `available` and `reason` is told like any other change, so a shell that listens to `changed` redraws when
UPower appears or leaves.

## Reloads

The services library connects to UPower once for the whole process, the first time a shell gets the service. A reload of
your shell keeps that connection: the reloaded shell reads the battery at once, with no `starting`, and is told the next
change.

The service only reads. Suspending and powering off the machine are the session's verbs, not this service's.

Every property, event and type of the service is in the [Power reference](/reference/services/power).
