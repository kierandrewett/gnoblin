# Shortcuts in a plugin

A [plugin](/write-a-plugin) binds keys, screen edges and touchscreen gestures in code. Each example below is a whole `src/lib.rs`; [Write a plugin](/write-a-plugin) shows how to build it and load it into your session. For shortcuts in `config.kdl`, see [Shortcuts](/guides/shortcuts).

## Bind a key in a plugin

A [plugin](/write-a-plugin) binds keys in code, which can do more than start a program. `g.bind(trigger, closure)` takes
two required arguments:

- `trigger` (`&str`): the key or input to claim, such as `"Super+q"`. The forms are below.
- `closure`: runs each time the trigger goes down. It gets the plugin's `g` and returns `()` or a `Result`; Gnoblin logs
  an `Err` as a warning.

The claim works at once, and no app sees the trigger while the plugin holds it. `bind` returns an error if Gnoblin
refuses the trigger.

```rust
use gnoblin::Gnoblin;
use gnoblin::stdlib::prelude::*;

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
| Key            | Modifiers joined by `+`, then one key name: `Super+q`, `Super+Shift+exclam`      | When the key goes down                  |
| Pointer        | `MouseLeft`, `MouseMiddle` or `MouseRight`, then `Click` or `Drag`               | On the click, or through the drag       |
| Wheel          | `WheelUp`, `WheelDown`, `WheelLeft` or `WheelRight`, with at least one modifier  | Once for each notch                     |
| Swipe or pinch | `Swipe` or `Pinch`, 2 to 5 fingers, optional direction: `Swipe3Left`, `Pinch4In` | As the gesture runs                     |
| Hold           | `Hold` and 2 to 5 fingers: `Hold3`                                               | When the fingers lift, not if they move |

The parts of a key trigger:

- Modifiers: `Shift`, `Ctrl`, `Alt`, `Meta`, `Super` and `Hyper`, in upper or lower case.
- The key: an XKB keysym name, such as `q`, `Return`, `Down` or `exclam`, with its case kept. A typed symbol is not a
  key name, so Gnoblin refuses `Super+!`; write `Super+exclam` or `Super+Shift+1`. To find a key's keysym name, run the
  `wev` program from a terminal and press the key: it prints the name after `sym:`.

A wheel binding stops the window under the pointer from scrolling for that direction; a notch the other way still scrolls
it.

### Hot corners and screen edges

`g.host().bind_region(region, dwell_ms, closure)` runs a closure when the pointer rests in a corner or against an edge
of a monitor. All three arguments are required, and none has a default.

| Argument   | Type   | Accepted values                                                                            | Meaning                                                    |
| ---------- | ------ | ------------------------------------------------------------------------------------------ | ---------------------------------------------------------- |
| `region`   | `&str` | `top-left`, `top-right`, `bottom-left`, `bottom-right`, `top`, `bottom`, `left` or `right` | The corner or edge, written exactly so, in lower case      |
| `dwell_ms` | `u32`  | `0` to `10000` milliseconds                                                                | How long the pointer must rest there; `0` fires on arrival |

A region is the last logical pixel at that border of the monitor the pointer is on:

- A corner needs both borders, so `top-left` is the single pixel at the corner.
- An edge is the whole border, so `left` includes both left corners.
- Every monitor has the region. An edge two monitors share is one the pointer passes through, so it fires only if the
  pointer rests there for the dwell.

Gnoblin refuses a region name not in the table, such as `Top-Left`, and a dwell above `10000`. Then `bind_region`
returns an error naming the accepted values and claims nothing.

A claim works at once. It lasts until you call `unsubscribe()` on the `Subscription` that `bind_region` returns, or
until the plugin reloads or stops.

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

The closure takes the host and the event, and returns `()` or a `Result`; Gnoblin logs an `Err` as a warning. The event
has two fields:

| Field   | Values                                       | Meaning                                                                    |
| ------- | -------------------------------------------- | -------------------------------------------------------------------------- |
| `state` | `ChordState::Press` or `ChordState::Release` | `Press` once the pointer has rested for `dwell_ms`; `Release` when it ends |
| `chord` | The region's name, such as `top-left`        | Which region fired, for a closure shared by several regions                |

`event.pressed()` is true for `Press`. Each visit fires `Press` at most once, however long the pointer stays. `Release`
follows only a `Press`, and comes when the pointer leaves the region, the session locks, or the plugin grabs the
pointer. The claim takes nothing from anyone: the pointer keeps moving and the window under it still hears the motion.

The region never fires while the session is locked or the plugin holds a grab of the pointer.

The pointer also has to come into the region while the region can fire. It fires only after the pointer leaves and
comes back when the pointer:

- is already there as the plugin starts or reloads; the pointer starts in the top-left corner.
- stays there through a lock or a grab. A corner that opened a grab therefore stays quiet when the grab ends with the
  pointer still in it.

### Touchscreen gestures

`g.host().bind_touch_gesture(kind, fingers, edge, closure)` runs a closure for each step of a swipe or pinch on a
touchscreen. Every argument is required; none has a default.

| Argument  | Type                 | Accepted values                                                                          | Meaning                           |
| --------- | -------------------- | ---------------------------------------------------------------------------------------- | --------------------------------- |
| `kind`    | `GestureKind`        | `GestureKind::Swipe` (fingers move together) or `GestureKind::Pinch` (apart or together) | The movement to take              |
| `fingers` | `u8`                 | `2` to `5`                                                                               | How many fingers touch the screen |
| `edge`    | `Option<ScreenEdge>` | `None` for anywhere, or `Some(ScreenEdge::Left)`, `Right`, `Top` or `Bottom`             | Where a swipe must start          |

An edge swipe starts within 48 logical pixels of that border of the monitor the first finger touches. Gnoblin refuses a
finger count outside `2` to `5`, `GestureKind::Hold`, since a touchscreen has no hold, and a pinch with an edge:
`bind_touch_gesture` returns an error and claims nothing.

This takes a two-finger swipe in from the left edge:

```rust
use gnoblin::Gnoblin;
use gnoblin::input::{GestureKind, ScreenEdge};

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

