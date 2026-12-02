# Input devices

Input settings are properties of the device objects in `gnoblin.input.devices`. A device is a `Keyboard`, a `Mouse`, a `Touchpad`,
a `Touchscreen` or a `Tablet`.

Tell them apart by type (`instanceof` in TypeScript, `isinstance` in Python), set a property, and call `reset(name)` to take a
setting back to the system's value. Put the code in your [shell file](/guides/configuration-files).

## Set up a keyboard, mouse and touchpad

This repeats a held key 40 times a second after 250 ms, slows the mouse a little and turns on tap to click and natural
scrolling:

::: tabs

```typescript
import { gnoblin, Keyboard, Mouse, Touchpad } from "gnoblin";

for (const device of gnoblin.input.devices) {
    if (device instanceof Keyboard) {
        device.repeatRate = 40;
        device.repeatDelay = 250;
    }
    if (device instanceof Mouse) {
        device.sensitivity = 0.5;
        device.acceleration = "flat";
    }
    if (device instanceof Touchpad) {
        device.naturalScroll = true;
        device.tapToClick = true;
    }
}
```

```python
from gnoblin import Gnoblin, Keyboard, Mouse, Touchpad

gnoblin = Gnoblin.get()

for device in gnoblin.input.devices:
    if isinstance(device, Keyboard):
        device.repeat_rate = 40
        device.repeat_delay = 250
    if isinstance(device, Mouse):
        device.sensitivity = 0.5
        device.acceleration = "flat"
    if isinstance(device, Touchpad):
        device.natural_scroll = True
        device.tap_to_click = True
```

```rust
use gnoblin::Gnoblin;
use gnoblin::{
    AccelerationProfile, Keyboard, KeyboardOptions, Mouse, MouseOptions, Touchpad, TouchpadOptions,
};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    let objects = g.objects()?;
    // The compositor keeps one setting for each kind of device, so one handle of a kind sets every device of it.
    let _keyboard = Keyboard::new_with(
        &objects,
        KeyboardOptions {
            repeat_rate: Some(40.0),
            repeat_delay: Some(250),
            ..KeyboardOptions::default()
        },
    )?;
    let _mouse = Mouse::new_with(
        &objects,
        MouseOptions {
            sensitivity: Some(0.5),
            acceleration: Some(AccelerationProfile::Flat),
            ..MouseOptions::default()
        },
    )?;
    let _touchpad = Touchpad::new_with(
        &objects,
        TouchpadOptions {
            natural_scroll: Some(true),
            tap_to_click: Some(true),
            ..TouchpadOptions::default()
        },
    )?;
    Ok(())
}
```

:::

The compositor keeps one value for each kind of device, so a write on one mouse is the setting of every mouse, and a device you
plug in later reads the same value. A setting you leave out keeps the system's value.

A value outside its range is refused, and the error names the device and the property. In Rust a handle made with `new_with` sets
the value for every device of its kind.

The hardware backend gives the settings to every device of the kind when the session starts, when you plug one in and after
every reload. A nested session leaves its host's devices alone.

| Device   | Setting                                        | Accepts                         | Effect                                        |
| -------- | ---------------------------------------------- | ------------------------------- | --------------------------------------------- |
| Keyboard | `repeatRate` / `repeat_rate`                   | A number from 0.1 to 1000       | Key repeats per second.                       |
| Keyboard | `repeatDelay` / `repeat_delay`                 | A whole number from 1 to 10000  | Milliseconds a key is held before it repeats. |
| Mouse    | `sensitivity`                                  | A number from -1 (slowest) to 1 | Pointer speed.                                |
| Mouse    | `acceleration`                                 | `default`, `flat` or `adaptive` | The acceleration curve.                       |
| Mouse    | `naturalScroll` / `natural_scroll`             | `true` or `false`               | Reverses the scroll direction.                |
| Touchpad | `sensitivity`, `acceleration`, `naturalScroll` | As for the mouse                | The same three settings, for touchpads.       |
| Touchpad | `tapToClick` / `tap_to_click`                  | `true` or `false`               | Treats a tap as a click.                      |

Every setting defaults to the system's value. The first name is the TypeScript property and the second the Python and Rust name.

- Rust sets a property with `set_` in front of the name.
- `acceleration` is a string in TypeScript, `AccelerationProfile.FLAT` in Python (a plain string works too) and
  `AccelerationProfile::Flat` in Rust.
