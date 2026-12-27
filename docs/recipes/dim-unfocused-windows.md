# Dim unfocused windows

Set the opacity of windows that do not have the keyboard. This is the `src/lib.rs` of a
[plugin](/write-a-plugin):

```rust
use gnoblin::{ClientCollectionListenerHandlers, Gnoblin};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?;
    let clients = g.clients()?;
    let listener = ClientCollectionListenerHandlers {
        on_focus_changed: Some(Box::new(|_, client, focused| {
            client.set_opacity(if focused { 1.0 } else { 0.7 })?;
            Ok(())
        })),
        ..Default::default()
    }
    .implement(&objects)?;
    clients.add_listener(&listener)?;
    Ok(())
}
```

`on_focus_changed` runs each time a window gains or loses the keyboard. `opacity` is a number from `0` (transparent) to `1`
(opaque); both examples use `0.7` for an unfocused window. The listener hears windows, not layer surfaces.

![Two terminals over a patterned wallpaper: the one with the keyboard is opaque, and the other shows the wallpaper through it](../images/gnoblin-dim-unfocused-windows.png)

To fade the change instead of cutting it, set the opacity inside a transition that lasts 180 ms:

```rust
use gnoblin::{ClientCollectionListenerHandlers, Gnoblin};
use gnoblin::stdlib::{Easing, TransitionOptions};
use gnoblin::stdlib::prelude::*;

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
                    client.set_opacity(if focused { 1.0 } else { 0.7 })?;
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

See [Animations](/guides/animations#what-the-callback-may-do) for what the work callback may change.

Opacity affects text and controls too. For a translucent panel with opaque text, use transparency in the client's
background instead. Remove the listener and rebuild to go back to full opacity.

See [Window effects](/guides/window-effects) for the style properties.

## Next: dwindle like Hyprland

[Dwindle like Hyprland](/recipes/dwindle-like-hyprland) is a plugin that tiles windows by splitting the space in two.
