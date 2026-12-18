# Shortcuts in a plugin

A [plugin](/write-a-plugin) binds keys, screen edges and touchscreen gestures in code. Each example below is a whole `src/lib.rs`; [Write a plugin](/write-a-plugin) shows how to build it and load it into your session. For shortcuts in `config.kdl`, see [Shortcuts](/guides/shortcuts).

## Bind a key in a plugin

A [plugin](/write-a-plugin) binds keys in code, which can do more than start a program.
`g.bind(trigger, closure)` runs the closure when the key goes down:

```rust
use gnoblin::Gnoblin;
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    // Super+Q closes the window that has the keyboard
    g.bind("Super+q", |g| -> gnoblin::Result<()> {
        if let Some(client) = g.clients()?.focused()? {
            client.close()?;
        }
        Ok(())
    })?;
    // Super+M runs a program with its arguments
    g.bind("Super+m", |g| g.spawn(["notify-send", "Gnoblin", "hello"]))?;
    Ok(())
}
```

`focused()` on the clients collection is the window with the keyboard focus, if any. `spawn` takes the program and each
argument as a separate string, so a space inside a string stays in that argument.

A plugin's triggers also name pointer buttons, the scroll wheel and touchpad gestures:

| Trigger                  | Input                                                      |
| ------------------------ | ---------------------------------------------------------- |
| `"Super"`                | A tap of Super, with no other key                          |
| `"Super+MouseLeft+Drag"` | A drag with Super held and the left button                 |
| `"Super+WheelDown"`      | Each notch the scroll wheel turns down while Super is held |
| `"Swipe3"`               | A three-finger swipe                                       |

Triggers take these forms, and the [triggers](/reference/core/triggers) page has the whole grammar:

| Trigger form   | Accepted values                                                                  | Runs                                    |
| -------------- | -------------------------------------------------------------------------------- | --------------------------------------- |
| Pointer        | `MouseLeft`, `MouseMiddle` or `MouseRight`, then `Click` or `Drag`               | On the click, or through the drag       |
| Wheel          | `WheelUp`, `WheelDown`, `WheelLeft` or `WheelRight`, with at least one modifier  | Once for each notch                     |
| Swipe or pinch | `Swipe` or `Pinch`, 2 to 5 fingers, optional direction: `Swipe3Left`, `Pinch4In` | As the gesture runs                     |
| Hold           | `Hold` and 2 to 5 fingers: `Hold3`                                               | When the fingers lift, not if they move |

A wheel binding stops the window under the pointer from scrolling for that direction; a notch the other way still scrolls
it.

### Hot corners and screen edges

`bind_region(region, dwell_ms, closure)` runs a closure when the pointer rests in a corner or against an edge of a
monitor:

| Argument   | Accepted values                                                                            | Meaning                                    |
| ---------- | ------------------------------------------------------------------------------------------ | ------------------------------------------ |
| `region`   | `top-left`, `top-right`, `bottom-left`, `bottom-right`, `top`, `bottom`, `left` or `right` | The corner or edge                         |
| `dwell_ms` | `0` to `10000`                                                                             | How long the pointer must rest there first |