- `reset(name)` takes the name in snake case, such as `"tap_to_click"`, and refuses any other name.
- A setting that is left to the system reads as absent: `undefined` in TypeScript, `None` in Python and `Option::None` in
  Rust (`repeat_rate()` returns `Result<Option<f64>>`). Once you write a value it reads that value, and `reset` leaves it to
  the system again.

A `Mouse` stands for every pointer that is not a touchpad: a mouse, a trackball or a pointing stick.

A `Touchscreen` and a `Tablet` have no settings of their own, only `enabled`, `context` and `binding_only`, which every
device has. Keyboard layouts and XKB options, and the other touchpad settings such as disable while typing, are not settings
of the shell API. The reference lists each device: [Keyboard](/reference/core/keyboard), [Mouse](/reference/core/mouse),
[Touchpad](/reference/core/touchpad) and [Device](/reference/core/device).

For a laptop, the loop above covers the devices present when the file loads. Save the file again after plugging one in if the
settings do not reach it.

## Touchpad gestures

A gesture is a swipe or a pinch with a finger count, such as `Swipe3` or `Pinch2In`. It is a binding like a key: see
[Shortcuts](/guides/shortcuts#trigger-syntax). A swipe action runs a named action, or a function, once when the fingers
lift, for the direction the gesture went. A cancelled gesture runs nothing.

::: tabs

```typescript
import { PinchActionBinding, SwipeActionBinding } from "gnoblin/std";

const swipe = new SwipeActionBinding({ trigger: "Swipe4" });
swipe.setAction("up", "window.toggle-maximise");
swipe.setAction("left", "workspace.next");
swipe.setAction("right", "workspace.previous");
swipe.install();

const pinch = new PinchActionBinding({ trigger: "Pinch3" });
pinch.setAction("in", "window.minimise");
pinch.setFunction("out", (event) => console.log(event.scale));
pinch.install();
```

```python
from gnoblin.std import GestureEvent, PinchActionBinding, PinchWay, SwipeActionBinding, SwipeWay

swipe = SwipeActionBinding(trigger="Swipe4")
swipe.set_action(SwipeWay.UP, "window.toggle-maximise")
swipe.set_action(SwipeWay.LEFT, "workspace.next")
swipe.set_action(SwipeWay.RIGHT, "workspace.previous")
swipe.install()


def zoomed(event: GestureEvent) -> None:
    print(event.scale)


pinch = PinchActionBinding(trigger="Pinch3")
pinch.set_action(PinchWay.IN, "window.minimise")
pinch.set_function(PinchWay.OUT, zoomed)
pinch.install()
```

```rust
use gnoblin::std::{
    PinchActionBinding, PinchActionBindingOptions, PinchWay, SwipeActionBinding, SwipeActionBindingOptions, SwipeWay,
};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;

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
    pinch.install()?;
    Ok(())
}
```

:::

- The named actions are `workspace.next`, `workspace.previous`, `window.close`, `window.minimise` and
  `window.toggle-maximise`. `Gestures.get().actionNames` lists them (`action_names` in Python and Rust), and
  `Gestures.get().run(name)` runs one now.
- `setAction(way, name)` gives a way a named action, `setFunction(way, fn)` gives it a function, and `clear(way)` takes it
  away. A swipe has the ways `up`, `down`, `left` and `right`, and a pinch has `in` and `out`. Python and Rust take the
  enums `SwipeWay` and `PinchWay`.
- `threshold` is how far the gesture must go before it counts. The event carries the raw `dx`, `dy`, `scale` and `rotation`
  beside `progress`.
- The stock three-finger slide between workspaces holds `Swipe3`. A gesture bound on `Swipe3` is refused while it does, so
  delete the starter's `Swipe3` line first, or change the slide's trigger with
  [WorkspaceSlideBinding](/reference/std/workspace-slide-binding) (`trigger`, `travel`, `commit` and `duration`). The slide
  follows the fingers and commits when they lift past `commit`, a fraction from 0 to 1 that defaults to 0.25.
- To follow a gesture as it runs, bind an object with `onBegin` (required), `onUpdate`, `onEnd` and `onCancel` through
  `bindGesture` (`bind_gesture` in Python and Rust). See [GestureBinding](/reference/core/types/input#gesture_binding).

## Bind keys to one device

`device.bind(trigger, action, { only: true })` makes the device binding-only: its keys reach no client and fire only the bindings
made for it or for every device. That suits a macro pad. `device.bindingOnly = false` gives the claim up.

An action of `false` claims the trigger and does nothing with it. A function that returns `false` declines and lets the next
binding have the trigger. The [Keyboard](/reference/core/keyboard) page has an example.
