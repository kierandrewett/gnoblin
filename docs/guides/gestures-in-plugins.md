# Touchpad gestures in a plugin

A [plugin](/write-a-plugin) binds a touchpad swipe or pinch to a named action or a closure. The example is a whole
`src/lib.rs`; [Write a plugin](/write-a-plugin) shows how to build and load it. To run a command from `config.kdl`
instead, see [Touchpad gestures](/guides/touchpad-gestures).

## Bind a swipe and a pinch

The action runs once when the fingers lift, for the way the gesture went. A cancelled gesture runs nothing, and nothing
runs until the binding is installed:

```rust
use gnoblin::stdlib::{
    PinchActionBinding, PinchActionBindingOptions, PinchWay, SwipeActionBinding, SwipeActionBindingOptions, SwipeWay,
};
use gnoblin::stdlib::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;

    // A four-finger swipe: up maximises, left and right change workspace
    let swipe = SwipeActionBinding::new_with(
        &objects,
        SwipeActionBindingOptions {
            trigger: Some("Swipe4".to_owned()),
            ..SwipeActionBindingOptions::default()
        },
    )?;
    swipe.set_action(SwipeWay::Up, "window.toggle-maximise")?;
    swipe.set_action(SwipeWay::Left, "workspace.next")?;
    swipe.set_action(SwipeWay::Right, "workspace.previous")?;
    swipe.install()?;

    // A three-finger pinch: in minimises, out logs how far the fingers spread
    let pinch = PinchActionBinding::new_with(
        &objects,
        PinchActionBindingOptions {
            trigger: Some("Pinch3".to_owned()),
            ..PinchActionBindingOptions::default()
        },
    )?;
    pinch.set_action(PinchWay::In, "window.minimise")?;
    pinch.set_function(PinchWay::Out, |_, event| {
        println!("{}", event.scale);
        Ok(())
    })?;
    // Nothing runs until the binding is installed
    pinch.install()?;
    Ok(())
}
```

## Choose the trigger and threshold

Every field of the options is optional. A binding's options are fixed once it is installed.

`SwipeActionBindingOptions`:

| Field       | Accepted values                                             | Default  | Effect                                              |
| ----------- | ----------------------------------------------------------- | -------- | --------------------------------------------------- |
| `trigger`   | `Swipe` or `Pinch` and `2` to `5` fingers, such as `Swipe4` | `Swipe3` | The gesture that starts the binding                 |
| `threshold` | A number of touchpad units                                  | `48`     | The shortest swipe that counts                      |
| `priority`  | Any number                                                  | `0`      | Of two bindings of one trigger, the higher is first |

`PinchActionBindingOptions`:

| Field       | Accepted values                                             | Default  | Effect                                              |
| ----------- | ----------------------------------------------------------- | -------- | --------------------------------------------------- |
| `trigger`   | `Swipe` or `Pinch` and `2` to `5` fingers, such as `Pinch3` | `Pinch2` | The gesture that starts the binding                 |
| `threshold` | A number; the pinch size's distance from `1`                | `0.12`   | The smallest pinch that counts                      |
| `priority`  | Any number                                                  | `0`      | Of two bindings of one trigger, the higher is first |

Two bindings of one trigger and one priority are refused when the second is installed. A binding that declines leaves
the gesture to the next one.

## Give each way an action

| Call                         | Accepts                                         | Effect                   |
| ---------------------------- | ----------------------------------------------- | ------------------------ |
| `set_action(way, name)`      | A way and a named action                        | The way runs that action |
| `set_function(way, closure)` | A way and a closure that takes a `GestureEvent` | The way runs the closure |
| `clear(way)`                 | A way                                           | The way runs nothing     |
| `install()`                  | Nothing                                         | Starts the binding       |

A `SwipeWay` is `Up`, `Down`, `Left` or `Right`. A `PinchWay` is `In` or `Out`.

The named actions:

| Name                     | Effect                                               |
| ------------------------ | ---------------------------------------------------- |
| `workspace.next`         | Shows the next workspace                             |
| `workspace.previous`     | Shows the previous workspace                         |
| `window.close`           | Closes the focused window                            |
| `window.minimise`        | Minimises the focused window; also `window.minimize` |
| `window.toggle-maximise` | Maximises the focused window, or restores it         |

`action_names` on `Gestures` lists the actions, and `run(name)` runs one at once.

The `GestureEvent` a closure receives:

| Field      | Value                                                     |
| ---------- | --------------------------------------------------------- |
| `trigger`  | The trigger that matched, such as `Swipe3`                |
| `fingers`  | How many fingers touch the pad                            |
| `dx`, `dy` | How far the fingers moved since the start, touchpad units |
| `scale`    | A pinch's size compared with its start; `1` for a swipe   |
| `rotation` | The turn of the fingers since the start, in radians       |
| `progress` | How far the gesture has gone for the trigger, `0` to `1`  |

## Slide between workspaces

A [WorkspaceSlideBinding](/reference/std/workspace-slide-binding) moves the workspaces with the fingers and finishes the
slide when they lift past `commit`. Its options, all optional:

| Field      | Accepted values                           | Default  | Effect                                                      |
| ---------- | ----------------------------------------- | -------- | ----------------------------------------------------------- |
| `trigger`  | `Swipe` or `Pinch` and `2` to `5` fingers | `Swipe3` | The gesture that starts the slide                           |
| `travel`   | A number of touchpad units                | `400`    | How far the fingers move for one whole workspace            |
| `commit`   | `0` to `1`                                | `0.25`   | The share of `travel` past which lifting finishes the slide |
| `duration` | Milliseconds                              | `250`    | How long a whole slide takes; a part slide takes the rest   |
| `priority` | Any number                                | `0`      | Of two bindings of one trigger, the higher is first         |

To follow a gesture yourself as it runs, bind an object with `on_begin` (required), `on_update`, `on_end` and
`on_cancel` through `bind_gesture`. See [GestureBinding](/reference/core/types/input#gesture_binding).