This opens a launcher when the pointer stays in the top-left corner for 150 ms:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    // Rest the pointer in the corner for 150 ms
    g.host().bind_region("top-left", 150, |g, event| {
        if event.pressed() {
            g.spawn("fuzzel").ok();
        }
    })?;
    Ok(())
}
```

The closure hears `Press` when the time is up and `Release` when the pointer leaves. Every monitor has the region, and
the pointer and the window under it behave as usual. Nothing fires while the session is locked.

The pointer has to come into the region. If it is already there when the plugin starts (the pointer starts in the
top-left corner), or stays there while the session is locked or the plugin holds a grab of the pointer, the region fires
only after the pointer leaves and comes back.

### Touchscreen gestures

`bind_touch_gesture(kind, fingers, edge, closure)` runs a closure for each step of a swipe or pinch on a touchscreen:

| Argument  | Accepted values                                                         | Meaning                                                       |
| --------- | ----------------------------------------------------------------------- | ------------------------------------------------------------- |
| `kind`    | `GestureKind::Swipe` or `GestureKind::Pinch`; a touchscreen has no hold | The movement to take                                          |
| `fingers` | `2` to `5`                                                              | How many fingers touch the screen                             |
| `edge`    | `None`, or `Some(ScreenEdge::Left)`, `Right`, `Top` or `Bottom`         | With an edge, only a swipe that starts within 48 pixels of it |

This takes a two-finger swipe in from the left edge:

```rust
use gnoblin::Gnoblin;
use gnoblin::host::{GestureKind, ScreenEdge};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    // Called for each step of the gesture
    g.host().bind_touch_gesture(GestureKind::Swipe, 2, Some(ScreenEdge::Left), |_, step| {
        println!("{:?} {}", step.phase, step.dx);
    })?;
    Ok(())
}
```

The fingers reach the app under them as usual until the gesture is recognised. From then on the gesture is the plugin's:
the app's touches are cancelled, and it hears nothing more until every finger has lifted.

`dx` and `dy` are in logical pixels from where the gesture began. A swipe or pinch no plugin takes stays with the app,
and nothing is recognised while the session is locked.

### Minimise and restore

`set_maximised`, `set_minimised` and `set_fullscreen` ask the compositor for the change. This binds Super+Down to restore a
maximised window first and minimise it on the second press:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    // Super+Down: restore a maximised window, otherwise minimise it
    g.bind("Super+Down", |g| -> gnoblin::Result<()> {
        let input = g.input()?;
        let primary = input.primary()?;
        // Nothing to do when no window has the keyboard
        let Some(client) = primary.focused_client()? else { return Ok(()) };
        if client.maximised()? {
            client.set_maximised(false)?;
        } else {
            client.set_minimised(true)?;
        }
        Ok(())
    })?;
    Ok(())
}
```

A minimised window is hidden and the keyboard goes to the topmost window left.

### Move, resize and snap windows

The `pointer-drags` plugin moves a window with Super and the left button, and resizes it with Super and the right button. A
plugin of your own installs the same bindings, and a `trigger` picks other buttons or modifiers:

```rust
use gnoblin::Gnoblin;
use gnoblin::std::{
    FloatingLayout, MoveBinding, MoveBindingOptions, ResizeBinding, ResizeBindingOptions, Workspace, WorkspaceOptions,
    Workspaces,
};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    // Window moving and resizing need a floating workspace
    let layout = FloatingLayout::new(&objects)?.as_layout()?;
    let workspace = Workspace::new_with(&objects, "main", WorkspaceOptions { name: None, gaps: None, layout: Some(layout) })?;
    Workspaces::get(&objects)?.add(&workspace)?;
    // Move with Alt and the left button instead of Super
    MoveBinding::new_with(
        &objects,
        MoveBindingOptions { priority: None, trigger: Some("Alt+MouseLeft+Drag".into()), snap: None, snap_margin: None },
    )?
    .install()?;
    // Resize with Alt and the right button
    ResizeBinding::new_with(
        &objects,
        ResizeBindingOptions { priority: None, trigger: Some("Alt+MouseRight+Drag".into()), grip: None },
    )?
    .install()?;
    Ok(())
}
```

A window dropped at a screen edge snaps to it while `edge-tiling` is on, which is the default; see
[Snap to a screen edge](/guides/window-management#snap-to-a-screen-edge).

| Binding         | Option        | Accepted values                                                               | Default    | Effect                                         |
| --------------- | ------------- | ----------------------------------------------------------------------------- | ---------- | ---------------------------------------------- |
| `MoveBinding`   | `snap`        | `true`, `false`                                                               | `true`     | `false` turns edge tiling off for that binding |
| `MoveBinding`   | `snap_margin` | Pixels from the edge                                                          | `4`        | How close to an edge a drop snaps              |
| `ResizeBinding` | `grip`        | `quadrant`, `nearest`, `top_left`, `top_right`, `bottom_left`, `bottom_right` | `quadrant` | What a press holds                             |

The `grip` values: `quadrant` holds the corner of the quarter of the window you pressed in, `nearest` the nearest edge,
and the four corner names always that corner.

A move drag on a maximised window restores the window to the size it had before, under the pointer, and then moves it. A
resize drag keeps the edges you are not dragging in place, also when the application rounds its size, as a terminal does.

Both classes are in the reference: [MoveBinding](/reference/std/move-binding) and [ResizeBinding](/reference/std/resize-binding).

For touchpad swipes and pinches that run a command, see [Touchpad gestures](/guides/touchpad-gestures).

## Next: workspaces

[Workspaces](/guides/workspaces) sets up and switches workspaces.
