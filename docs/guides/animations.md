# Animations

Gnoblin animates workspace switches and window changes on its own. Your shell file can turn that off or animate a window
itself.

## What animates

The std library sets the desktop's look, so a shell with no std library (a core-only shell) has none of this and animates
its own windows.

- **Workspace switch.** The windows of the workspace being left slide off one side and the new workspace's windows slide in
  from the same side, by one output width over 200 ms with an ease-out cubic curve. The side follows the workspace order.
  A second switch during a slide starts from where the windows are drawn. A three-finger swipe on the touchpad drags the
  slide with your fingers.
- **Hide and close.** Hiding a window, as minimising does, fades its last picture out over 200 ms. Restoring it during the
  fade eases it back to opaque. A closing window fades out the same way.

A client that reuses a GPU buffer for its next frame while a fade runs can show through the fade.

## Turn animations off

Reduced motion makes every animation instant: a workspace switch lands at once, a window is hidden at once, and the
titlebar's close fade is skipped. A shell can read it as `gnoblin.input.primary.settings.reducedMotion`, but cannot set it.

To stop only the compositor's own fades and placement tweens, for a shell that animates windows itself, turn off
`builtinMotion`. It takes effect for changes that start after the write, and the compositor turns it on again when the
shell lets go of the tree:

::: tabs

```typescript
gnoblin.input.primary.builtinMotion = false;
```

```python
from gnoblin import gnoblin

gnoblin.input.primary.builtin_motion = False
```

```rust
use gnoblin_core as gnoblin;
use gnoblin_core::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    let model = Gnoblin::get(&g.objects()?)?;
    model.input()?.primary()?.set_builtin_motion(false)?;
    Ok(())
}
```

:::

## Animate a window

`gnoblin.requestTransition(work, options)` runs `work` once and moves what it changed to the new values over
`options.duration` milliseconds. It is `GnoblinAugment.get().request_transition` in Python and
`model.request_transition(..)` in Rust. This fades each Text Editor window in when it opens:

::: tabs

```typescript
import { Gnoblin, ClientCollectionListener } from "gnoblin-core";
import type { Client } from "gnoblin-core";
import "gnoblin-std";

const gnoblin = Gnoblin.get();

gnoblin.clients.addListener(
    new (class extends ClientCollectionListener {
        onAdded(client: Client) {
            if (client.appId === "org.gnome.TextEditor") {
                client.opacity = 0;
                gnoblin.requestTransition(
                    () => {
                        client.opacity = 1;
                    },
                    { duration: gnoblin.motion(300), easing: "ease-out" },
                );
            }
        }
    })(),
);
```

```python
from gnoblin import Client, Gnoblin
from gnoblin.std import Easing, GnoblinAugment, TransitionOptions

gnoblin = Gnoblin.get()


@gnoblin.clients.on("added")
def fade_in(client: Client) -> None:
    if client.app_id == "org.gnome.TextEditor":
        client.opacity = 0

        def reveal() -> None:
            client.opacity = 1

        GnoblinAugment.get().request_transition(
            reveal,
            TransitionOptions(duration=gnoblin.motion(300), easing=Easing.EASE_OUT),
        )
```

```rust
use gnoblin_core::Gnoblin;
use gnoblin_std::{Easing, TransitionOptions};
use gnoblin_std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin_std::Result<()> {
    let objects = g.objects()?;
    let clients = Gnoblin::get(&objects)?.clients()?;
    clients
        .on_added(move |client, _collection| {
            if client.app_id().unwrap_or_default() == "org.gnome.TextEditor" {
                let _ = client.set_opacity(0.0);
                let Ok(model) = Gnoblin::get(&objects) else {
                    return;
                };
                let _ = model.request_transition(
                    move || client.set_opacity(1.0),
                    Some(&TransitionOptions {
                        duration: model.motion(300.0).unwrap_or(0.0),
                        easing: Easing::EaseOut,
                        ..TransitionOptions::default()
                    }),
                    Some(|| Ok(())),
                );
            }
        })?
        .keep();
    Ok(())
}
```

:::

Replace the app ID with the value `gnoblinctl window list` prints. A plain assignment such as `client.opacity = 0.85` stays
immediate. A transition is for changes that belong together, and it can change several windows and a workspace's layout in
one call:

::: tabs

```typescript
import { gnoblin } from "gnoblin-core";
import { MasterStackLayout } from "gnoblin-std";

const workspace = gnoblin.workspaces.byId("dev");
const client = gnoblin.input.primary.focusedClient;

if (workspace && client) {
    gnoblin.requestTransition(
        () => {
            client.opacity = 0.85;
            client.x = 120;
            workspace.layout = new MasterStackLayout({ ratio: 0.7 });
        },
        { duration: 250, easing: "ease-out" },
    );
}
```

