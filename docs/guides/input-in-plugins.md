# Input devices in a plugin

A [plugin](/write-a-plugin) sets the same device settings in code, binds gestures to actions and binds keys to one device. For the settings in `config.kdl`, see [Input devices](/guides/input-devices).

## Set a kind of device

A [plugin](/write-a-plugin) can set the same kinds of settings in code. The compositor
keeps one value for each kind of device, so a handle made with `new_with` sets every device of its kind, and a device you
plug in later reads the same value:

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

Each option is `Option<T>`: `None` leaves the setting to the system, and a value outside its range is refused with an
error that names the device and the property.

| Option                         | Accepted values                    | Default | Same as `config.kdl`                            |
| ------------------------------ | ---------------------------------- | ------- | ----------------------------------------------- |
| `KeyboardOptions.repeat_rate`  | `0.1` to `1000` keys a second      | `None`  | The inverse of `input.keyboard.repeat-interval` |
| `KeyboardOptions.repeat_delay` | Whole milliseconds, `1` to `10000` | `None`  | `input.keyboard.delay`                          |
| `MouseOptions.sensitivity`     | `-1` to `1`                        | `None`  | `input.mouse.speed`                             |
| `MouseOptions.acceleration`    | An `AccelerationProfile`           | `None`  | `input.mouse.accel-profile`                     |
| `MouseOptions.natural_scroll`  | `true` or `false`                  | `None`  | `input.mouse.natural-scroll`                    |
| `TouchpadOptions.sensitivity`  | `-1` to `1`                        | `None`  | `input.touchpad.speed`                          |
| `TouchpadOptions.tap_to_click` | `true` or `false`                  | `None`  | `input.touchpad.tap-to-click`                   |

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

| Call or type                 | Effect                                                                                  |
| ---------------------------- | --------------------------------------------------------------------------------------- |
| `set_action(way, name)`      | Gives a way a named action                                                              |
| `set_function(way, closure)` | Gives a way a closure; the event carries `dx`, `dy`, `scale`, `rotation` and `progress` |
| `clear(way)`                 | Takes the way away                                                                      |
| `SwipeWay`                   | `Up`, `Down`, `Left`, `Right`                                                           |
| `PinchWay`                   | `In`, `Out`                                                                             |
| `trigger`                    | The gesture that starts the binding; `Swipe4` and `Pinch3` above                        |
| `threshold`                  | Swipe: touchpad units, default `48`. Pinch: spread change, default `0.12`               |
| `priority`                   | Higher is asked first among bindings of one trigger; default `0`                        |

The named actions are `workspace.next`, `workspace.previous`, `window.close`, `window.minimise` and
`window.toggle-maximise`. `action_names` on `Gestures` lists them, and `run(name)` runs one now.

The three-finger slide between workspaces is a [WorkspaceSlideBinding](/reference/std/workspace-slide-binding) on `Swipe3`
(`trigger`, `travel`, `commit` and `duration`). It follows the fingers and commits when they lift past `commit`, a fraction
from 0 to 1 that defaults to 0.25.

To follow a gesture as it runs, bind an object with `on_begin` (required), `on_update`, `on_end` and `on_cancel` through
`bind_gesture`. See [GestureBinding](/reference/core/types/input#gesture_binding).

## Bind keys to one device

A binding made with a device's `bind` and its `only` option makes the device binding-only: its keys reach no client and
fire only the bindings made for it or for every device. That suits a macro pad. Setting `binding_only` to `false` gives the
claim up. The [Keyboard](/reference/core/keyboard) page has an example.

## Settings for one device in a plugin

`g.input()?.set_device_settings(device, &settings)` gives the devices `device` names their own settings, as an entry of the
`input-devices` block does:

- `device` is a name or `vendor:product`.
- `settings` is a [DeviceSettings](/reference/core/types/input#device_settings) that leaves out what it does not change.

`clear_device_settings(device)` takes the settings back. When the plugin is unloaded or reloaded, the core takes back
every entry it set, and the devices go back to the settings of their kind.
