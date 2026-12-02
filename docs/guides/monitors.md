# Monitors

A monitor's mode, scale, rotation, position and power are set on its output with `gnoblinctl`, and a setting that applies to
every monitor at once goes in your [config.toml](/guides/configuration-files).

## See the monitors

```sh
# List every output with its id, connector name, mode and place.
gnoblinctl output list

# Print one property of one output; 6 is the id from the list.
gnoblinctl output get 6 modes
```

The properties are `name` (the connector, such as `DP-1`), `make`, `model`, `modes`, `mode`, `scale`, `supersample`, `transform`,
`primary`, `enabled`, `x`, `y`, `width` and `height`. `modes` lists every mode the monitor supports as
`WIDTHxHEIGHT@HERTZ`.

## Change a monitor

`output call ID apply` sets any of these on one output. A setting you leave out keeps its value:

```sh
# Put the monitor with id 6 at the origin, at 3440x1440 and 144 Hz, scaled by 1.25.
gnoblinctl output call 6 apply mode=3440x1440@144 scale=1.25 x=0 y=0

# Put the monitor with id 7 to its right. 3440 / 1.25 is the logical width of the first monitor.
gnoblinctl output call 7 apply x=2752 y=0
```

| Setting       | Accepts                                      | Effect                                                                                           |
| ------------- | -------------------------------------------- | ------------------------------------------------------------------------------------------------ |
| `mode`        | A mode from `modes`, such as `3440x1440@144` | The resolution and refresh rate. An empty value keeps the current mode.                          |
| `scale`       | A number such as `1`, `1.25` or `2`          | The logical scale. A larger scale makes everything bigger.                                       |
| `x`, `y`      | Whole numbers, in logical pixels             | The top-left corner of the monitor. Give one and the other keeps its value.                      |
| `transform`   | `0` to `7`                                   | The rotation and flip. See below.                                                                |
| `enabled`     | `true` or `false`                            | `false` switches the monitor off.                                                                |
| `supersample` | A number from 1 to 16                        | Draws the monitor at this multiple of its mode, which smooths edges. 1, 2 and 4 are recommended. |

The `transform` values:

| Value | Result              | Value | Result                    |
| ----- | ------------------- | ----- | ------------------------- |
| `0`   | No rotation         | `4`   | Flipped                   |
| `1`   | Rotated 90 degrees  | `5`   | Flipped, then rotated 90  |
| `2`   | Rotated 180 degrees | `6`   | Flipped, then rotated 180 |
| `3`   | Rotated 270 degrees | `7`   | Flipped, then rotated 270 |

The settings apply as one change. When the compositor refuses a mode or a layout, the monitor keeps what it had and the
command prints why. A change lasts until the monitor is unplugged or the session ends: the compositor does not remember it.

A mode change on a hardware (DRM) output is refused until the session starts with `GNOBLIN_DRM_MODESET=1`, because a mode change
blanks a real display. Changing only the scale needs no switch. A nested session leaves its host's monitors alone.

## Keep a layout across sessions

Run the `gnoblinctl output call` commands again at each login, or let a program that implements `wlr-output-management` apply
the layout for you: it can restore a layout whenever a monitor is plugged in or removed. Start the program with the session,
as [Autostart](/guides/autostart) describes. The [Wayland protocols](/wayland-protocols) page lists the protocol and who may
bind it.

## Scale every monitor

The `global-scale` setting of the `monitors` section scales every output by one integer step, or follows the system's setting:

```toml
# ~/.config/gnoblin/config.toml

[monitors]
global-scale = 2   # an integer from 0 to 4, or "inherit" to follow the system
```

It is live: a reload rescales the outputs in place.
