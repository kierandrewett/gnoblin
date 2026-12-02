# Input devices

Settings for keyboards, mice, trackballs, touchpads and pointing sticks go in the `[input]` section of your
[config.toml](/guides/configuration-files). Each kind of device has its own table, such as `[input.touchpad]`, and a setting
applies to every device of that kind, including one you plug in later. A setting you leave out keeps the system's value.

## Set up a keyboard, mouse and touchpad

This repeats a held key 40 times a second after 250 ms, slows the mouse a little and turns on tap to click and natural
scrolling:

```toml
# ~/.config/gnoblin/config.toml

[input.keyboard]
delay = 250              # milliseconds a key is held before it repeats
repeat-interval = 25     # milliseconds between repeats: 40 a second

[input.mouse]
speed = -0.2             # -1 is the slowest pointer, 1 the fastest
accel-profile = "flat"   # no acceleration: the pointer moves as far as the mouse does

[input.touchpad]
tap-to-click = true      # a tap is a click
natural-scroll = true    # content follows the fingers
```

Run `gnoblinctl config reload` to apply it. Input settings are live. A hardware session gives them to every device of the kind
at start, when you plug one in and after every reload. A nested session leaves its host's devices alone, because the host
applies its own settings.

Where a table below lists `"inherit"`, that value follows the system's own setting.

## Keyboard

Table: `[input.keyboard]`.

| Setting                  | Accepts                      | Effect                                                      |
| ------------------------ | ---------------------------- | ----------------------------------------------------------- |
| `repeat`                 | `true`, `false`, `"inherit"` | Whether a held key repeats.                                 |
| `delay`                  | 1 to 10000                   | Milliseconds a key is held before it repeats.               |
| `repeat-interval`        | 1 to 10000                   | Milliseconds between repeated presses.                      |
| `numlock-state`          | `true`, `false`, `"inherit"` | Sets Num Lock on or off while this file is active.          |
| `remember-numlock-state` | `true`, `false`, `"inherit"` | Keeps the Num Lock state between sessions.                  |
| `xkb-options`            | A list of XKB option strings | Replaces the active XKB options, such as `["caps:escape"]`. |

### Layouts

The layouts you switch between are the `sources` of `[input-sources]`. Each source is an XKB layout or an IBus engine, and
the order is the switching order:

```toml
# Remember a different source for each window.
[input-sources]
per-window = true

# United Kingdom layout first, then German, then a Japanese IBus engine.
[[input-sources.sources]]
type = "xkb"      # an XKB keyboard layout
id = "gb"

[[input-sources.sources]]
type = "xkb"
id = "de"

[[input-sources.sources]]
type = "ibus"     # an IBus input method engine
id = "mozc-jp"
```

`type` is `xkb` or `ibus`. `id` is the layout or engine id: run `localectl list-x11-keymap-layouts` for XKB layouts and
`ibus list-engine` for IBus engines. `per-window` defaults to `false`.

### Keyboard accessibility

`[input.keyboard.accessibility]` turns on the accessibility features of the keyboard. Each feature is its own table with
`enabled`, and these settings:

| Table         | Settings besides `enabled`                                                                            |
| ------------- | ----------------------------------------------------------------------------------------------------- |
| `bounce-keys` | `delay-ms` (0 to 10000): the shortest gap between accepted presses. `beep-on-reject`.                 |
| `slow-keys`   | `delay-ms` (0 to 10000): how long a key is held. `beep-on-press`, `beep-on-accept`, `beep-on-reject`. |
| `sticky-keys` | `two-key-off`: two keys pressed together turn it off. `beep-on-modifier`.                             |
| `mouse-keys`  | `max-speed` (pixels a second), `acceleration-time-ms`, `initial-delay-ms`.                            |
| `toggle-keys` | None: only `enabled`.                                                                                 |

`shortcuts-enabled` on `[input.keyboard.accessibility]` allows the keyboard shortcuts that switch these features on and off,
and `beep-on-feature-state-change` beeps when a feature changes.

```toml
# Ignore a key pressed again within 300 ms, which helps with a tremor.
[input.keyboard.accessibility.bounce-keys]
enabled = true
delay-ms = 300
```

## Mouse

Table: `[input.mouse]`. It applies to every pointer that is not a touchpad.

| Setting                  | Accepts                       | Effect                                           |
| ------------------------ | ----------------------------- | ------------------------------------------------ |
| `speed`                  | -1 to 1                       | Pointer speed, from -1 (slowest) to 1 (fastest). |
| `left-handed`            | `true`, `false`, `"inherit"`  | Swaps the primary buttons.                       |
| `natural-scroll`         | `true`, `false`, `"inherit"`  | Reverses the scroll direction.                   |
| `middle-click-emulation` | `true`, `false`, `"inherit"`  | Pressing both buttons gives a middle click.      |
| `accel-profile`          | `default`, `flat`, `adaptive` | How pointer speed follows device speed.          |

The acceleration profiles, which the touchpad, trackball and pointing stick use too:

- `default` leaves the choice to the system.
- `flat` gives no acceleration: the pointer moves in proportion to the device.
- `adaptive` speeds the pointer up as the device moves faster.

## Trackball

