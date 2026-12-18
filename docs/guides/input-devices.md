# Input devices

Input settings live in [config.kdl](/guides/configuration-files). Saving the file applies them at once to every device of
a kind, when you plug a device in, and after every reload. A [nested session](/starting-gnoblin#in-a-window) leaves its
host's devices alone and applies none of them.

| Section             | Sets up                                                 | Read more                                 |
| ------------------- | ------------------------------------------------------- | ----------------------------------------- |
| `input`             | Mice, touchpads, trackballs, pointing sticks, keyboards | [Mouse](#mouse) and the sections after it |
| `input-sources`     | Keyboard layouts                                        | [Layouts](#keyboard-layouts)              |
| `touchpad-gestures` | Touchpad swipes and pinches that run a command          | [Gestures](/guides/touchpad-gestures) |
| `input-devices`     | Settings for one named device                           | [One device](#settings-for-one-device)    |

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
word `"inherit"`, which does the same as leaving the setting out. Deleting a setting from the file later does not reset
it: the device keeps the value it has until you write another.

## Mouse

| Setting                  | Accepted values                     | Default   | Meaning                                          |
| ------------------------ | ----------------------------------- | --------- | ------------------------------------------------ |
| `speed`                  | A number from `-1` (slowest) to `1` | `0`       | Pointer speed                                    |
| `accel-profile`          | `default`, `flat`, `adaptive`       | `default` | How pointer travel follows hand speed; see below |
| `left-handed`            | `true`, `false`                     | `false`   | Swaps the primary buttons                        |
| `natural-scroll`         | `true`, `false`                     | `false`   | Reverses the scroll direction                    |
| `middle-click-emulation` | `true`, `false`                     | `false`   | Both buttons together make a middle click        |

The `accel-profile` values:

| Value      | Effect                                                   |
| ---------- | -------------------------------------------------------- |
| `default`  | The device's own profile                                 |
| `flat`     | The pointer moves the same distance at every speed       |
| `adaptive` | The pointer moves further when you move the mouse faster |

## Touchpad

Each setting defaults to the touchpad's own value.

| Setting                        | Accepted values                                     | Meaning                                                           |
| ------------------------------ | --------------------------------------------------- | ----------------------------------------------------------------- |
| `speed`                        | A number from `-1` to `1`                           | Pointer speed                                                     |
| `scroll-speed`                 | A number from `0` to `2`                            | Scroll speed                                                      |
| `accel-profile`                | `default`, `flat`, `adaptive`                       | As for the mouse                                                  |
| `left-handed`                  | `right`, `left`, `follow-mouse`                     | The hand the touchpad is set for; `follow-mouse` copies the mouse |
| `natural-scroll`               | `true`, `false`                                     | Reverses the scroll direction                                     |
| `middle-click-emulation`       | `true`, `false`                                     | Both buttons together make a middle click                         |
| `tap-to-click`                 | `true`, `false`                                     | A tap is a click                                                  |
| `tap-button-map`               | `default`, `left-right-middle`, `left-middle-right` | What a tap with one, two and three fingers is                     |
| `tap-and-drag`                 | `true`, `false`                                     | Tap, then touch again and move, to drag                           |
| `tap-and-drag-lock`            | `true`, `false`                                     | The drag goes on after you lift, until the next tap               |
| `disable-while-typing`         | `true`, `false`                                     | Ignores the touchpad for a moment after each key press            |
| `edge-scrolling-enabled`       | `true`, `false`                                     | Scroll along the edge of the pad                                  |
| `two-finger-scrolling-enabled` | `true`, `false`                                     | Scroll with two fingers                                           |
| `click-method`                 | `default`, `areas`, `fingers`                       | How a press of the whole pad picks a button                       |

The values that pick a button:

| Setting          | Value               | Effect                                                          |
| ---------------- | ------------------- | --------------------------------------------------------------- |
| `tap-button-map` | `left-right-middle` | A two-finger tap is a right click                               |
| `tap-button-map` | `left-middle-right` | A two-finger tap is a middle click                              |
| `click-method`   | `areas`             | Where you press picks the button; bottom right is a right click |
| `click-method`   | `fingers`           | How many fingers are down picks it; two is a right click        |

## Trackball and pointing stick

Each setting defaults to the device's own value.

| Device           | Setting                              | Accepted values                     | Meaning                                                                        |
| ---------------- | ------------------------------------ | ----------------------------------- | ------------------------------------------------------------------------------ |
| `trackball`      | `accel-profile`                      | `default`, `flat`, `adaptive`       | As for the mouse                                                               |
| `trackball`      | `middle-click-emulation`             | `true`, `false`                     | Both buttons together make a middle click                                      |
| `trackball`      | `scroll-wheel-emulation-button`      | A button number from `0` to `24`    | Moving the ball scrolls while that button is held                              |
| `trackball`      | `scroll-wheel-emulation-button-lock` | `true`, `false`                     | One click of that button turns scrolling on, the next off                      |
| `pointing-stick` | `speed`                              | A number from `-1` to `1`           | Pointer speed                                                                  |
| `pointing-stick` | `accel-profile`                      | `default`, `flat`, `adaptive`       | As for the mouse                                                               |
| `pointing-stick` | `scroll-method`                      | `default`, `none`, `on-button-down` | `on-button-down` scrolls while the middle button is held; `none` never scrolls |

Find a button number with `libinput debug-events` while you press the button. This scrolls with the ball while button 8
is held, and scrolls the pointing stick while the middle button is held:

```kdl
input {
    trackball {
        // Hold the side button to scroll with the ball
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

| Setting                  | Accepted values              | Default          | Meaning                                           |
| ------------------------ | ---------------------------- | ---------------- | ------------------------------------------------- |
| `repeat`                 | `true`, `false`              | `true`           | Repeat a held key                                 |
| `delay`                  | `1` to `10000` milliseconds  | `200`            | How long a held key waits before it repeats       |
| `repeat-interval`        | `1` to `10000` milliseconds  | `40`             | Time between repeats; `25` is 40 repeats a second |
| `xkb-options`            | A list of XKB option strings | the layout's own | Replaces the active option list                   |
| `remember-numlock-state` | `true`, `false`              | the system's     | Keeps Num Lock from one login to the next         |
| `numlock-state`          | `true`, `false`              | the system's     | Turns Num Lock on or off                          |

Each `xkb-options` string is an XKB option such as `caps:escape` (Caps Lock is another Escape) or `compose:ralt` (the right
Alt is the Compose key). `man 7 xkeyboard-config` lists them all.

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

Each feature is a block with an `enabled` setting, off by default, and the settings below:

| Block         | Setting                | Accepted values                | Meaning                                                   |
| ------------- | ---------------------- | ------------------------------ | --------------------------------------------------------- |
| `sticky-keys` | `enabled`              | `true`, `false`                | A modifier applies to the next key, so no chord is held   |
| `sticky-keys` | `two-key-off`          | `true`, `false`                | Turns Sticky Keys off when two keys are pressed together  |
| `slow-keys`   | `enabled`              | `true`, `false`                | A press counts only after the key is held a while         |
| `bounce-keys` | `enabled`              | `true`, `false`                | A second press of one key that comes too early is ignored |
| `mouse-keys`  | `enabled`              | `true`, `false`                | The number pad moves the pointer                          |
| `sticky-keys` | `beep-on-modifier`     | `true`, `false`                | Beeps when a modifier is pressed                          |
| `slow-keys`   | `delay-ms`             | `0` to `10000` milliseconds    | How long a key is held before the press counts            |
| `slow-keys`   | `beep-on-press`        | `true`, `false`                | Beeps when a key is first pressed                         |
| `slow-keys`   | `beep-on-accept`       | `true`, `false`                | Beeps when a held press is accepted                       |
| `slow-keys`   | `beep-on-reject`       | `true`, `false`                | Beeps when a press is rejected                            |
| `bounce-keys` | `delay-ms`             | `0` to `10000` milliseconds    | The shortest time between two accepted presses of a key   |
| `bounce-keys` | `beep-on-reject`       | `true`, `false`                | Beeps when a repeated press is ignored                    |
| `mouse-keys`  | `max-speed`            | `1` to `10000` pixels a second | The fastest the pointer moves                             |
| `mouse-keys`  | `acceleration-time-ms` | `1` to `10000` milliseconds    | Time from rest to that speed                              |
| `mouse-keys`  | `initial-delay-ms`     | `0` to `10000` milliseconds    | The wait before the pointer moves                         |
| `toggle-keys` | `enabled`              | `true`, `false`                | Beeps when Caps Lock or Num Lock changes                  |

Two settings sit beside the blocks, in `accessibility`:

| Setting                        | Accepted values | Meaning                                              |
| ------------------------------ | --------------- | ---------------------------------------------------- |
| `shortcuts-enabled`            | `true`, `false` | Lets keyboard shortcuts turn the features on and off |
| `beep-on-feature-state-change` | `true`, `false` | Beeps when a feature turns on or off                 |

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
    device "Example Mouse" {
        speed 0.3
        natural-scroll true
    }
    device "1234:abcd" accel-profile="flat"
}
```

Here the Example Mouse moves faster than the other mice and scrolls the other way. The device with vendor `1234` and
product `abcd` keeps the slower speed and gets the flat curve.

| Entry setting                                                               | Accepted values                                     |
| --------------------------------------------------------------------------- | --------------------------------------------------- |
| `device` (the entry's name)                                                 | The device's whole name, or `vendor:product` in hex |
| `speed`, `scroll-speed`                                                     | As in the mouse and touchpad tables                 |
| `accel-profile`                                                             | `default`, `flat`, `adaptive`                       |
| `natural-scroll`, `left-handed`, `middle-click-emulation`                   | `true` or `false`                                   |
| `tap-to-click`, `tap-and-drag`, `tap-and-drag-lock`, `disable-while-typing` | `true` or `false`                                   |

- Find the whole name with `libinput list-devices`. `/proc/bus/input/devices` lists the vendor and product
  (`Vendor=1234 Product=abcd`).
- An entry takes its settings as a block or as properties on one line.
- A device reads only the settings its kind has, so `tap-to-click` does nothing for a mouse.
- A device you plug in later gets its entry when it arrives.
- Saving the file applies the block at once, and an entry you delete gives the device back the `input` section's settings.
  So does `input-devices false`.
- A mistake is logged with its file and line, and leaves only its own entry out.

## Next: touchpad gestures

[Touchpad gestures](/guides/touchpad-gestures) runs a command when you swipe or pinch.
