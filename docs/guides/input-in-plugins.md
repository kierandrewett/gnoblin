# Input devices in a plugin

A [plugin](/write-a-plugin) sets the same device settings in code, binds gestures to actions and binds keys to one
device. Each example on this page is a whole `src/lib.rs`; [Write a plugin](/write-a-plugin) shows how to build and load
it. For the settings in `config.kdl`, see [Input devices](/guides/input-devices).

## Set a kind of device

The compositor keeps one value for each kind of device, so a handle made with `new_with` sets every device of its kind,
and a device you plug in later reads the same value:

```rust
use gnoblin::Gnoblin;
use gnoblin::{
    AccelerationProfile, Keyboard, KeyboardOptions, Mouse, MouseOptions, Touchpad, TouchpadOptions,
};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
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

Every field is an `Option`. A field left as `None` is not set, so the device keeps the system's value. A value outside
the range is refused with an error that names the device and the field.

| Type              | Field            | Accepted values                 | Default | Effect                                                    |
| ----------------- | ---------------- | ------------------------------- | ------- | --------------------------------------------------------- |
| `KeyboardOptions` | `repeat_rate`    | `0.1` to `1000` keys a second   | `None`  | Repeats a second; `config.kdl` holds the interval         |
| `KeyboardOptions` | `repeat_delay`   | Whole number, `1` to `10000` ms | `None`  | Wait before a held key repeats, as `input.keyboard.delay` |
| `MouseOptions`    | `sensitivity`    | `-1` (slowest) to `1`           | `None`  | Pointer speed, as `input.mouse.speed`                     |
| `MouseOptions`    | `acceleration`   | An `AccelerationProfile`        | `None`  | The curve, as `input.mouse.accel-profile`                 |
| `MouseOptions`    | `natural_scroll` | `true`, `false`                 | `None`  | `true` reverses scrolling                                 |
| `TouchpadOptions` | `sensitivity`    | `-1` (slowest) to `1`           | `None`  | Pointer speed, as `input.touchpad.speed`                  |
| `TouchpadOptions` | `acceleration`   | An `AccelerationProfile`        | `None`  | The curve, as `input.touchpad.accel-profile`              |
| `TouchpadOptions` | `natural_scroll` | `true`, `false`                 | `None`  | `true` reverses scrolling                                 |
| `TouchpadOptions` | `tap_to_click`   | `true`, `false`                 | `None`  | `true` makes a tap a click                                |

Every options type also has these fields:

| Field          | Accepted values                    | Default | Effect                                            |
| -------------- | ---------------------------------- | ------- | ------------------------------------------------- |
| `binding_only` | `true`, `false`                    | `None`  | `true` keeps the device's keys from every client  |
| `enabled`      | `true`; `false` is refused         | `None`  | A device is always on, so `true` changes nothing  |
| `context`      | An `InputContext` of the same seat | `None`  | Moves the device and its bindings to that context |

The values of `AccelerationProfile`:

| Value      | Effect                                                 |
| ---------- | ------------------------------------------------------ |
| `Default`  | The compositor's own curve                             |
| `Flat`     | No curve: the pointer moves by what the device reports |
| `Adaptive` | A curve that follows the speed of the hand             |

`reset(name)` takes a setting back to the system's value, with the name in snake case, such as `"tap_to_click"`. The
reference lists each device: [Keyboard](/reference/core/keyboard), [Mouse](/reference/core/mouse),
[Touchpad](/reference/core/touchpad) and [Device](/reference/core/device).

## Gestures with actions

A plugin can bind a swipe or a pinch to a named action or a closure. The action runs once when the fingers lift, for the
direction the gesture went, and a cancelled gesture runs nothing:

```rust
use gnoblin::std::{
    PinchActionBinding, PinchActionBindingOptions, PinchWay, SwipeActionBinding, SwipeActionBindingOptions, SwipeWay,
};
use gnoblin::std::prelude::*;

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

The options of `SwipeActionBindingOptions` and `PinchActionBindingOptions`, all optional:

| Option      | Accepted values                                       | Default             | Effect                                       |
| ----------- | ----------------------------------------------------- | ------------------- | -------------------------------------------- |
| `trigger`   | `Swipe` or `Pinch`, then `2` to `5` fingers: `Swipe4` | `Swipe3` / `Pinch2` | The gesture that starts the binding          |
| `threshold` | Swipe: touchpad units. Pinch: change of spread from 1 | `48` / `0.12`       | How far the gesture must go before it counts |
| `priority`  | Any number; the higher is asked first                 | `0`                 | The order among bindings of one trigger      |

The calls of a binding:

| Call                         | Accepts                                        | Effect                                                                               |
| ---------------------------- | ---------------------------------------------- | ------------------------------------------------------------------------------------ |
| `set_action(way, name)`      | A `SwipeWay` or `PinchWay`, and a named action | Gives a way a named action                                                           |
| `set_function(way, closure)` | A `SwipeWay` or `PinchWay`, and a closure      | Gives a way a closure; the event carries `dx`, `dy`, `scale`, `rotation`, `progress` |
| `clear(way)`                 | A `SwipeWay` or `PinchWay`                     | Takes the way away                                                                   |
| `install()`                  | Nothing                                        | Starts the binding                                                                   |

The ways and the named actions:

| Kind          | Values                                                                                              |
| ------------- | --------------------------------------------------------------------------------------------------- |
| `SwipeWay`    | `Up`, `Down`, `Left`, `Right`                                                                       |
| `PinchWay`    | `In`, `Out`                                                                                         |
| Named actions | `workspace.next`, `workspace.previous`, `window.close`, `window.minimise`, `window.toggle-maximise` |

