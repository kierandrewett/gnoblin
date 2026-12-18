# Animations

Gnoblin animates workspace switches and window changes on its own. `config.kdl` can turn every animation off, and a
[plugin](/write-a-plugin) can animate a window itself.

## What animates

The bundled plugins have these animations. The workspace slide is the `workspace-slide` plugin's, and the window fades and
the placement tween are the `window-fades` plugin's: `window-fades false` in `config.kdl` makes windows appear, move and
go at once. A plugin of your own can animate its windows itself.

- **Workspace switch.** The windows of the workspace being left slide off one side and the new workspace's windows slide in
  from the same side, by one output width over 250 ms with an ease-out cubic curve. The side follows the workspace order.
  A second switch during a slide starts from where the windows are drawn. A three-finger swipe on the touchpad drags the
  slide with your fingers.
- **Open, hide and close.** A window that opens fades in over 200 ms. Hiding a window, as minimising does, fades its last
  picture out over 200 ms. Restoring it during the fade eases it back to opaque. A closing window fades out the same way.
- **Move.** A window that a plugin places somewhere else slides there over 200 ms.

A client that reuses a GPU buffer for its next frame while a fade runs can show through the fade.

## Turn animations off

Reduced motion makes every animation instant: a workspace switch lands at once, a window is hidden at once, and the
titlebar's close fade is skipped. It also tells applications to stop animating. Turn it on in the `appearance` section of
[config.kdl](/guides/configuration-files); saving the file applies it at once:

```kdl
// ~/.config/gnoblin/config.kdl
appearance {
    // true or false; the default is false.
    reduced-motion true
}
```

[Appearance](/guides/appearance#light-and-dark) has the rest of the section.

To stop only the compositor's own fades and placement tweens, for a plugin that animates windows itself, turn off
`builtin_motion`. It takes effect for changes that start after the write, and the compositor turns it on again when the
plugin lets go of the tree:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let model = Gnoblin::get(&g.objects()?)?;
    model.input()?.primary()?.set_builtin_motion(false)?;
    Ok(())
}
```

## Animate a window

`request_transition_with(work, options, finished)` runs `work` once and moves what it changed to the new values over
`duration` milliseconds. This fades each Text Editor window in when it opens:

```rust
use gnoblin::Gnoblin;
use gnoblin::std::{Easing, TransitionOptions};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    g.clients()?
        .on_added(|g, client, _collection| {
            if client.app_id().unwrap_or_default() == "org.gnome.TextEditor" {
                let _ = client.set_opacity(0.0);
                let _ = g.request_transition_with(
                    move |_| client.set_opacity(1.0),
                    Some(&TransitionOptions {
                        duration: g.motion(300.0).unwrap_or(0.0),
                        easing: Easing::EaseOut,
                        ..TransitionOptions::default()
                    }),
                    Some(|_: &Gnoblin| Ok(())),
                );
            }
        })?
        .keep();
    Ok(())
}
```

Replace the app ID with the value `gnoblinctl window list` prints. A plain `set_opacity(0.85)` stays immediate. A
transition is for changes that belong together, and it can change several windows and a workspace's layout in one call:

```rust
use gnoblin::Gnoblin;
use gnoblin::std::{Easing, MasterStackLayout, MasterStackLayoutOptions, TransitionOptions};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let workspace = g.workspaces()?.by_id("dev")?;
    let client = g.input()?.primary()?.focused_client()?;

    if let (Some(workspace), Some(client)) = (workspace, client) {
        let layout = MasterStackLayout::new_with(
            &objects,
            MasterStackLayoutOptions {
                ratio: Some(0.7),
                ..MasterStackLayoutOptions::default()
            },
        )?
        .as_layout()?;
        g.request_transition_with(
            move |_| {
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
            Some(|_: &Gnoblin| Ok(())),
        )?;
    }
    Ok(())
}
```

### Options

| Option     | Accepts                                            | Default   | Effect                                                             |
| ---------- | -------------------------------------------------- | --------- | ------------------------------------------------------------------ |
| `duration` | Milliseconds, 0 or more                            | 250       | The length of the animation. 0 commits at once.                    |
| `easing`   | `Linear`, `Ease`, `EaseIn`, `EaseOut`, `EaseInOut` | `EaseOut` | The CSS timing function of that name.                              |
| `delay`    | Milliseconds, 0 or more                            | 0         | How long the start state is held first. None under reduced motion. |
| `autoplay` | `true` or `false`                                  | `true`    | `false` holds the animation at the start until `play()`.           |

Pass every duration through `g.motion(duration)`. It returns 0 while reduced motion is on, so the change lands at once and
the `finished` handler still runs.

### What the callback may do

The callback runs once and synchronously. Writes to a window's properties are staged, and reading a property inside it gives the
staged value.

- A layout change inside it, such as `workspace.set_layout(&other)`, is worked out once. Each window that moves animates
  from where it is drawn.
- A style change, such as the opacity of the windows' style, animates too.
- The new state is committed when the transition starts, so reading `client.x()` after the call gives the end value.

The callback may not call `request_transition_with` again. It may not call anything with a side effect, because a failed
transition is rolled back and a spawned process cannot be. These calls fail inside it:

- `raise()`, `lower()`, `focus()`, `close()` and `kill()` on a window
- `spawn()`, and `kill()` on a process
- the session's methods, such as logging out

Each is an error that changes nothing. The error names the property, as in `Client#4.opacity: the client is gone`. A style, a
layout and a workspace's gaps and name are put back.

