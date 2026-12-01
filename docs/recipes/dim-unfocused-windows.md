# Dim unfocused windows

Set the opacity of windows that do not have the keyboard. Put the script in the file for your language: `shell.ts`,
`shell.py`, or a shell library written in Rust (see [Configuration files](/guides/configuration-files)).

::: tabs

```typescript
import { gnoblin } from "gnoblin-core";

gnoblin.clients.addListener({
    onFocusChanged(client, focused) {
        client.opacity = focused ? 1 : 0.95;
    },
});
```

```python
from gnoblin import Client, ClientCollectionListener, Gnoblin


class DimUnfocused(ClientCollectionListener):
    def on_focus_changed(self, client: Client, focused: bool) -> None:
        client.opacity = 1.0 if focused else 0.95


Gnoblin.get().clients.add_listener(DimUnfocused())
```

```rust
use gnoblin::{ClientCollectionListenerHandlers, Gnoblin};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    let objects = g.objects()?;
    let clients = g.clients()?;
    let listener = ClientCollectionListenerHandlers {
        on_focus_changed: Some(Box::new(|_, client, focused| {
            client.set_opacity(if focused { 1.0 } else { 0.95 })?;
            Ok(())
        })),
        ..Default::default()
    }
    .implement(&objects)?;
    clients.add_listener(&listener)?;
    Ok(())
}
```

:::

`on_focus_changed` runs each time a window gains or loses the keyboard. `opacity` is a number from `0` (transparent) to `1`
(opaque); every example uses `0.95` for an unfocused window. The listener hears windows, not layer surfaces.

To fade the change instead of cutting it, run the assignment inside a transition that lasts 180 ms.

::: tabs

```typescript
import { gnoblin } from "gnoblin-core";
import type {} from "gnoblin-std";

gnoblin.clients.addListener({
    onFocusChanged(client, focused) {
        gnoblin.requestTransition(
            () => {
                client.opacity = focused ? 1 : 0.95;
            },
            { duration: 180 },
        );
    },
});
```

```python
from gnoblin import Client, ClientCollectionListener, Gnoblin
from gnoblin.std import GnoblinAugment, TransitionOptions


class FadeUnfocused(ClientCollectionListener):
    def on_focus_changed(self, client: Client, focused: bool) -> None:
        def set_opacity() -> None:
            client.opacity = 1.0 if focused else 0.95

        GnoblinAugment.get().request_transition(set_opacity, TransitionOptions(duration=180))


Gnoblin.get().clients.add_listener(FadeUnfocused())
```

```rust
use gnoblin::{ClientCollectionListenerHandlers, Gnoblin};
use gnoblin::std::{Easing, TransitionOptions};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?;
    let clients = g.clients()?;
    let listener = ClientCollectionListenerHandlers {
        on_focus_changed: Some(Box::new(|g, client, focused| {
            let options = TransitionOptions {
                duration: 180.0,
                easing: Easing::Linear,
                delay: 0.0,
                autoplay: true,
            };
            g.request_transition_with(
                move |_| {
                    client.set_opacity(if focused { 1.0 } else { 0.95 })?;
                    Ok(())
                },
                Some(&options),
                Some(|_: &Gnoblin| Ok(())),
            )?;
            Ok(())
        })),
        ..Default::default()
    }
    .implement(&objects)?;
    clients.add_listener(&listener)?;
    Ok(())
}
```

:::

See [Animations](/guides/animations#what-the-callback-may-do) for what the work callback may change.

Opacity affects text and controls too. For a translucent panel with opaque text, use transparency in the client's
background instead. Remove the listener and save to go back to full opacity.

See [Window effects](/guides/window-effects) for the style properties.