The closure gets the host and one step of the gesture:

| Field      | Type        | Meaning                                         |
| ---------- | ----------- | ----------------------------------------------- |
| `phase`    | `DragPhase` | Where in the gesture this step is; see below    |
| `dx`, `dy` | `f64`       | Logical pixels moved since the gesture began    |
| `scale`    | `f64`       | A pinch's scale, `1` at the start               |
| `rotation` | `f64`       | A pinch's rotation in degrees                   |
| `fingers`  | `i64`       | How many fingers, the count the binding claimed |

The `phase` values, in the order they arrive:

- `Start`: Gnoblin recognised the gesture and took the fingers from the app.
- `Update`: the fingers moved.
- `End`: the fingers lifted.
- `Cancel`, instead of `End`: Gnoblin ended the gesture because the session locked or the claim ended.

A swipe or pinch that no plugin claims stays with the app. While the session is locked, Gnoblin recognises no gesture.

### Minimise and restore

Each of these methods asks the compositor to enter its state with `true` and to leave it with `false`:

- `set_maximised(bool)`; `maximised()` reads the state.
- `set_minimised(bool)`; `minimised()` reads the state.
- `set_fullscreen(bool)`; `fullscreen()` reads the state.

This binds Super+Down to restore a maximised window first and minimise it on the second press:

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
use gnoblin::stdlib::{
    FloatingLayout, MoveBinding, MoveBindingOptions, ResizeBinding, ResizeBindingOptions, Workspace, WorkspaceOptions,
    Workspaces,
};
use gnoblin::stdlib::prelude::*;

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

A window dropped on an edge of the work area snaps there while the `edge-tiling` setting in the `window-state` block of
`config.kdl` is `true`, its default; see [Snap to a screen edge](/guides/window-management#snap-to-a-screen-edge).

| Binding         | Option        | Type         | Accepted values                                                           | Default                                                                     | Effect                                                        |
| --------------- | ------------- | ------------ | ------------------------------------------------------------------------- | --------------------------------------------------------------------------- | ------------------------------------------------------------- |
| Both            | `trigger`     | `String`     | A pointer trigger ending in `Drag`                                        | `"Super+MouseLeft+Drag"` for a move, `"Super+MouseRight+Drag"` for a resize | The drag that starts the binding                              |
| Both            | `priority`    | `f64`        | Any number                                                                | `0`                                                                         | Among bindings of one trigger, the higher priority goes first |
| `MoveBinding`   | `snap`        | `bool`       | `true`, `false`                                                           | `true`                                                                      | `false` turns edge tiling off for that binding                |
| `MoveBinding`   | `snap_margin` | `f64`        | Pixels from the edge                                                      | `4`                                                                         | How close to an edge a drop snaps                             |
| `ResizeBinding` | `grip`        | `ResizeGrip` | `Quadrant`, `Nearest`, `TopLeft`, `TopRight`, `BottomLeft`, `BottomRight` | `Quadrant`                                                                  | What a press holds                                            |

`None` for an option takes its default. `install()` refuses a second binding with the same trigger and priority as one
already installed. A binding that declines a drag leaves it to the next binding of that trigger.

The `ResizeGrip` values: `Quadrant` holds the corner of the quarter of the window you pressed in, `Nearest` the nearest
edge, and the four corner names always that corner.

A move drag on a maximised window restores the window to the size it had before, under the pointer, and then moves it. A
resize drag keeps the edges you are not dragging in place, also when the application rounds its size, as a terminal does.

Both classes are in the reference: [MoveBinding](/reference/std/move-binding) and [ResizeBinding](/reference/std/resize-binding).

For touchpad swipes and pinches that run a command, see [Touchpad gestures](/guides/touchpad-gestures).

## Next: workspaces

[Workspaces](/guides/workspaces) sets up and switches workspaces.
