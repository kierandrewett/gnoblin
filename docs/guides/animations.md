# Animations

Gnoblin animates workspace switches and window changes on its own. `config.kdl` turns the animations off, and a
[plugin](/write-a-plugin) can animate a window itself.

## What animates

Three bundled plugins provide the motion:

| Plugin            | Animation                                                        | Duration            |
| ----------------- | ---------------------------------------------------------------- | ------------------- |
| `workspace-slide` | Windows slide off and in by one output width, ease-out cubic     | 250 ms              |
| `workspace-slide` | A three-finger touchpad swipe drags the slide with your fingers  | by hand             |
| `window-fades`    | A new window fades in                                            | 200 ms              |
| `window-fades`    | A hidden or closing window fades its last picture out            | 200 ms              |
| `window-fades`    | A window that a plugin places elsewhere slides there             | 200 ms              |
| `window-state`    | A maximise, a restore and a snap grow or shrink the window       | `maximize-duration` |
| `window-state`    | A minimise shrinks and fades the window, a restore grows it back | `minimize-duration` |

The `window-state` motions are off until `maximize-motion true`. [Window management](/guides/window-management#maximise)
has their duration and curve settings.

## Cancel an animation

When a new request comes during an animation, these turn round from what is on screen, and none restarts from its start,
jumps or waits for the one before:

- A second workspace switch during a slide starts from where the windows are drawn.
- Restoring a window during its fade out eases it back to opaque.
- Maximising a window during its restore, or the other way round, minimising during a restore, and a snap in the middle
  of either, all go on from the rectangle or the look the window has.
- A drag that starts while a window moves takes it from the rectangle it shows.
- Opening the overview and closing it again turns the motion round, and so does a timed write of a plugin to a property
  that another timed write is playing.
- A new `cube` drag while the cube settles on a face takes it where it is drawn, turned and moved away as far as it has come,
  and the settle does not finish.
- The window switcher, alerts, power menu and launcher have no motion of their own. Each toast fades on its own node and the
  visual bell flashes anew for each request, so no request turns one round.

A client that reuses a GPU buffer for its next frame while a fade runs can show through the fade.

![A terminal cut off by the left edge of the screen, partway through the slide that follows a switch to another workspace](../images/gnoblin-workspace-slide-midway.png)

## Turn animations off

Each switch below takes effect when you save `config.kdl`, except `builtin_motion`, which a plugin writes.

| Switch            | Where                     | Accepts           | Default | Effect                                                    |
| ----------------- | ------------------------- | ----------------- | ------- | --------------------------------------------------------- |
| `reduced-motion`  | `appearance` section      | `true` or `false` | `false` | Every animation is instant; applications are told to stop |
| `window-fades`    | Top level of `config.kdl` | `true` or `false` | `true`  | `false` makes windows appear, move and go at once         |
| `workspace-slide` | Top level of `config.kdl` | `true` or `false` | `true`  | `false` makes a workspace switch land at once             |
| `builtin_motion`  | The seat, set by a plugin | `true` or `false` | `true`  | `false` stops the fades and placement tween               |

`reduced-motion` also skips the titlebar's close fade. [Appearance](/guides/appearance#light-and-dark) has the rest of
that section. To turn off everything at once:

```kdl
// ~/.config/gnoblin/config.kdl
appearance {
    reduced-motion true
}
```

To keep one animation and drop the other, switch off its plugin at the top level of `config.kdl`, outside any section.
This keeps the workspace slide and turns off the window fades:

```kdl
// ~/.config/gnoblin/config.kdl
// Windows open and close at once; workspaces still slide
window-fades false
```

`builtin_motion` is for a plugin that animates windows itself. It takes effect for changes that start after the write, and
the compositor turns it on again when the plugin lets go of the tree:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    // Stop the stock fades so this plugin's own animation is the only one
    let model = Gnoblin::get(&g.objects()?)?;
    model.input()?.primary()?.set_builtin_motion(false)?;
    Ok(())
}
```

## Animate a window

Each Rust example on this page is the whole `src/lib.rs` of a plugin crate. [Write a plugin](/write-a-plugin) creates
the crate, links the built library into `~/.config/gnoblin/plugins/` and turns it on in `config.kdl`. After that, each
`cargo build` reloads it in the running session.

`request_transition_with(work, options, finished)` runs `work` once and moves what it changed to the new values over
`duration` milliseconds. This fades each `foot` terminal window in when it opens:

```rust
use gnoblin::Gnoblin;
use gnoblin::stdlib::{Easing, TransitionOptions};
use gnoblin::stdlib::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    // Fade in each new window of the app
    g.clients()?
        .on_added(|g, client, _collection| {
            if client.app_id().unwrap_or_default() == "foot" {
                // Start invisible, then let the transition bring it to opaque
                let _ = client.set_opacity(0.0);
                let _ = g.request_transition_with(
                    move |_| client.set_opacity(1.0),
                    Some(&TransitionOptions {
                        // 0 under reduced motion, so the window shows at once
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
use gnoblin::stdlib::{Easing, MasterStackLayout, MasterStackLayoutOptions, TransitionOptions};
use gnoblin::stdlib::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let workspace = g.workspaces()?.by_id("dev")?;
    let client = g.input()?.primary()?.focused_client()?;

    // Needs a workspace named "dev" and a focused window
    if let (Some(workspace), Some(client)) = (workspace, client) {
        // A wider master column for the workspace
        let layout = MasterStackLayout::new_with(
            &objects,
            MasterStackLayoutOptions {
                ratio: Some(0.7),
                ..MasterStackLayoutOptions::default()
            },
        )?
        .as_layout()?;
        g.request_transition_with(
            // Everything written here animates together
            move |_| {
                client.set_opacity(0.85)?;
                client.set_x(120.0)?;
                workspace.set_layout(&layout)?;
                Ok(())
            },
            Some(&TransitionOptions {
                // 0 under reduced motion, so the change lands at once
                duration: g.motion(250.0)?,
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

| Option     | Accepts                 | Default   | Effect                                                             |
| ---------- | ----------------------- | --------- | ------------------------------------------------------------------ |
| `duration` | Milliseconds, 0 or more | 250       | The length of the animation. 0 commits at once.                    |
| `easing`   | An `Easing` value       | `EaseOut` | The curve of every property. See the next table.                   |
| `delay`    | Milliseconds, 0 or more | 0         | How long the start state is held first. None under reduced motion. |
| `autoplay` | `true` or `false`       | `true`    | `false` holds the animation at the start until `play()`.           |

`easing` takes one of these five `Easing` values and no custom curve. Each is the
[CSS cubic Bézier timing function](https://www.w3.org/TR/css-easing-1/#cubic-bezier-easing-functions) of the same name:

| Value       | Curve                              | Motion                      |
| ----------- | ---------------------------------- | --------------------------- |
| `Linear`    | None                               | The same speed throughout   |
| `Ease`      | `cubic-bezier(0.25, 0.1, 0.25, 1)` | Starts quickly, ends slowly |
| `EaseIn`    | `cubic-bezier(0.42, 0, 1, 1)`      | Starts slowly               |
| `EaseOut`   | `cubic-bezier(0, 0, 0.58, 1)`      | Ends slowly                 |
| `EaseInOut` | `cubic-bezier(0.42, 0, 0.58, 1)`   | Starts and ends slowly      |

Pass every duration through `g.motion(duration)`. It returns 0 while reduced motion is on, so the change lands at once and
the `finished` handler still runs.

The layout in the second example takes these options. Each is optional:

| `MasterStackLayoutOptions` | Accepts                               | Default                   | Effect                                 |
| -------------------------- | ------------------------------------- | ------------------------- | -------------------------------------- |
| `ratio`                    | `0.1` to `0.9`                        | `0.5`                     | The share of the span the master takes |
| `master_count`             | A whole number; `0` stacks everything | `1`                       | How many windows share the master area |
| `gap`                      | Pixels, 0 or more                     | The workspace's inner gap | The gap between tiles                  |
| `orientation`              | `left`, `right`, `top` or `bottom`    | `left`                    | The side of the master area            |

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

### Which properties animate

| Property                     | Value                                    | Inside a transition       |
| ---------------------------- | ---------------------------------------- | ------------------------- |
| `x`, `y`                     | Logical pixels                           | Animates from drawn value |
| `width`, `height`            | Logical pixels                           | Animates from drawn value |
| `z`                          | Depth; negative is toward the camera     | Animates from drawn value |
| `rotation`                   | Three radians, about the x, y and z axes | Animates from drawn value |
| `scale`                      | Three numbers, along x, y and z; not one | Animates from drawn value |
| `opacity`                    | `0` to `1`; the compositor clamps it     | Animates from drawn value |
| `visible`, `tiled`           | `true` or `false`                        | Lands at once             |
| Shadows, blur, corner radius | Each effect's own values                 | Lands at once             |

An animation goes on smoothly while the application draws new frames, and a `z`, `rotation` or `scale` a plugin wrote stays
until the plugin writes another.

### Control a running transition

`request_transition_with` returns a `Transition`:

| Member        | Accepts or returns                   | Effect                                              |
| ------------- | ------------------------------------ | --------------------------------------------------- |
| `progress`    | `0.0` to `1.0`, settable             | Scrubs the animation to that point                  |
| `play()`      |                                      | Runs it on from where it is                         |
| `pause()`     |                                      | Holds it where it is                                |
| `reverse()`   |                                      | Runs it back to its start; it then ends `cancelled` |
| `cancel()`    |                                      | Writes the end values at once                       |
| `on_finished` | A closure taking `cancelled: bool`   | Called once when the transition ends                |
| `state`       | `running`, `finished` or `cancelled` | Where the transition is                             |

The reference lists every member: [Transition](/reference/std/transition) and
[TransitionOptions](/reference/std/types/transition#transition_options).

When two transitions write one property, the one that began second owns it and the earlier one goes on with the properties it
still owns. One that has lost every property ends `cancelled`, and so does one a plain write takes a property from.

## Animate a window as it closes

A window whose client closes it is gone at once, so there is nothing left to animate. Set `linger_ms` on the window first
and the compositor keeps it on screen for that long after its client closes it. Until then it stays where it was, drawn as
its last picture.

A client closes a window by:

- destroying it;
- exiting;
- taking it off the screen with no buffer, which terminals and most toolkits do before they destroy it.

The window lingers whichever the client does.

| Property    | Accepts                                   | Default | Effect                                               |
| ----------- | ----------------------------------------- | ------- | ---------------------------------------------------- |
| `linger_ms` | Milliseconds; above 10000 counts as 10000 | 0       | How long the window stays after its client closes it |
| `lingering` | Read only: `true` or `false`              | `false` | `true` while the window waits for `release()`        |

Set `linger_ms` when the window opens, animate when `closed` arrives, and call `release()` when done. This shrinks and
fades each window as it closes:

```rust
use gnoblin::Gnoblin;
use gnoblin::stdlib::{Easing, TransitionOptions};
use gnoblin::stdlib::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let clients = g.clients()?;
    clients
        .on_added(|_, client, _collection| {
            // Keep the window for 400 ms after its client closes it
            let _ = client.set_linger_ms(400);
        })?
        .keep();
    clients
        .on_closed(|g, client| {
            // Only windows that were given a linger time
            if !client.lingering().unwrap_or(false) {
                return;
            }
            let done = client.clone();
            let _ = g.request_transition_with(
                // Fade and shrink the leftover picture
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
                // Hand the window back when the animation ends
                Some(move |_: &Gnoblin| done.release()),
            );
        })?
        .keep();
    Ok(())
}
```

The window goes when one of these comes first:

- the plugin calls `release()`;
- `linger_ms` has passed since the client closed it, even if the plugin never calls `release()` (at most 10 seconds:
  a larger value counts as 10000);
- the plugin stops running;
- the session locks.

Nothing the client drew after its last frame shows, and its popups go at once. A window with `linger_ms` at 0, the
default, fades out as before while `builtin_motion` is on.

A client that takes a window off the screen and never destroys it keeps the window: when its time is up the window has no
node until the client maps it again, and a window that maps again while the plugin still keeps the node gets a new one.

## Next: named workspaces

[Named workspaces](/recipes/named-workspaces) is a complete plugin that names workspaces and routes windows to them.