```python
from gnoblin import Gnoblin
from gnoblin.std import Easing, GnoblinAugment, MasterStackLayout, TransitionOptions, Workspaces

gnoblin = Gnoblin.get()

workspace = Workspaces.get().by_id("dev")
client = gnoblin.input.primary.focused_client

if workspace is not None and client is not None:
    target = workspace
    window = client

    def stage() -> None:
        window.opacity = 0.85
        window.x = 120.0
        target.layout = MasterStackLayout(ratio=0.7)

    GnoblinAugment.get().request_transition(stage, TransitionOptions(duration=250.0, easing=Easing.EASE_OUT))
```

```rust
use gnoblin_core::Gnoblin;
use gnoblin_std::{Easing, MasterStackLayout, MasterStackLayoutOptions, TransitionOptions};
use gnoblin_std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin_std::Result<()> {
    let model = Gnoblin::get(&g.objects()?)?;
    let objects = g.objects()?.std()?;
    let workspace = model.workspaces()?.by_id("dev")?;
    let client = model.input()?.primary()?.focused_client()?;

    if let (Some(workspace), Some(client)) = (workspace, client) {
        let layout = MasterStackLayout::new_with(
            &objects,
            MasterStackLayoutOptions {
                ratio: Some(0.7),
                ..MasterStackLayoutOptions::default()
            },
        )?
        .as_layout()?;
        model.request_transition(
            move || {
                client.set_opacity(0.85)?;
                client.set_x(120.0)?;
                workspace.set_layout(&layout)?;
                Ok(())
            },
            Some(&TransitionOptions {
                duration: 250.0,
                easing: Easing::EaseOut,
                ..TransitionOptions::default()
            }),
            Some(|| Ok(())),
        )?;
    }
    Ok(())
}
```

:::

### Options

| Option     | Accepts                                                | Default    | Effect                                                             |
| ---------- | ------------------------------------------------------ | ---------- | ------------------------------------------------------------------ |
| `duration` | Milliseconds, 0 or more                                | 250        | The length of the animation. 0 commits at once.                    |
| `easing`   | `linear`, `ease`, `ease-in`, `ease-out`, `ease-in-out` | `ease-out` | The CSS timing function of that name.                              |
| `delay`    | Milliseconds, 0 or more                                | 0          | How long the start state is held first. None under reduced motion. |
| `autoplay` | `true` or `false`                                      | `true`     | `false` holds the animation at the start until `play()`.           |

TypeScript takes the easing as its name, Python as `Easing.EASE_OUT` and Rust as `Easing::EaseOut`. Any other name is refused
with an error that lists the known ones.

Pass every duration through `motion(duration)`: `gnoblin.motion(duration)`, or `model.motion(duration)?` in Rust. It returns 0
while reduced motion is on, so the change lands at once and the `finished` handler still runs.

### What the callback may do

The callback runs once and synchronously. Writes to a window's properties are staged, and reading a property inside it gives the
staged value.

- A layout change inside it, such as `workspace.layout = other`, is worked out once. Each window that moves animates from where
  it is drawn.
- A style change such as `gnoblin.clients.style.opacity = 0.6` animates too.
- The new state is committed when the transition starts, so reading `client.x` after the call gives the end value.

The callback may not be asynchronous, return a value or call `requestTransition`. It may not call anything with a side effect,
because a failed transition is rolled back and a spawned process cannot be. These calls fail inside it:

- `raise()`, `lower()`, `focus()`, `close()` and `kill()` on a window
- `gnoblin.spawn()` and `gnoblin.shell()`, and `kill()` on a process
- `gnoblin.session.*()`

Each is an error that changes nothing. The error names the property, as in `Client#4.opacity: the client is gone`. A style, a
layout and a workspace's gaps and name are put back.

### What animates

| Property                                         | Result                         |
| ------------------------------------------------ | ------------------------------ |
| `x`, `y`, `z`, `opacity`                         | Animates from the drawn value. |
| `width`, `height`, `rotation`, `scale`           | Lands at once.                 |
| `visible`, `tiled`, shadows, blur, corner radius | Lands at once.                 |

### Control a running transition

`requestTransition` returns a `Transition`:

- `progress` (0 to 1, settable) scrubs it, `play()` runs it on, `pause()` holds it, and `reverse()` runs it back to its start.
- `cancel()` writes the end values at once.
- `on("finished", fn)` calls `fn(cancelled)` once (`on_finished` in Rust).
- `state` is `running`, `finished` or `cancelled`. A transition that runs back to its start ends `cancelled`.

The reference lists every member: [Transition](/reference/std/transition) and
[TransitionOptions](/reference/std/types/transition#transition_options).

When two transitions write one property, the one that began second owns it and the earlier one goes on with the properties it
still owns. One that has lost every property ends `cancelled`, and so does one a plain assignment takes a property from.
