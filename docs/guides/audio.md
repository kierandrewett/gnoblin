# Control the volume from your shell

A shell controls sound through the `Audio` service of the services library:

- It lists the sound devices and the applications' streams, with their volumes.
- It says which output and input are the defaults.
- It changes a volume, mutes a device and picks the default output.

The values come from [PipeWire](https://pipewire.org/), the sound server most Linux desktops already run, and from the
session manager (WirePlumber) that picks the defaults.

## Before you start

The services library is a separate library, `libgnoblin-services.so.1`. It sits beside the std library and needs only
the core, so a shell that does not use std can still control the volume.

- A TypeScript or Python shell imports the service from `gnoblin/services/audio` or `gnoblin.services.audio`. Gnoblin
  opens the library on that first import, and the import fails with `gnoblin-services is not installed` when the library
  is missing.
- A Rust shell turns on the feature `services` of the `gnoblin` crate:
  `gnoblin = { version = "0.2", features = ["services"] }`.
- PipeWire must run in the session. If it does not, the service says so and starts reading when PipeWire appears.

## Bind the volume keys

`Audio.get()` gives the service. `defaultOutput` is the device sound plays to, and writing its `volume` or `muted`
changes it at once. This shell binds `Super+Up` and `Super+Down` to the volume, and `Super+m` to the mute:

::: tabs

```typescript
import { gnoblin } from "gnoblin";
import { Audio } from "gnoblin/services/audio";

const audio = Audio.get();

const nudge = (step: number) => {
    const output = audio.defaultOutput;
    if (output) {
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
    output = audio.default_output
    if output is not None:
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
    if let Some(output) = audio.default_output()? {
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
    context.bind_with(
        "Super+Up",
        Some(|g: &Gnoblin, _| {
            nudge(g, 0.05)?;
            Ok(true)
        }),
        None,
    )?;
    context.bind_with(
        "Super+Down",
        Some(|g: &Gnoblin, _| {
            nudge(g, -0.05)?;
            Ok(true)
        }),
        None,
    )?;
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
volume, 0.5 sounds about half as loud, and above 1 amplifies. A write of a value outside 0 to 1.5 is refused.

## Show a mute indicator

Each property of a device has its own change event, which carries the new value. A bar listens to `mutedChanged` on
every device, to `deviceAdded` for the devices that come later, and to `defaultChanged`, which tells it when another
device becomes the default:

::: tabs

```typescript
import { Audio, AudioDevice } from "gnoblin/services/audio";

const audio = Audio.get();

const show = () => {
    const output = audio.defaultOutput;
    console.log(output ? `${output.description}: ${output.muted ? "muted" : "on"}` : "no output");
};
const watch = (device: AudioDevice) => device.on("mutedChanged", show);

audio.devices.forEach(watch);
audio.on("deviceAdded", watch);
audio.on("defaultChanged", show);
show();
```

```python
from gnoblin import gnoblin
from gnoblin.services.audio import Audio

audio = Audio.get()


def show(*_):
    output = audio.default_output
    if output is None:
        gnoblin.log("no output")
    else:
        gnoblin.log(f"{output.description}: {'muted' if output.muted else 'on'}")


def watch(device):
    device.on("muted_changed", show)


for device in audio.devices:
    watch(device)
audio.on("device_added", watch)
audio.on("default_changed", show)
show()
```

```rust
use gnoblin::services::audio::{Audio, AudioDevice};
use gnoblin::services::prelude::*;

fn show(g: &Gnoblin) -> gnoblin::Result<()> {
    let audio = Audio::get(&g.objects()?.services()?)?;
    match audio.default_output()? {
        Some(output) => {
            let state = if output.muted()? { "muted" } else { "on" };
            g.log(&format!("{}: {state}", output.description()?));
        }
        None => g.log("no output"),
    }
    Ok(())
}

fn watch(device: &AudioDevice) -> gnoblin::Result<()> {
    device
        .on_muted_changed(|g, _| {
            let _ = show(g);
        })?
        .keep();
    Ok(())
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let audio = Audio::get(&g.objects()?.services()?)?;
    for device in audio.devices()? {
        watch(&device)?;
    }
    audio
        .on_device_added(|_, device| {
            let _ = watch(&device);
        })?
        .keep();
    audio
        .on_default_changed(|g, _| {
            let _ = show(g);
        })?
        .keep();
    show(g)
}
```

:::

The same device is the same object for as long as your shell runs, so comparing two devices compares the devices.

## Switch the default output

`setDefault(device)` asks the session manager to make `device` the default of its direction, as `wpctl set-default` does.
It returns an `operation` that settles once:

| Outcome                   | When                                                                                       |
| ------------------------- | ------------------------------------------------------------------------------------------ |
| succeeds                  | PipeWire took the request. The session manager then switches, and `defaultChanged` tells.  |
| fails with `unavailable`  | The library is not connected to PipeWire, or no session manager runs to keep defaults.     |
| fails with `not_found`    | The device has left PipeWire's graph.                                                      |
| fails with `cancelled`    | Your shell cancelled it, or reloaded before it settled.                                    |

Wait for it with `then` and `catch`:

::: tabs

```typescript
import { Audio } from "gnoblin/services/audio";

const audio = Audio.get();
const outputs = audio.devices.filter((device) => device.direction === "output");
if (outputs.length > 1) {
    const operation = audio.setDefault(outputs[1]);
    operation.then(() => console.log("default set"));
    operation.catch((error, code) => console.log(`not switched: ${code}: ${error}`));
}
```

```python
from gnoblin import gnoblin
from gnoblin.services.audio import Audio, AudioDirection

audio = Audio.get()
outputs = [device for device in audio.devices if device.direction == AudioDirection.OUTPUT]
if len(outputs) > 1:
    operation = audio.set_default(outputs[1])
    operation.then(lambda: gnoblin.log("default set"))
    operation.catch(lambda error, code: gnoblin.log(f"not switched: {code}: {error}"))
```

```rust
use gnoblin::services::audio::{Audio, AudioDirection};
use gnoblin::services::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let audio = Audio::get(&g.objects()?.services()?)?;
    let mut outputs = Vec::new();
    for device in audio.devices()? {
        if device.direction()? == AudioDirection::Output {
            outputs.push(device);
        }
    }
    if let Some(second) = outputs.get(1) {
        let operation = audio.set_default(second)?;
        operation.then(|g| {
            g.log("default set");
            Ok(())
        })?;
        operation.catch(|g, error, code| {
            g.log(&format!("not switched: {code}: {error}"));
            Ok(())
        })?;
    }
    Ok(())
}
```

:::

## What the service reads

| Property         | Value                                                                                      |
| ---------------- | ------------------------------------------------------------------------------------------ |
| `available`      | `true` while the library is connected to PipeWire and has read its graph.                  |
| `reason`         | Why `available` is `false`; empty while it is `true`.                                      |
| `default_output` | The device sound plays to by default, or none while the session manager has chosen none.   |
| `default_input`  | The device sound is recorded from by default, or none.                                     |
| `devices`        | Every output (sink) and input (source). The monitors of outputs are left out.              |
| `streams`        | Every application's playback and capture stream. Peak meters' streams are left out.        |

A device has `id` (PipeWire's node number), `name`, `description` (the name to show), `direction` (`output` or
`input`), `volume`, `muted` and `channels`, the volume of each channel. `setChannels` sets those one by one.

A stream has `id`, `appName`, `appId`, `iconName`, `direction`, `volume`, `muted` and `target`, the device it plays to or
records from. In Python and Rust the names are snake case: `default_output`, `app_name`, `set_channels`.

The service tells `deviceAdded`, `deviceRemoved`, `streamAdded` and `streamRemoved` when the graph changes. A device or
stream that goes also tells its own `removed`, and keeps reading its last values.

### When the service cannot read PipeWire

While `available` is `false`, there are no devices or streams, and `reason` says why:

| Reason        | Meaning                                                                                       |
| ------------- | --------------------------------------------------------------------------------------------- |
| `starting`    | The library has not read the graph yet. It is the first value after the first `Audio.get()`. |
| `not-running` | PipeWire does not answer. The library tries again every two seconds.                          |
| `unsupported` | The library was built without PipeWire, so it never reads.                                    |

## Show the privacy indicator

The `Privacy` service of the same library says whether an application records from a microphone or a camera right now.
It reads what the session's services role already watches, so it adds no second watch of PipeWire. Read
`microphoneInUse` and `cameraInUse`, and listen to `changed`:

::: tabs

```typescript
import { Privacy } from "gnoblin/services/privacy";

const privacy = Privacy.get();
privacy.on("changed", () => {
    console.log(`microphone: ${privacy.microphoneInUse} camera: ${privacy.cameraInUse}`);
});
```

```python
from gnoblin import gnoblin
from gnoblin.services.privacy import Privacy

privacy = Privacy.get()


def show():
    gnoblin.log(f"microphone: {privacy.microphone_in_use} camera: {privacy.camera_in_use}")


privacy.on("changed", show)
```

```rust
use gnoblin::services::privacy::Privacy;
use gnoblin::services::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let privacy = Privacy::get(&g.objects()?.services()?)?;
    privacy
        .on_changed(|g| g.log("the privacy indicator changed"))?
        .keep();
    Ok(())
}
```

:::

`available` is `false` while the session's privacy agent (`org.gnoblin.Privacy`) is not on the session bus. `reason` is
then `not-running`, or `no-pipewire` when the agent runs but cannot read PipeWire.

## Reloads

The services library connects to PipeWire once for the whole process, the first time a shell gets the service. A reload
of your shell keeps that connection: the reloaded shell reads the devices at once, with no `starting`.

Every property, event and type is in the [Audio reference](/reference/services/audio) and the
[Privacy reference](/reference/services/privacy).