`action_names` on `Gestures` lists the actions, and `run(name)` runs one now.

The three-finger slide between workspaces is a [WorkspaceSlideBinding](/reference/std/workspace-slide-binding). It follows
the fingers and commits when they lift past `commit`:

| Option     | Accepted values                             | Default  | Effect                                                      |
| ---------- | ------------------------------------------- | -------- | ----------------------------------------------------------- |
| `trigger`  | `Swipe` or `Pinch`, then `2` to `5` fingers | `Swipe3` | The gesture that starts the slide                           |
| `travel`   | Touchpad units                              | `400`    | How far the fingers move for a slide of one whole workspace |
| `commit`   | `0` to `1`                                  | `0.25`   | The share of `travel` past which lifting finishes the slide |
| `duration` | Milliseconds                                | `250`    | How long a whole slide takes                                |
| `priority` | Any number; the higher is asked first       | `0`      | The order among bindings of one trigger                     |

To follow a gesture as it runs, bind an object with `on_begin` (required), `on_update`, `on_end` and `on_cancel` through
`bind_gesture`. See [GestureBinding](/reference/core/types/input#gesture_binding).

## Bind keys to one device

A device's `bind_with` with `only: Some(true)` makes that device binding-only: its keys reach no client and fire only the
bindings made for it or for every device. That suits a macro pad. This plugin runs a terminal when F13 on the pad is
pressed, and no application sees the pad's keys:

```rust
use gnoblin::{BindingOptions, Gnoblin};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let options = BindingOptions {
        only: Some(true),
        ..BindingOptions::default()
    };
    for device in g.input()?.devices()? {
        // A device name from `libinput list-devices`
        if device.name()? == "Example Macro Pad" {
            device.bind_with(
                "F13",
                Some(|g: &Gnoblin, _event| {
                    g.spawn(["foot"])?;
                    // true: the press is handled
                    Ok(true)
                }),
                Some(&options),
            )?;
        }
    }
    Ok(())
}
```

The fields of `BindingOptions`, all optional:

| Field       | Accepted values                 | Default                   | Effect                                                     |
| ----------- | ------------------------------- | ------------------------- | ---------------------------------------------------------- |
| `only`      | `true`; `false` is refused      | Left out                  | Makes the device binding-only before the binding           |
| `id`        | Text, unique among the bindings | `bind-N:` and the trigger | Names the binding                                          |
| `priority`  | Any number                      | `0`                       | Of two bindings of one trigger, the higher runs first      |
| `enabled`   | `true` or `false`               | `true`                    | `false` keeps the binding but never matches it             |
| `threshold` | Logical pixels                  | `4`                       | For a drag only: how far the pointer goes before it starts |

An action that returns `Ok(false)` declines the press.

To claim or release a device without a binding:

- `make_binding_only(name)` on `g.input()?` claims every device with that name, even before it is plugged in.
- `release_binding_only(name)` gives that claim up.
- Setting a device's `binding_only` to `false` gives up the claim on that device.

## Settings for one device in a plugin

`set_device_settings(device, &settings)` on the input manager gives the devices `device` names their own settings, as an
entry of the `input-devices` block does. This slows one mouse and turns its natural scrolling on:

```rust
use gnoblin::{DeviceSettings, Gnoblin};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    // A device name from `libinput list-devices`, or `vendor:product` in hex
    g.input()?.set_device_settings(
        "1234:abcd",
        &DeviceSettings {
            speed: Some(-0.4),
            natural_scroll: Some(true),
            ..DeviceSettings::default()
        },
    )?;
    Ok(())
}
```

Every field of `DeviceSettings` is optional. `None` keeps the setting of the device's kind. A device reads only the
fields its kind has:

| Field                    | Accepted values          | Default | Read by                         | Effect                                     |
| ------------------------ | ------------------------ | ------- | ------------------------------- | ------------------------------------------ |
| `speed`                  | `-1` (slowest) to `1`    | `None`  | Mouse, pointing stick, touchpad | Pointer speed                              |
| `acceleration`           | An `AccelerationProfile` | `None`  | Every pointer                   | The acceleration curve                     |
| `natural_scroll`         | `true`, `false`          | `None`  | Mouse, touchpad                 | `true` reverses scrolling                  |
| `left_handed`            | `true`, `false`          | `None`  | Mouse, touchpad                 | `true` swaps the primary buttons           |
| `middle_click_emulation` | `true`, `false`          | `None`  | Mouse, trackball, touchpad      | Both buttons together make a middle click  |
| `scroll_speed`           | `0` to `2`               | `None`  | Touchpad                        | What scrolling is multiplied by            |
| `tap_to_click`           | `true`, `false`          | `None`  | Touchpad                        | A tap is a click                           |
| `tap_and_drag`           | `true`, `false`          | `None`  | Touchpad                        | Tap, then touch and move, to drag          |
| `tap_and_drag_lock`      | `true`, `false`          | `None`  | Touchpad                        | The drag goes on until the next tap        |
| `disable_while_typing`   | `true`, `false`          | `None`  | Touchpad                        | The touchpad ignores the hand while typing |

`clear_device_settings(device)` takes the settings back. When the plugin is unloaded or reloaded, the core takes back
every entry it set, and the devices go back to the settings of their kind. The full type is
[DeviceSettings](/reference/core/types/input#device_settings).
