# Privacy indicator

The `Privacy` service says whether an application records from a microphone or a camera right now. It reads
PipeWire, the sound and video server, through the session's services role, which already watches it. The service adds no
second connection to PipeWire, and it reports cameras as well as microphones.

Setup, the `available` and `reason` states and reloads are the same for every service; see the
[services library](/services/overview).

## Show when something records

Read `microphone_in_use` and `camera_in_use`, and listen to `changed`. This shell logs both each time either one flips:

::: tabs

```typescript
import { Privacy } from "gnoblin/services/privacy";

const privacy = Privacy.get();

// A bar would show or hide its dot here. Logging stands in for it.
privacy.on("changed", () => {
    console.log(`microphone: ${privacy.microphoneInUse} camera: ${privacy.cameraInUse}`);
});
```

```python
from gnoblin import gnoblin
from gnoblin.services.privacy import Privacy

privacy = Privacy.get()


# A bar would show or hide its dot here. Logging stands in for it.
def show():
    gnoblin.log(f"microphone: {privacy.microphone_in_use} camera: {privacy.camera_in_use}")


privacy.on("changed", show)
```

```rust
use gnoblin::services::privacy::Privacy;
use gnoblin::services::prelude::*;

// A bar would show or hide its dot here. Logging stands in for it.
fn show(g: &Gnoblin) -> gnoblin::Result<()> {
    let privacy = Privacy::get(&g.objects()?.services()?)?;
    g.log(&format!(
        "microphone: {} camera: {}",
        privacy.microphone_in_use()?,
        privacy.camera_in_use()?
    ));
    Ok(())
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let privacy = Privacy::get(&g.objects()?.services()?)?;
    privacy
        .on_changed(|g| {
            let _ = show(g);
        })?
        .keep();
    Ok(())
}
```

:::

## When the indicator cannot read

`available` is `false` while the session's privacy agent, `org.gnoblin.Privacy`, is not on the session bus. Both
properties then read `false`, so a bar that draws a dot for `true` stays quiet rather than wrong.

Besides the shared reasons, this service has one of its own: `no-pipewire` means the agent runs but cannot read
PipeWire. `not-running` means the agent itself is not on the bus, and the service starts reading when it appears.

Every property, event and type is in the [Privacy reference](/reference/services/privacy).