### What animates

| Property                                                         | Result                         |
| ---------------------------------------------------------------- | ------------------------------ |
| `x`, `y`, `z`, `width`, `height`, `rotation`, `scale`, `opacity` | Animates from the drawn value. |
| `visible`, `tiled`, shadows, blur, corner radius                 | Lands at once.                 |

An animation goes on smoothly while the application draws new frames, and a `z`, `rotation` or `scale` a plugin wrote stays
until the plugin writes another.

### Control a running transition

`request_transition_with` returns a `Transition`:

- `progress` (0 to 1, settable) scrubs it, `play()` runs it on, `pause()` holds it, and `reverse()` runs it back to its start.
- `cancel()` writes the end values at once.
- `on_finished` calls its closure once, with whether the transition was cancelled.
- `state` is `running`, `finished` or `cancelled`. A transition that runs back to its start ends `cancelled`.

The reference lists every member: [Transition](/reference/std/transition) and
[TransitionOptions](/reference/std/types/transition#transition_options).

When two transitions write one property, the one that began second owns it and the earlier one goes on with the properties it
still owns. One that has lost every property ends `cancelled`, and so does one a plain write takes a property from.

## Animate a window as it closes

A window whose client destroys it is gone at once, so there is nothing left to animate. Set `linger_ms` on the window first
and the compositor keeps it on screen for that long after its client destroys it. Until then it stays where it was,
drawn as its last picture.

The window's `closed` event comes as the client destroys it, `lingering` turns true, and the plugin animates the window as
it likes and calls `release()` when it is done. This shrinks and fades each window as it closes:

```rust
use gnoblin::Gnoblin;
use gnoblin::std::{Easing, TransitionOptions};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let clients = g.clients()?;
    clients
        .on_added(|_, client, _collection| {
            let _ = client.set_linger_ms(400);
        })?
        .keep();
    clients
        .on_closed(|g, client| {
            if !client.lingering().unwrap_or(false) {
                return;
            }
            let done = client.clone();
            let _ = g.request_transition_with(
                move |_| {
                    client.set_opacity(0.0)?;
                    client.set_scale(&[0.9, 0.9, 1.0])?;
                    Ok(())
                },
                Some(&TransitionOptions {
                    duration: g.motion(250.0).unwrap_or(0.0),
                    easing: Easing::EaseIn,
                    ..TransitionOptions::default()
                }),
                Some(move |_: &Gnoblin| done.release()),
            );
        })?
        .keep();
    Ok(())
}
```

The window goes when one of these comes first:

- the plugin calls `release()`;
- `linger_ms` has passed since the client destroyed it, even if the plugin never calls `release()` (at most 10 seconds:
  a larger value counts as 10000);
- the plugin stops running;
- the session locks.

Nothing the client drew after its last frame shows, and its popups go at once. A window with `linger_ms` at 0, the
default, fades out as before while `builtin_motion` is on.

## Next: named workspaces

[Named workspaces](/recipes/named-workspaces) is a complete plugin that names workspaces and routes windows to them.
