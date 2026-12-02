# Services library

The services library lets your shell read what the machine reports: the battery, the sound, the media players and the
notifications. Each service wraps a system service that most Linux desktops already run, and tells your shell when
something changes.

| Service                                  | Reads from                                                              |
| ---------------------------------------- | ----------------------------------------------------------------------- |
| [Battery](/services/battery)             | UPower on the system bus                                                |
| [Audio](/services/audio)                 | PipeWire and its session manager, WirePlumber                           |
| [Privacy indicator](/services/privacy)   | Gnoblin's privacy agent on the session bus                              |
| [Media players](/services/media-players) | MPRIS players on the session bus                                        |
| [Notifications](/services/notifications) | `org.freedesktop.Notifications`, which Gnoblin serves when a shell asks |

Setup, availability, change events and operations work the same way in every service. This page covers them once, and
each service page covers only what is particular to it.

## Set up

The services library is a separate library, `libgnoblin-services.so.1`. It sits beside the std library and needs only
the core, so a shell that does not use std can still use it.

- **TypeScript and Python:** import the service from its module, such as `gnoblin/services/power` or
  `gnoblin.services.power`. Gnoblin opens the library on the first import. The import fails with
  `gnoblin-services is not installed` when the library is missing.
- **Rust:** turn on the `services` feature of the `gnoblin` crate, as in [Write your first shell](/write-your-first-shell).

Every service has a `get()` that gives the one object for the whole process. Read its properties at any time, and listen
to `changed` to redraw when any of them changes:

::: tabs

```typescript
import { Power } from "gnoblin/services/power";

const power = Power.get();

// `available` tells you whether UPower answered; `reason` says why not.
const show = () => console.log(power.available ? `battery: ${power.percentage}%` : `no battery: ${power.reason}`);

show();
power.on("changed", show);
```

```python
from gnoblin import gnoblin
from gnoblin.services.power import Power

power = Power.get()


def show():
    # `available` tells you whether UPower answered; `reason` says why not.
    if power.available:
        gnoblin.log(f"battery: {power.percentage:g}%")
    else:
        gnoblin.log(f"no battery: {power.reason}")


show()
power.on("changed", show)
```

```rust
use gnoblin::services::power::Power;
use gnoblin::services::prelude::*;

// `available` tells you whether UPower answered; `reason` says why not.
fn show(g: &Gnoblin) -> gnoblin::Result<()> {
    let power = Power::get(&g.objects()?.services()?)?;
    if power.available()? {
        g.log(&format!("battery: {}%", power.percentage()?));
    } else {
        g.log(&format!("no battery: {}", power.reason()?));
    }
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

The pages write member names in snake case, as Python and Rust spell them. TypeScript spells them in camel case, so
`time_left` is `timeLeft`. The reference shows each name in the language you picked.

## When a service cannot read

A service can start before the system service it reads is running. It then sets `available` to `false`, says why in
`reason`, and reads nothing: its other properties read `false`, 0, empty or `unknown`. It starts reading when the system
service appears, and tells that like any other change.

| Reason        | Meaning                                                                   |
| ------------- | ------------------------------------------------------------------------- |
| `starting`    | The service has not had an answer yet. It is the first value after `get`. |
| `not-running` | The system service is not on its bus, or does not answer.                 |
| `no-bus: ...` | The bus cannot be reached. The text after the colon is the error.         |
| `unsupported` | The library was built without the support it needs, so it never reads.    |

A service may add a reason of its own. Its page says so, and the reference lists them all.

## Listen to changes

- Each property has its own change event that carries the new value: `percentageChanged` in TypeScript,
  `percentage_changed` in Python and `on_percentage_changed` in Rust.
- `changed` is told once for a turn in which any property changed. It carries nothing, so read the properties.
- A service that lists things, such as devices or players, tells `<thing>_added` and `<thing>_removed` when one comes or
  goes.
- The same device, player or notification is the same object for as long as your shell runs. Comparing two of them
  compares the things, and a shell can keep its own state for one.
- An object that goes tells its own `removed` and keeps reading its last values.

## Operations that change something

A call that asks the system to do something returns an [Operation](/reference/core/operation). It settles once: it
succeeds when the system service took the call, or fails with a code. Hear it with `then` and `catch`.

Success does not say yet what the system did. The changes arrive as change events on the properties, so a shell that
shows the result keeps listening to those.

These codes mean the same in every service:

| Code            | Meaning                                                              |
| --------------- | -------------------------------------------------------------------- |
| `unavailable`   | The library is not connected, or the call failed. The text says why. |
| `not_found`     | The device, player or notification is gone.                          |
| `unsupported`   | The thing cannot do it, such as a player with no seek control.       |
| `timed_out`     | The system service did not answer within three seconds.              |
| `denied`        | The system service refused, or the caller is in a sandbox.           |
| `cancelled`     | Your shell cancelled it, or reloaded before it settled.              |
| `invalid_state` | The call does not fit the state of the thing, as its page explains.  |

A page lists the other codes of its own calls. The full set is in the [error codes](/reference/errors).

## Reloads

The services library connects to each system service once for the whole process, the first time a shell gets the
service. A reload of your shell keeps that connection. The reloaded shell reads the current values at once, with no
`starting`, and is told the next change.

An operation still waiting when the shell reloads fails with `cancelled`.
