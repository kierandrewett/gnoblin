# Input devices

The `input` section of [config.kdl](/guides/configuration-files) sets up mice, touchpads, trackballs, pointing sticks and
keyboards, and `input-sources` lists your keyboard layouts. Saving the file applies both at once. Touchpad swipes and
pinches that run a command are the block of the bundled `touchpad-gestures` plugin.

The hardware backend gives the settings to every device of a kind when the session starts, when you plug one in and after
every reload. A [nested session](/starting-gnoblin#in-a-window) leaves its host's devices alone and applies none of them.

## Set up a mouse, touchpad and keyboard

This slows the mouse a little, turns on tap to click and natural scrolling, and repeats a held key 40 times a second after
250 ms:

```kdl
// ~/.config/gnoblin/config.kdl
input {
    mouse {
        speed -0.2
        accel-profile "flat"
    }
    touchpad {
        tap-to-click true
        natural-scroll true
        disable-while-typing true
    }
    keyboard {
        delay 250
        repeat-interval 25
        xkb-options "caps:escape" "compose:ralt"
    }
}
```

A setting you leave out keeps the device's own value, or the stock value the tables below give. Most settings also take the
word `"inherit"`, which does the same as leaving the setting out.

## Mouse

| Setting                  | Accepted values                     | Default   |
| ------------------------ | ----------------------------------- | --------- |
| `speed`                  | A number from `-1` (slowest) to `1` | `0`       |
| `accel-profile`          | `default`, `flat`, `adaptive`       | `default` |
| `left-handed`            | `true`, `false`                     | `false`   |
| `natural-scroll`         | `true`, `false`                     | `false`   |
| `middle-click-emulation` | `true`, `false`                     | `false`   |

- `accel-profile`: `default` is the device's own profile, `flat` moves the pointer the same distance at every speed, and
  `adaptive` moves it further when you move the mouse faster.
- `left-handed` swaps the primary buttons, and `natural-scroll` reverses the scroll direction.
- `middle-click-emulation` makes pressing both buttons together a middle click.

## Touchpad

Each setting defaults to the touchpad's own value.

| Setting                        | Accepted values                                     |
| ------------------------------ | --------------------------------------------------- |
| `speed`                        | A number from `-1` to `1`                           |
| `scroll-speed`                 | A number from `0` to `2`                            |
| `accel-profile`                | `default`, `flat`, `adaptive`                       |
| `left-handed`                  | `right`, `left`, `follow-mouse`                     |
| `natural-scroll`               | `true`, `false`                                     |
| `middle-click-emulation`       | `true`, `false`                                     |
| `tap-to-click`                 | `true`, `false`                                     |
| `tap-button-map`               | `default`, `left-right-middle`, `left-middle-right` |
| `tap-and-drag`                 | `true`, `false`                                     |
| `tap-and-drag-lock`            | `true`, `false`                                     |
| `disable-while-typing`         | `true`, `false`                                     |
| `edge-scrolling-enabled`       | `true`, `false`                                     |
| `two-finger-scrolling-enabled` | `true`, `false`                                     |
| `click-method`                 | `default`, `none`, `areas`, `fingers`               |

- `left-handed`: `right` and `left` set the hand, and `follow-mouse` takes the mouse's `left-handed` setting.
- `tap-button-map` says what a tap with one, two and three fingers is: `left-right-middle` makes a two-finger tap a right
  click, and `left-middle-right` makes it a middle click.
- `tap-and-drag` lets you tap, then touch again and move, to drag. With `tap-and-drag-lock`, the drag goes on after you lift
  until the next tap.
- `disable-while-typing` ignores the touchpad for a moment after each key press.
- `click-method` says how a press of the whole pad picks a button: `areas` by where you press (the bottom right is a right
  click), `fingers` by how many fingers are down (two is a right click), and `none` gives only the left button.

## Trackball and pointing stick

Each setting defaults to the device's own value.

| Device           | Setting                              | Accepted values                     |
| ---------------- | ------------------------------------ | ----------------------------------- |
| `trackball`      | `accel-profile`                      | `default`, `flat`, `adaptive`       |
| `trackball`      | `middle-click-emulation`             | `true`, `false`                     |
| `trackball`      | `scroll-wheel-emulation-button`      | A button number from `0` to `24`    |
| `trackball`      | `scroll-wheel-emulation-button-lock` | `true`, `false`                     |
| `pointing-stick` | `speed`                              | A number from `-1` to `1`           |
| `pointing-stick` | `accel-profile`                      | `default`, `flat`, `adaptive`       |
| `pointing-stick` | `scroll-method`                      | `default`, `none`, `on-button-down` |

- `scroll-wheel-emulation-button` makes moving the ball scroll while that button is held. With
  `scroll-wheel-emulation-button-lock`, one click of the button turns scrolling on and the next turns it off.
- `scroll-method`: `on-button-down` scrolls while the middle button is held, and `none` never scrolls.

```kdl
input {
    trackball {
        scroll-wheel-emulation-button 8
        scroll-wheel-emulation-button-lock true
    }
    pointing-stick {
        speed 0.3
        scroll-method "on-button-down"
    }
}
```

## Keyboard

| Setting                  | Accepted values              | Default          |
| ------------------------ | ---------------------------- | ---------------- |
| `repeat`                 | `true`, `false`              | `true`           |
| `delay`                  | `1` to `10000` milliseconds  | `200`            |
| `repeat-interval`        | `1` to `10000` milliseconds  | `40`             |
| `xkb-options`            | A list of XKB option strings | the layout's own |
| `remember-numlock-state` | `true`, `false`              | the system's     |
| `numlock-state`          | `true`, `false`              | the system's     |

- `delay` is how long a held key waits before it repeats, and `repeat-interval` the time between repeats: `25` is 40
  repeats a second.
- `xkb-options` replaces the active option list. Each string is an XKB option such as `caps:escape` (Caps Lock is another
  Escape) or `compose:ralt` (the right Alt is the Compose key). `man 7 xkeyboard-config` lists them all.
- `numlock-state` turns Num Lock on or off, and `remember-numlock-state` keeps it from one login to the next.

Deleting a keyboard setting from the file does not reset it: the keyboard keeps the value it has until you write another.

### Keyboard accessibility

`accessibility` inside `keyboard` holds the keyboard accessibility features. Each is off until you turn it on:

```kdl
input {
    keyboard {
        accessibility {
            shortcuts-enabled true
            sticky-keys {
                enabled true
                two-key-off true
            }
            slow-keys {
                enabled true
                delay-ms 300
            }
            bounce-keys {
                enabled true
                delay-ms 300
            }
        }
    }
}
```

| Feature       | What it does                                                        | Its settings                                                               |
| ------------- | ------------------------------------------------------------------- | -------------------------------------------------------------------------- |
| `sticky-keys` | A modifier applies to the next key, so no chord is held             | `enabled`, `two-key-off`, `beep-on-modifier`                               |
| `slow-keys`   | A press counts only after the key is held a while                   | `enabled`, `delay-ms`, `beep-on-press`, `beep-on-accept`, `beep-on-reject` |
| `bounce-keys` | A second press of one key within `delay-ms` of the first is ignored | `enabled`, `delay-ms`, `beep-on-reject`                                    |
| `mouse-keys`  | The number pad moves the pointer                                    | `enabled`, `max-speed`, `acceleration-time-ms`, `initial-delay-ms`         |
| `toggle-keys` | A beep when Caps Lock or Num Lock changes                           | `enabled`                                                                  |

- `delay-ms` is `0` to `10000` milliseconds: how long a key is held for Slow Keys, or the shortest time between two
  accepted presses for Bounce Keys.
- `two-key-off` turns Sticky Keys off when two keys are pressed together.
- For Mouse Keys, `max-speed` is `1` to `10000` pixels a second, `acceleration-time-ms` the time from rest to that speed
  (`1` to `10000`), and `initial-delay-ms` the wait before the pointer moves (`0` to `10000`).
- The `beep-on-*` settings beep at that moment.
- `shortcuts-enabled` lets keyboard shortcuts turn the features on and off, and `beep-on-feature-state-change` beeps when
  one changes.

## Keyboard layouts

`input-sources` lists the layouts to switch between, in order. The first is used at login:

```kdl
// ~/.config/gnoblin/config.kdl
input-sources {
    source "us" {
        type "xkb"
    }
    source "de" {
        type "xkb"
    }
    source "gb+dvorak" {
        type "xkb"
    }
    per-window false
}
```

| Setting      | Accepted values                                                                 | Default |
| ------------ | ------------------------------------------------------------------------------- | ------- |
| `source`     | A layout id, with `type "xkb"` for an XKB layout or `"ibus"` for an IBus engine | none    |
| `per-window` | `true` remembers the layout of each window, `false` uses one for all            | `false` |

- An XKB layout id is the layout, or the layout and a variant joined by `+`, such as `gb+dvorak`.
  `localectl list-x11-keymap-layouts` and `localectl list-x11-keymap-variants LAYOUT` list them.
- Gnoblin builds the keyboard from the `xkb` sources. An `ibus` source names an input method engine for IBus to run, and
  needs IBus and the engine installed (see [Optional packages](/optional-packages)).
- With no `input-sources` section, or no `xkb` source in it, the keyboard keeps the layout it has.

## Touchpad gestures

The bundled `touchpad-gestures` plugin runs a command when you swipe or pinch on the touchpad. Its block in `config.kdl`
lists the gestures, each with a name of your choosing:

```kdl
// ~/.config/gnoblin/config.kdl
touchpad-gestures {
    // Four fingers up opens the launcher.
    gesture "four-up" {
        gesture "swipe"
        fingers 4
        path {
            point 1 {
                x 0
                y 0
            }
            point 2 {
                x 0
                y -0.6
            }
        }
        command "fuzzel"
    }
    // A three-finger pinch in mutes the sound. A key can also be a property of the gesture's line.
    gesture "pinch-mute" gesture="pinch" fingers=3 direction="in" command="wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle"
}
```

| Setting     | Accepted values                                                   | Default |
| ----------- | ----------------------------------------------------------------- | ------- |
| name        | The key after `gesture`: 1 to 64 letters, digits, `_` or `-`      | none    |
| `gesture`   | `swipe`, `pinch` (required)                                       | none    |
| `fingers`   | `2` to `5` (required)                                             | none    |
| `path`      | A swipe's shape: 2 to 16 points (required for a swipe)            | none    |
| `direction` | A pinch's direction: `in` or `out` (required for a pinch)         | none    |
| `command`   | The program, then each argument as a separate string (required)   | none    |
| `threshold` | How far the fingers move first: see below                         | below   |
| `tolerance` | For a swipe, `0.05` to `0.5`: how closely it must follow the path | `0.22`  |

- A path starts at `x 0` and `y 0`, and each point is from `-1` to `1`: `x` grows to the right and `y` grows downwards, so
  `y -0.6` is up. A path with a bend, such as down then right, matches only a swipe that bends the same way.
- A pinch takes `direction`, and no `path` or `tolerance`. `in` is fingers moving together, and `out` is fingers moving
  apart.
- `threshold` is `16` to `240` for a swipe, how far the fingers move first (`48`), and `0.05` to `0.5` for a pinch, how
  much their spread changes (`0.12`).
- `command` written as a child takes each argument as a separate string. Written as a property
  (`command="wpctl set-mute …"`) it is one string split into words as a shell splits them: quotes keep spaces in one word,
  and no shell runs.
- When the fingers touch, the plugin has the gesture with that kind and finger count, and no app sees it. It runs the
  command when they lift, if the movement matched; a movement that does not match runs nothing.
- Two gestures with the same kind and finger count would compete for one movement: the first is used, and the second is
  left out.
- Gestures run only while the session is unlocked.
- A gesture with a mistake is logged with the file and line, and the others still work. `gnoblinctl config validate` does
  not check the gestures: the plugin checks them when it reads its block. Saving the block reloads the plugin.
- `touchpad-gestures false` turns every gesture off.

Two plugins cannot have one gesture: the first to claim it keeps it, and the log says the other claim was refused. The
bundled `workspace-slide` plugin starts before `touchpad-gestures` and takes the three-finger swipe, so give your own
gestures four fingers, or a pinch.

## Settings for one device

The `input` section sets every device of a kind. To give one mouse or touchpad settings of its own, name it in the block of
the bundled `input-devices` plugin. A setting you give there replaces the `input` section's for that device, and a setting
you leave out keeps the section's:

```kdl
// ~/.config/gnoblin/config.kdl
input {
    mouse {
        speed -0.2
    }
}
input-devices {
    device "Logitech MX Master 3" {
        speed 0.3
        natural-scroll true
    }
    device "046d:4082" accel-profile="flat"
}
```

Here the MX Master moves faster than the other mice and scrolls the other way. The device with vendor `046d` and product
`4082` keeps the slower speed and gets the flat curve.

- `device` takes the device's whole name, as `libinput list-devices` prints it, or its vendor and product in hexadecimal.
  `/proc/bus/input/devices` lists both (`Vendor=046d Product=4082`).
- An entry takes its settings as a block or as properties on one line.
- The settings are `speed`, `accel-profile`, `natural-scroll`, `left-handed` (`true` or `false`),
  `middle-click-emulation`, `scroll-speed`, `tap-to-click`, `tap-and-drag`, `tap-and-drag-lock` and
  `disable-while-typing`. Their values are the ones in the tables above.
- A device reads only the settings its kind has, so `tap-to-click` does nothing for a mouse.
- A device you plug in later gets its entry when it arrives.
- Saving the file applies the block at once, and an entry you delete gives the device back the `input` section's settings.
  So does `input-devices false`.
- A mistake is logged with its file and line, and leaves only its own entry out.

## Devices in a plugin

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

A value outside its range is refused, and the error names the device and the property. A setting left to the system reads as
`None`.

- `reset(name)` takes a setting back to the system's value. It takes the name in snake case, such as `"tap_to_click"`.
- The reference lists each device: [Keyboard](/reference/core/keyboard), [Mouse](/reference/core/mouse),
  [Touchpad](/reference/core/touchpad) and [Device](/reference/core/device).

### Gestures with actions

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

- The named actions are `workspace.next`, `workspace.previous`, `window.close`, `window.minimise` and
  `window.toggle-maximise`. `action_names` on `Gestures` lists them, and `run(name)` runs one now.
- `set_action(way, name)` gives a way a named action, `set_function(way, closure)` gives it a closure, and `clear(way)`
  takes it away. A swipe has the ways `SwipeWay::Up`, `Down`, `Left` and `Right`, and a pinch has `PinchWay::In` and `Out`.
- `threshold` is how far the gesture must go before it counts. The event carries the raw `dx`, `dy`, `scale` and `rotation`
  beside `progress`.
- The three-finger slide between workspaces is a [WorkspaceSlideBinding](/reference/std/workspace-slide-binding) on
  `Swipe3` (`trigger`, `travel`, `commit` and `duration`). The slide follows the fingers and commits when they lift past
  `commit`, a fraction from 0 to 1 that defaults to 0.25.
- To follow a gesture as it runs, bind an object with `on_begin` (required), `on_update`, `on_end` and `on_cancel` through
  `bind_gesture`. See [GestureBinding](/reference/core/types/input#gesture_binding).

### Bind keys to one device

A binding made with a device's `bind` and its `only` option makes the device binding-only: its keys reach no client and
fire only the bindings made for it or for every device. That suits a macro pad. Setting `binding_only` to `false` gives the
claim up. The [Keyboard](/reference/core/keyboard) page has an example.

### Settings for one device in a plugin

`g.input()?.set_device_settings(device, &settings)` gives the devices `device` names their own settings, as an entry of the
`input-devices` block does:

- `device` is a name or `vendor:product`.
- `settings` is a [DeviceSettings](/reference/core/types/input#device_settings) that leaves out what it does not change.

`clear_device_settings(device)` takes the settings back. When the plugin is unloaded or reloaded, the core takes back
every entry it set, and the devices go back to the settings of their kind.

## Next: appearance

[Appearance](/guides/appearance) chooses dark or light, the cursor and the wallpaper.
