# Audio

The `Audio` service controls sound through [PipeWire](https://pipewire.org/), the sound server most Linux desktops
already run, and through its session manager, WirePlumber, which picks the defaults. Your shell lists the sound devices
and the applications' streams, changes a volume, mutes a device and picks the default output.

Setup, the `available` and `reason` states and reloads are the same for every service; see the
[services library](/services/overview). The privacy indicator for microphones and cameras is its own service,
[Privacy indicator](/services/privacy).

## Bind the volume keys

`Audio.get()` gives the service. `default_output` is the device sound plays to, and writing its `volume` or `muted`
changes it at once. This shell binds `Super+Up` and `Super+Down` to the volume, and `Super+m` to the mute:

::: tabs

```typescript
import { gnoblin } from "gnoblin";
import { Audio } from "gnoblin/services/audio";

const audio = Audio.get();

// There may be no default output, for instance while PipeWire is not running, so check before writing.
const nudge = (step: number) => {
    const output = audio.defaultOutput;
    if (output) {
        // Cap at 1 so a held key never boosts the sound past the device's full volume.
        output.volume = Math.min(Math.max(output.volume + step, 0), 1);
    }
};

gnoblin.input.primary.bind("Super+Up", () => nudge(0.05));
gnoblin.input.primary.bind("Super+Down", () => nudge(-0.05));
gnoblin.input.primary.bind("Super+m", () => {
    const output = audio.defaultOutput;
    if (output) {
        output.muted = !output.muted;
    }
});
```

```python
from gnoblin import Gnoblin
from gnoblin.services.audio import Audio

audio = Audio.get()


def nudge(step):
    # There may be no default output, for instance while PipeWire is not running, so check before writing.
    output = audio.default_output
    if output is not None:
        # Cap at 1 so a held key never boosts the sound past the device's full volume.
        output.volume = min(max(output.volume + step, 0.0), 1.0)
    return True


def toggle_mute(event):
    output = audio.default_output
    if output is not None:
        output.muted = not output.muted
    return True


context = Gnoblin.get().input.primary
context.bind("Super+Up", lambda event: nudge(0.05))
context.bind("Super+Down", lambda event: nudge(-0.05))
context.bind("Super+m", toggle_mute)
```

```rust
use gnoblin::services::audio::Audio;
use gnoblin::services::prelude::*;

fn nudge(g: &Gnoblin, step: f64) -> gnoblin::Result<()> {
    let audio = Audio::get(&g.objects()?.services()?)?;
    // There may be no default output, for instance while PipeWire is not running, so check before writing.
    if let Some(output) = audio.default_output()? {
        // Cap at 1 so a held key never boosts the sound past the device's full volume.
        output.set_volume((output.volume()? + step).clamp(0.0, 1.0))?;
    }
    Ok(())
}

fn toggle_mute(g: &Gnoblin) -> gnoblin::Result<()> {
    let audio = Audio::get(&g.objects()?.services()?)?;
    if let Some(output) = audio.default_output()? {
        output.set_muted(!output.muted()?)?;
    }
    Ok(())
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?;
    let context = Gnoblin::get(&objects)?.input()?.primary()?;
    // The two volume keys differ only in the step, so they share one binding.
    for (chord, step) in [("Super+Up", 0.05), ("Super+Down", -0.05)] {
        context.bind_with(
            chord,
            Some(move |g: &Gnoblin, _| {
                nudge(g, step)?;
                Ok(true)
            }),
            None,
        )?;
    }
    context.bind_with(
        "Super+m",
        Some(|g: &Gnoblin, _| {
            toggle_mute(g)?;
            Ok(true)
        }),
        None,
    )?;
    Ok(())
}
```

:::

The volume runs from 0 to 1.5 on the same scale as `wpctl` and the volume sliders of desktops. 1 is the device's full
volume, 0.5 sounds about half as loud, and above 1 amplifies. A write outside 0 to 1.5 is refused, and the example stops
at 1 on purpose.

## Track devices and defaults

The service holds two lists:

- `devices`: every output and input. Each has a `description`, the name to show, and a `direction` of `output` or
  `input`.
- `streams`: every application's playback and capture stream. Each has an `app_name` and a `target`, the device it
  plays to or records from.

A shell that shows the state listens to the events that carry the changes:

- `device_added`, `device_removed`, `stream_added` and `stream_removed` tell when the graph changes.
- `default_changed` tells when another device becomes the default output or input.
- Each property has its own event, such as `muted_changed` on a device, so a mute indicator watches every device and
  redraws from the default output.

The same device is the same object for as long as your shell runs. A device or stream that goes tells its own
`removed` and keeps reading its last values.

## Switch the default device

`set_default(device)` asks WirePlumber to make the device the default of its direction, as `wpctl set-default` does. It
returns an operation that succeeds once PipeWire took the request. WirePlumber then switches, and `default_changed`
tells.

The operation fails with `unavailable` while PipeWire is not connected or no session manager runs, and with `not_found`
when the device has left the graph. See [Operations that change something](/services/overview#operations-that-change-something)
for how to wait for it.

## What the service leaves out

- `devices` lists outputs (sinks) and inputs (sources). The monitors of outputs are left out.
- `streams` leaves out the streams that peak meters open.
- A device's `channels` holds the volume of each channel, and `set_channels` writes them one by one.
- While PipeWire does not answer, the service tries again every two seconds.

Every property, event and type is in the [Audio reference](/reference/services/audio).