Table: `[input.trackball]`. It applies to every device the system marks as a trackball.

| Setting                              | Accepts                       | Effect                                                                               |
| ------------------------------------ | ----------------------------- | ------------------------------------------------------------------------------------ |
| `accel-profile`                      | `default`, `flat`, `adaptive` | The acceleration profile, as for the mouse.                                          |
| `middle-click-emulation`             | `true`, `false`, `"inherit"`  | Pressing both buttons gives a middle click.                                          |
| `scroll-wheel-emulation-button`      | 0 to 24                       | The button that scrolls while held, numbered as toolkits do: 2 is the middle button. |
| `scroll-wheel-emulation-button-lock` | `true`, `false`, `"inherit"`  | Pressing that button once keeps scrolling until pressed again.                       |

## Touchpad

Table: `[input.touchpad]`. It takes `speed`, `natural-scroll`, `middle-click-emulation` and `accel-profile` as the mouse does,
and these settings:

| Setting                        | Accepts                                             | Effect                                            |
| ------------------------------ | --------------------------------------------------- | ------------------------------------------------- |
| `scroll-speed`                 | 0 to 2                                              | Scroll distance multiplier.                       |
| `left-handed`                  | `right`, `left`, `follow-mouse`                     | Which hand the touchpad is set up for.            |
| `tap-to-click`                 | `true`, `false`, `"inherit"`                        | A tap is a click.                                 |
| `tap-button-map`               | `default`, `left-right-middle`, `left-middle-right` | Which button each tap gives. See below.           |
| `tap-and-drag`                 | `true`, `false`, `"inherit"`                        | Tap, then move to drag.                           |
| `tap-and-drag-lock`            | `true`, `false`, `"inherit"`                        | The drag continues until the next tap.            |
| `disable-while-typing`         | `true`, `false`, `"inherit"`                        | Ignore the touchpad while you type.               |
| `edge-scrolling-enabled`       | `true`, `false`, `"inherit"`                        | Scroll along the edge of the touchpad.            |
| `two-finger-scrolling-enabled` | `true`, `false`, `"inherit"`                        | Scroll with two fingers.                          |
| `click-method`                 | `default`, `none`, `areas`, `fingers`               | How a physical click maps to a button. See below. |

The values that need explaining:

- `left-handed`: `right` and `left` fix the hand, and `follow-mouse` follows the mouse's `left-handed` setting.
- `tap-button-map`: `left-right-middle` makes a one, two and three finger tap a left, right and middle click.
  `left-middle-right` makes the two finger tap a middle click and the three finger tap a right click. `default` leaves it
  to the system.
- `click-method = "areas"` gives the bottom left and right of the pad the left and right button.
- `click-method = "fingers"` picks the button by how many fingers touch the pad.
- `click-method = "none"` turns off physical clicks, and `default` leaves it to the system.

## Pointing stick

Table: `[input.pointing-stick]`.

| Setting         | Accepts                             | Effect                                             |
| --------------- | ----------------------------------- | -------------------------------------------------- |
| `speed`         | -1 to 1                             | Pointer speed.                                     |
| `accel-profile` | `default`, `flat`, `adaptive`       | The acceleration profile, as for the mouse.        |
| `scroll-method` | `default`, `none`, `on-button-down` | `on-button-down` scrolls while its button is held. |

## Touchpad gestures

A touchpad gesture starts a program when you swipe or pinch with 2 to 5 fingers. Each gesture is a `[[touchpad-gestures]]`
table. Gestures are live.

This opens a terminal on a three-finger swipe to the right and a launcher on a four-finger pinch inward:

```toml
# A swipe follows a path of points. Each point is x and y from -1 to 1, and the path starts at 0, 0.
[[touchpad-gestures]]
name = "terminal"
gesture = "swipe"
fingers = 3
command = ["foot"]
path = [{ x = 0.0, y = 0.0 }, { x = 1.0, y = 0.0 }]   # to the right

# A pinch has a direction instead of a path.
[[touchpad-gestures]]
name = "launcher"
gesture = "pinch"
fingers = 4
direction = "in"
command = ["fuzzel"]
```

| Setting     | Accepts                           | Effect                                                                        |
| ----------- | --------------------------------- | ----------------------------------------------------------------------------- |
| `name`      | 1 to 64 letters, digits, `_`, `-` | Identifies the gesture in messages. Required, and unique.                     |
| `gesture`   | `swipe` or `pinch`                | Which kind of gesture it is. Required.                                        |
| `fingers`   | 2 to 5                            | How many fingers the gesture needs. Required.                                 |
| `command`   | A list of strings                 | The program and its arguments. Required.                                      |
| `path`      | 2 to 16 points                    | A swipe only. The shape the fingers trace: `x` right, `y` down.               |
| `direction` | `in` or `out`                     | A pinch only. `in` brings the fingers together.                               |
| `threshold` | 16 to 240                         | A swipe only. How far the fingers move before the path can match. Default 48. |
| `tolerance` | 0.05 to 0.5                       | A swipe only. How closely the movement must follow the path. Default 0.22.    |

A swipe path starts at `x = 0, y = 0`, and each point differs from the one before it. Two gestures that claim the same
movement conflict: the second is refused, and the report names both.
