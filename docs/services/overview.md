# Services library

The services library lets a [plugin](/write-a-plugin) read what the machine reports: the
battery, the sound, the media players and the notifications. Each service wraps a system service that most Linux desktops
already run, and tells the plugin when something changes. Of the bundled plugins, `notification-toasts` uses the
notifications service.

| Service                                  | Reads from                                                               |
| ---------------------------------------- | ------------------------------------------------------------------------ |
| [Battery](/services/battery)             | UPower on the system bus                                                 |
| [Audio](/services/audio)                 | PipeWire and its session manager, WirePlumber                            |
| [Privacy indicator](/services/privacy)   | Gnoblin's privacy agent on the session bus                               |
| [Media players](/services/media-players) | MPRIS players on the session bus                                         |
| [Notifications](/services/notifications) | `org.freedesktop.Notifications`, which Gnoblin serves when a plugin asks |

Setup, availability, change events and operations work the same way in every service. This page covers them once, and
each service page covers only what is particular to it.

## Set up

The services library is a separate library, `libgnoblin-services.so.1`. It sits beside the std library and needs only
the core, so a plugin that does not use std can still use it. Turn on the `services` feature of the `gnoblin` crate in
your plugin's `Cargo.toml`, with the path to the Gnoblin source as in [Write a plugin](/write-a-plugin#make-the-crate):

```toml
[dependencies]
gnoblin = { path = "../../src/gnoblin/crates/gnoblin", features = ["services"] }
```

A plugin that uses the library fails to load, and names it, when it is not installed.

Every service has a `get()` that gives the one object for the whole process. Read its properties at any time, and listen
to `changed` to redraw when any of them changes:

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

The pages write member names as the Rust SDK spells them: a property `percentage` is read with `percentage()` and changes
with `on_percentage_changed`.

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

- Each property has its own change event that carries the new value, such as `on_percentage_changed`.
- `changed` is told once for a turn in which any property changed. It carries nothing, so read the properties.
- A service that lists things, such as devices or players, tells `<thing>_added` and `<thing>_removed` when one comes or
  goes.
- The same device, player or notification is the same object for as long as the plugin runs. Comparing two of them
  compares the things, and a plugin can keep its own state for one.
- An object that goes tells its own `removed` and keeps reading its last values.

## Operations that change something

A call that asks the system to do something returns an [Operation](/reference/core/operation). It settles once: it
succeeds when the system service took the call, or fails with a code.

Success does not say yet what the system did. The changes arrive as change events on the properties, so a plugin that
shows the result keeps listening to those.

These codes mean the same in every service:

| Code            | Meaning                                                              |
| --------------- | -------------------------------------------------------------------- |
| `unavailable`   | The library is not connected, or the call failed. The text says why. |
| `not_found`     | The device, player or notification is gone.                          |
| `unsupported`   | The thing cannot do it, such as a player with no seek control.       |
| `timed_out`     | The system service did not answer within three seconds.              |
| `denied`        | The system service refused, or the caller is in a sandbox.           |
| `cancelled`     | Your plugin cancelled it, or reloaded before it settled.             |
| `invalid_state` | The call does not fit the state of the thing, as its page explains.  |

A page lists the other codes of its own calls. The full set is in the [error codes](/reference/errors).

## Reloads

The services library connects to each system service once for the whole process, the first time a plugin gets the
service. A reload of the plugin keeps that connection. The reloaded plugin reads the current values at once, with no
`starting`, and is told the next change.

An operation still waiting when the plugin reloads fails with `cancelled`.
