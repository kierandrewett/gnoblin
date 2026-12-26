# Input devices

Input settings live in [config.kdl](/guides/configuration-files). Saving the file applies them at once to every device of
a kind, when you plug a device in, and after every reload. A [nested session](/starting-gnoblin#in-a-window) leaves its
host's devices alone and applies none of them.

| Section             | Sets up                                                 | Read more                                 |
| ------------------- | ------------------------------------------------------- | ----------------------------------------- |
| `input`             | Mice, touchpads, trackballs, pointing sticks, keyboards | [Mouse](#mouse) and the sections after it |
| `input-sources`     | Keyboard layouts                                        | [Layouts](#keyboard-layouts)              |
| `touchpad-gestures` | Touchpad swipes and pinches that run a command          | [Gestures](/guides/touchpad-gestures)     |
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

How the pointer settings apply:

- A mouse, touchpad, trackball or pointing-stick setting you leave out, or set to `"inherit"`, is not applied. The device
  keeps its own value, which the tables call _Device's own_ and `libinput list-devices` shows.
- Deleting a setting you had applied puts the device's own value back.
- A value outside its range, or a word a setting does not take, is a mistake: the section keeps the values it had, and
  the log names the file and line.

## Mouse

The `mouse` block inside `input` sets every mouse. This one slows the pointer and turns off acceleration:

```kdl
// ~/.config/gnoblin/config.kdl
input {
    mouse {
        speed -0.2
        accel-profile "flat"
    }
}
```

A setting you leave out keeps the value the mouse has.

| Setting                  | Accepted values                     | Default      | Meaning                                          |
| ------------------------ | ----------------------------------- | ------------ | ------------------------------------------------ |
| `speed`                  | A number from `-1` (slowest) to `1` | Device's own | Pointer speed                                    |
| `accel-profile`          | `default`, `flat`, `adaptive`       | Device's own | How pointer travel follows hand speed; see below |
| `left-handed`            | `true`, `false`                     | Device's own | Swaps the primary buttons                        |
| `natural-scroll`         | `true`, `false`                     | Device's own | Reverses the scroll direction                    |
| `middle-click-emulation` | `true`, `false`                     | Device's own | Both buttons together make a middle click        |

The `accel-profile` values:

| Value      | Effect                                                   |
| ---------- | -------------------------------------------------------- |
| `default`  | The device's own profile                                 |
| `flat`     | The pointer moves the same distance at every speed       |
| `adaptive` | The pointer moves further when you move the mouse faster |

## Touchpad

The `touchpad` block inside `input` sets every touchpad. This one taps to click, scrolls with two fingers in the natural
direction and picks the right button with a two-finger press:

```kdl
// ~/.config/gnoblin/config.kdl
input {
    touchpad {
        tap-to-click true
        natural-scroll true
        two-finger-scrolling-enabled true
        click-method "fingers"
        // Ignore the pad for a moment after each key press
        disable-while-typing true
    }
}
```

A setting you leave out keeps the value the touchpad has, which `libinput list-devices` shows for each touchpad.
`speed` runs from `-1` (slowest) to `1` (fastest). `scroll-speed` runs from `0` to `2`.

| Setting                        | Accepted values                                     | Default      | Meaning                                                           |
| ------------------------------ | --------------------------------------------------- | ------------ | ----------------------------------------------------------------- |
| `speed`                        | A number from `-1` to `1`                           | Device's own | Pointer speed                                                     |
| `scroll-speed`                 | A number from `0` to `2`                            | `1`          | Gnoblin multiplies each scroll by it; `1` leaves it as it is      |
| `accel-profile`                | `default`, `flat`, `adaptive`                       | Device's own | As for the mouse                                                  |
| `left-handed`                  | `right`, `left`, `follow-mouse`                     | Device's own | The hand the touchpad is set for; `follow-mouse` copies the mouse |
| `natural-scroll`               | `true`, `false`                                     | Device's own | Reverses the scroll direction                                     |
| `middle-click-emulation`       | `true`, `false`                                     | Device's own | Both buttons together make a middle click                         |
| `tap-to-click`                 | `true`, `false`                                     | Device's own | A tap is a click                                                  |
| `tap-button-map`               | `default`, `left-right-middle`, `left-middle-right` | Device's own | What a tap with one, two and three fingers is                     |
| `tap-and-drag`                 | `true`, `false`                                     | Device's own | Tap, then touch again and move, to drag                           |
| `tap-and-drag-lock`            | `true`, `false`                                     | Device's own | The drag goes on after you lift, until the next tap               |
| `disable-while-typing`         | `true`, `false`                                     | Device's own | Ignores the touchpad for a moment after each key press            |
| `edge-scrolling-enabled`       | `true`, `false`                                     | Device's own | Scroll along the edge of the pad                                  |
| `two-finger-scrolling-enabled` | `true`, `false`                                     | Device's own | Scroll with two fingers                                           |
| `click-method`                 | `default`, `none`, `areas`, `fingers`               | Device's own | How a press of the whole pad picks a button                       |

Every value of the settings that take a choice:

| Setting          | Value               | Effect                                                          |
| ---------------- | ------------------- | --------------------------------------------------------------- |
| `left-handed`    | `right`             | Set the touchpad for a right hand                               |
| `left-handed`    | `left`              | Set the touchpad for a left hand                                |
| `left-handed`    | `follow-mouse`      | Use the mouse's `left-handed` setting                           |
| `tap-button-map` | `default`           | The touchpad's own map                                          |
| `tap-button-map` | `left-right-middle` | A one-, two- and three-finger tap is left, right and middle     |
| `tap-button-map` | `left-middle-right` | A one-, two- and three-finger tap is left, middle and right     |
| `click-method`   | `default`           | The touchpad's own method                                       |
| `click-method`   | `areas`             | Where you press picks the button; bottom right is a right click |
| `click-method`   | `fingers`           | How many fingers are down picks it; two is a right click        |
| `click-method`   | `none`              | Not applied: the touchpad keeps its method and the log says so  |

## Trackball

The `trackball` block inside `input` sets every trackball. This one scrolls with the ball after one click of the back
button, until the next click:

```kdl
// ~/.config/gnoblin/config.kdl
input {
    trackball {
        scroll-wheel-emulation-button 8
        scroll-wheel-emulation-button-lock true
    }
}
```

A setting you leave out keeps the value the trackball has.

| Setting                              | Accepted values               | Default      | Meaning                                               |
| ------------------------------------ | ----------------------------- | ------------ | ----------------------------------------------------- |
| `accel-profile`                      | `default`, `flat`, `adaptive` | Device's own | As for the mouse                                      |
| `middle-click-emulation`             | `true`, `false`               | Device's own | Both buttons together make a middle click             |
| `scroll-wheel-emulation-button`      | `0`, `1`, `2`, `3`, `8`, `9`  | Device's own | Moving the ball scrolls while this button is held     |
| `scroll-wheel-emulation-button-lock` | `true`, `false`               | Device's own | `true`: one click starts scrolling, the next stops it |

The button numbers:

| Number | Button                       |
| ------ | ---------------------------- |
| `0`    | None: the ball never scrolls |
| `1`    | Left                         |
| `2`    | Middle                       |
| `3`    | Right                        |
| `8`    | Back                         |
| `9`    | Forward                      |

`4` to `7` and `10` to `24` name no button: the trackball refuses them and keeps the button it has.

## Pointing stick

The `pointing-stick` block inside `input` sets every pointing stick. This one moves faster and scrolls while the middle
button is held:

```kdl
// ~/.config/gnoblin/config.kdl
input {
    pointing-stick {
        speed 0.3
        scroll-method "on-button-down"
    }
}
```

A setting you leave out keeps the value the stick has.

| Setting         | Accepted values                     | Default      | Meaning                                |
| --------------- | ----------------------------------- | ------------ | -------------------------------------- |
| `speed`         | A number from `-1` to `1`           | Device's own | Pointer speed, from slowest to fastest |
| `accel-profile` | `default`, `flat`, `adaptive`       | Device's own | As for the mouse                       |
| `scroll-method` | `default`, `none`, `on-button-down` | Device's own | How the stick scrolls                  |

| `scroll-method` value | Effect                                            |
| --------------------- | ------------------------------------------------- |
| `default`             | The stick's own method                            |
| `none`                | The stick never scrolls                           |
| `on-button-down`      | The stick scrolls while the middle button is held |

## Keyboard

The `keyboard` block inside `input` sets key repeat and XKB options:

```kdl
// ~/.config/gnoblin/config.kdl
input {
    keyboard {
        // Wait a little longer than the default before repeating, then repeat faster
        delay 300
        repeat-interval 25
        // Caps Lock is another Escape, and the right Alt is Compose
        xkb-options "caps:escape" "compose:ralt"
    }
}
```

| Setting           | Accepted values                 | Default | Meaning                                           |
| ----------------- | ------------------------------- | ------- | ------------------------------------------------- |
| `repeat`          | `true`, `false`                 | `true`  | Repeat a held key                                 |
| `delay`           | Whole number, `1` to `10000` ms | `200`   | How long a held key waits before it repeats       |
| `repeat-interval` | Whole number, `1` to `10000` ms | `40`    | Time between repeats; `25` is 40 repeats a second |
| `xkb-options`     | One or more XKB option strings  | None    | The XKB options added to every layout             |

A keyboard setting you leave out, or set to `"inherit"`, takes the default in the table. Clients see a new repeat rate
and keymap when the file is saved.

Each `xkb-options` value is one XKB option, such as `caps:escape` or `compose:ralt`. `localectl list-x11-keymap-options`
lists the options your system has.

## Keyboard layouts

`input-sources` lists the layouts to switch between, in order. The first is used at login. This one switches between US
English, German and British Dvorak, and remembers the layout of each window:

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
    per-window true
}
```

| Setting             | Accepted values        | Default  | Meaning                                                                          |
| ------------------- | ---------------------- | -------- | -------------------------------------------------------------------------------- |
| `source` (its name) | A layout id; not empty | Required | The layout                                                                       |
| `type`              | `xkb`, `ibus`          | Required | `xkb`: a keyboard layout. `ibus`: an IBus input method, which the keyboard skips |
| `per-window`        | `true`, `false`        | `false`  | `true` remembers the layout of each window                                       |

A layout id is an XKB layout, or a layout and a variant joined by `+`, such as `gb+dvorak`. To find one:

- `localectl list-x11-keymap-layouts` lists the layouts.
- `localectl list-x11-keymap-variants gb` lists the variants of one layout.

The compositor builds the keyboard from the `xkb` sources only and skips `ibus` sources. With no `input-sources`
section, or no `xkb` source in it, the keyboard keeps the layout it has. Saving the file applies a new list at once and
starts again from its first layout.

A plugin reads these layouts, the one in use, and switches between them: see
[Read and switch the keyboard layout](/guides/input-in-plugins#read-and-switch-the-keyboard-layout).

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

Every setting except `device` is optional and defaults to the `input` section's value for the device's kind.

| Entry setting               | Accepted values                                     | Read by         | Meaning                                   |
| --------------------------- | --------------------------------------------------- | --------------- | ----------------------------------------- |
| `device` (the entry's name) | The device's whole name, or `vendor:product` in hex | Required        | The device the entry sets                 |
| `speed`                     | A number from `-1` (slowest) to `1`                 | Mouse, touchpad | Pointer speed                             |
| `scroll-speed`              | A number from `0` to `2`                            | Touchpad        | Multiplies the scroll distance            |
| `accel-profile`             | `default`, `flat`, `adaptive`                       | Mouse, touchpad | As in the [Mouse](#mouse) table           |
| `natural-scroll`            | `true`, `false`                                     | Mouse, touchpad | Reverses the scroll direction             |
| `left-handed`               | `true`, `false`                                     | Mouse, touchpad | `true` sets the device for a left hand    |
| `middle-click-emulation`    | `true`, `false`                                     | Mouse, touchpad | Both buttons together make a middle click |
| `tap-to-click`              | `true`, `false`                                     | Touchpad        | A tap is a click                          |
| `tap-and-drag`              | `true`, `false`                                     | Touchpad        | Tap, then touch again and move, to drag   |
| `tap-and-drag-lock`         | `true`, `false`                                     | Touchpad        | The drag goes on after you lift           |
| `disable-while-typing`      | `true`, `false`                                     | Touchpad        | Ignores the pad for a moment after a key  |

To find the name for `device`, run `libinput list-devices` and copy the `Device:` line, or read `Vendor=` and
`Product=` for the device in `/proc/bus/input/devices`.

How entries apply:

- An entry takes its settings as a block or as properties on one line.
- A device reads only the settings its kind has, so `tap-to-click` does nothing for a mouse.
- A device you plug in later gets its entry when it arrives.
- Saving the file applies the block at once. Deleting an entry, or writing `input-devices false`, gives the device back
  the `input` section's settings.
- A mistake is logged with its file and line, and leaves only its own entry out.

## More information

The device settings are libinput's, and the keyboard options are xkeyboard-config's:

- [libinput pointer acceleration](https://wayland.freedesktop.org/libinput/doc/latest/pointer-acceleration.html): what `flat` and `adaptive` do.
- [libinput tapping](https://wayland.freedesktop.org/libinput/doc/latest/tapping.html): `tap-to-click`, `tap-button-map` and tap-and-drag.
- [libinput clickpad buttons](https://wayland.freedesktop.org/libinput/doc/latest/clickpad-softbuttons.html): the `click-method` values.
- [libinput scrolling](https://wayland.freedesktop.org/libinput/doc/latest/scrolling.html): natural scrolling, edge and two-finger scrolling, and button scrolling.
- [xkeyboard-config(7)](https://man.archlinux.org/man/xkeyboard-config.7): every layout, variant and `xkb-options` value.

## Next: touchpad gestures

[Touchpad gestures](/guides/touchpad-gestures) runs a command when you swipe or pinch.
