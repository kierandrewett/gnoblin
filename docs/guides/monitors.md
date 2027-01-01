# Monitors

Each monitor is an output. You set its mode, scale, rotation, position, mirroring and HDR in one of three places:

- An `output` section of [`config.kdl`](/guides/configuration-files): one section for each connector. Start here.
- A profile in the `output-profiles` section of `config.kdl`: settings for several monitors that apply only when exactly
  those monitors are connected, such as a laptop docked or on its own. See
  [Profiles for sets of monitors](#profiles-for-sets-of-monitors).
- An output profile in a plugin: code that picks monitors by what they report. See
  [Monitors in plugins](/guides/monitors-in-plugins).

All three apply again whenever a monitor is plugged in, so settings survive unplugging. Use one of the three for a given
monitor.

## Make everything bigger on one monitor

Find the monitor's connector name with `gnoblinctl output list`, then give it a scale. This makes everything on
`HEADLESS-1` a quarter bigger:

```kdl
// ~/.config/gnoblin/config.kdl
output "HEADLESS-1" {
    mode "1280x800"
    scale 1.25
}
```

Save the file and the monitor changes at once. Windows, bars and text are drawn 1.25 times bigger, and
`gnoblinctl output list` shows the new numbers:

![A terminal running gnoblinctl output list on a 1280x800 monitor at scale 1.25, with a top bar and a dock](../images/gnoblin-output-scale.png)

## Read a monitor's numbers

`gnoblinctl output list` shows each output as two lines. The numbers in the screenshot above mean:

- `HEADLESS-1` is the connector name. Real monitors have names such as `DP-1`, `HDMI-A-1` and `eDP-1`, a laptop panel.
- `1280x800@60` is the mode: the monitor's pixels and its refresh rate, rounded to whole hertz.
- `scale 1.25` is how much bigger everything is drawn.
- `supersample 1.00` means no supersampling. At `2.00` the desktop is drawn at twice the mode in each direction and
  scaled down to the monitor, which sharpens fractional scales.
- `logical 1024x640` is the size programs lay out in: the mode divided by the scale, rounded to whole pixels.
- `render 1280x800` is the size Gnoblin draws at: the mode times the supersample.
- `@1.25` is the scale times the supersample: how many drawn pixels one logical pixel takes.

Screenshot tools size their buffer from the monitor's mode, so `wlr-screencopy` gives them the picture the monitor shows
(the mode's size) and no GPU buffer, whatever the supersample is. `ext-image-copy-capture` and screen casts name their
own size and get the drawn frame, `render` pixels across. The IPC's `capture.screen` returns either one.

Positions, window sizes and the [safe-areas](/guides/safe-areas) margin are all in logical pixels.

## Set up several monitors

This puts a 3440x1440 monitor at the origin at 144 Hz with a scale of 1.25, a second monitor to its right, and a third
that shows the same picture as the first:

```kdl
// ~/.config/gnoblin/config.kdl

// One section for each connector. `gnoblinctl output list` prints the names.
output "DP-1" {
    mode "3440x1440@144"
    scale 1.25
    // Draw at twice the mode and scale down, for sharper text at a fractional scale.
    supersample 2
    position x=0 y=0
}

output "HDMI-A-1" {
    mode "preferred"
    // 3440 / 1.25 = 2752 logical pixels from the left, which is the right edge of DP-1.
    position x=2752 y=0
}

output "DP-2" {
    // Show DP-1's picture here.
    mirror-of "DP-1"
}
```

Saving `config.kdl` applies the sections at once, and so does `gnoblinctl config reload`. A section for a monitor that is
not plugged in waits for it.

### Output settings

| Setting          | Accepted values                                           | Left out                                 |
| ---------------- | --------------------------------------------------------- | ---------------------------------------- |
| `mode`           | `preferred`, `WIDTHxHEIGHT`, or `WIDTHxHEIGHT@HERTZ`      | the monitor's preferred                  |
| `scale`          | a number from 0.5 to 4, such as `1.25`                    | the global scale, below                  |
| `supersample`    | a whole number from 1 to 16; 1, 2 and 4 are recommended   | `1`, no supersampling                    |
| `transform`      | one of the eight values under [Rotation](#rotation)       | `normal`                                 |
| `position`       | `x=` and `y=`, whole numbers of logical pixels; give both | right of the monitor connected before it |
| `enabled`        | `true` or `false`                                         | `true`                                   |
| `mirror-of`      | another connector's name, or `""` to stop mirroring       | no mirroring                             |
| `hdr`            | `true` or `false`; see [HDR](#hdr)                        | `false`                                  |
| `sdr-white-nits` | a whole number from 80 to 1000; see [HDR](#hdr)           | `203`                                    |

- `mode`: `preferred` is the mode the monitor reports as its best. `WIDTHxHEIGHT` with no rate takes the highest rate the
  monitor lists at that size. On a real monitor, a mode change works only when the session was started with
  `GNOBLIN_DRM_MODESET=1` ([On hardware](/starting-gnoblin#on-hardware)); a scale change needs no switch.
- `position`: work it out in logical pixels. A monitor's logical width is its mode width divided by its scale.

### Global scale

The `monitors` section holds two settings for every monitor:

```kdl
monitors {
    // Every monitor whose section gives no scale is drawn at 2.
    global-scale 2
}
```

| Setting          | Accepted values                                | Left out                     |
| ---------------- | ---------------------------------------------- | ---------------------------- |
| `global-scale`   | a whole number from `0` to `4`, or `"inherit"` | each monitor keeps its scale |
| `privacy-screen` | `true`, `false` or `"inherit"`                 | nothing changes              |

- `global-scale`: whole numbers only; give a monitor a fractional scale with its own `scale`. `0` and `"inherit"` mean
  the same as leaving it out. A scale set with `gnoblinctl output call ID apply` or a tool such as `wlr-randr` also
  counts as the monitor's own, so `global-scale` leaves it alone.
- `privacy-screen`: Gnoblin does not switch privacy screens, so this setting changes nothing.

### Rotation

`transform` turns the picture on the monitor. A quarter turn swaps the monitor's width and height, and a touchscreen or
tablet on it is turned with it.

| Value         | What it does                                                                |
| ------------- | --------------------------------------------------------------------------- |
| `normal`      | No turn                                                                     |
| `rotate-90`   | Turns the picture 90° counter-clockwise, for a monitor turned 90° clockwise |
| `rotate-180`  | Turns it upside down                                                        |
| `rotate-270`  | Turns it 90° clockwise, for a monitor turned 90° counter-clockwise          |
| `flipped`     | Mirrors it left to right                                                    |
| `flipped-90`  | Mirrors it, then turns it as `rotate-90` does                               |
| `flipped-180` | Mirrors it, then turns it as `rotate-180` does                              |
| `flipped-270` | Mirrors it, then turns it as `rotate-270` does                              |

### When a monitor refuses a section

All the sections and the global scale apply together, so monitors that swap places never overlap on the way. Write each
position for the scale the monitors will have.

If a monitor cannot take a section, such as a mode it cannot drive, that section is left out and logged with the
connector and the setting. The other sections still apply. A refused section is tried again at the next save, the next
`gnoblinctl config reload`, and whenever a monitor is plugged in or removed.

### Undo a setting

Delete a setting, or a whole section, and it goes back to the value in the "Left out" column when you save.

## HDR

`hdr true` switches a monitor to HDR. Apps that support HDR, such as video players, games and photo viewers, can then show
highlights brighter than white and colours richer than an ordinary screen shows.

Everything else, which is most windows and Gnoblin's own effects, is shown at a fixed brightness: `sdr-white-nits`, in
nits (cd/m²). Raise it if the desktop looks dim in HDR, and lower it if white is glaring. It has no effect on a monitor in
SDR. The default, 203, is the reference white of [ITU-R BT.2408](https://www.itu.int/rec/R-REC-BT.2408).

```kdl
output "DP-1" {
    hdr true
    // How bright ordinary white is, in nits.
    sdr-white-nits 203
}
```

HDR needs an HDR10 monitor, a GPU and cable that carry HDR, and the GLES or Vulkan renderer. The software renderer,
Gnoblin running in a window, and a monitor without HDR stay in SDR.

When the monitor does not switch, the rest of the section still applies and the monitor stays in SDR. The log says why,
and so do `gnoblinctl config validate` (run with no file) and the `hdr_refused` property in `gnoblinctl output list`.

Switching HDR on or off changes the signal to the monitor, so the screen can go black for a moment. Like a mode change,
it works on a real monitor only when the session was started with `GNOBLIN_DRM_MODESET=1`.

The monitor's peak brightness and black level are read from the monitor. A monitor that does not report them is treated
as a 1000-nit monitor. Screenshots and screen sharing of an HDR monitor show an ordinary SDR picture.

### Try HDR on your monitor

1. Run `gnoblinctl output list` in a session to find the monitor's name, such as `DP-1`.
2. Make a file `~/hdr.kdl` with that name:

    ```kdl
    output "DP-1" {
        hdr true
        sdr-white-nits 203
    }
    ```

3. Switch to a text console with Ctrl+Alt+F3, log in, and start Gnoblin with that file:

    ```sh
    GNOBLIN_DRM_MODESET=1 gnoblin --config ~/hdr.kdl
    ```

4. Check that it worked:
    - the monitor's own menu or info screen says HDR;
    - in a terminal in the session, `gnoblinctl output list` shows `hdr=true` for the monitor, and `hdr_refused` is empty
      (otherwise it says why);
    - an HDR video shows highlights brighter than the white of the desktop, for example
      `mpv --vo=gpu-next --target-colorspace-hint video.mkv`.
5. Switch to another console and back. The monitor comes back in HDR.
6. Change `hdr true` to `hdr false` in `~/hdr.kdl` and save it. The monitor goes back to SDR, and its menu says so.

## Profiles for sets of monitors

The bundled `output-profiles` plugin keeps named profiles. Each profile lists monitors and their settings, and it applies
when the connected monitors are exactly the ones it lists: a laptop on its own, or docked with its lid shut.

```kdl
output-profiles {
    // Docked: the laptop panel off, the desk monitor on.
    profile "docked" {
        output "eDP-1" {
            enabled false
        }
        output {
            make "Dell Inc."
            model "DELL U2720Q"
            mode "3840x2160@60"
            scale 1.5
            position x=0 y=0
        }
    }
    // The laptop on its own.
    profile "laptop" {
        output "eDP-1" {
            scale 1.25
        }
    }
}
```

### Name a monitor

An `output` names its monitor in one of two ways:

- by its connector: `output "eDP-1"`;
- by `make`, `model` and `serial`. Each one you give must match exactly, capital letters included. A monitor named this
  way is found on whichever connector it is plugged into.

To read a monitor's values, run `gnoblinctl output get ID make` and `gnoblinctl output get ID model`, with the ID from
`gnoblinctl output list`. The serial is the part after the second colon of `gnoblinctl output get ID identity`; it is
empty for a monitor that reports none.

Write `make`, `model` and `serial` as children beside the settings, as above, or as properties of an `output` with no
block: `output make="Dell Inc."`. An `output` with no block takes the monitor as it is.

### Profile settings

An `output` in a profile takes `mode`, `scale`, `supersample`, `transform`, `position`, `enabled` and `mirror-of`, with
the values of the [output settings](#output-settings). A setting left out keeps the monitor's value. Set `hdr` and
`sdr-white-nits` in an `output` section instead.

### Which profile applies

A profile applies when it has as many monitors as are connected, and each connected monitor is matched by an `output`
of its own. The first matching profile in the file is used. When none matches, nothing changes.

The plugin picks a profile when the session starts, when a monitor is plugged in or out, and when you save the section.

All the monitors of a profile change together, and one monitor stays on throughout. If a monitor refuses the profile,
such as a mode it cannot drive or two monitors that overlap, no monitor changes, and the log names the profile, its
connectors and the reason.

A mistake in the section is logged with its file and line, and leaves its profile out.

## Keep windows clear of bars

Gnoblin takes nothing off a monitor for bars: a maximised window fills the whole monitor, under any bar. Turn on the
bundled [safe-areas](/guides/safe-areas) plugin to keep windows between your bars.

## Gnoblin in a window

When Gnoblin runs as a window inside another desktop, each output is a window named `NESTED-1`, `NESTED-2` and so on.
With no section, the output follows its window: the mode is the window's size and the host monitor's refresh rate, and
the scale is the one the host gives the window.

A section wins over the host:

- `mode` sizes the window and sets the frame rate;
- `scale` and `monitors.global-scale` set the scale the session lays out at;
- `transform` turns the picture inside the window, which keeps its size;
- `position` places the output as it places any other.

Delete a setting and the output follows the host again.

## For plugin authors

[Monitors in plugins](/guides/monitors-in-plugins) shows how a plugin places, switches off, tints and watches monitors.

### Switch a monitor off from a plugin

A plugin can put a monitor's panel to sleep, show only black on it, or tint its colours.
[Switch a monitor off](/guides/monitors-in-plugins#switch-a-monitor-off) and
[Tint a monitor](/guides/monitors-in-plugins#tint-a-monitor) have the code and every value.

### Read what draws a monitor

Each output reports what draws it, OpenGL ES, Vulkan or the CPU, with the device and driver in the driver's own words.
The [Output](/reference/core/output) reference lists these values.

### Mirror or span monitors

A plugin can copy one monitor to others, or spread one workspace over several.
[Mirror or span monitors](/guides/monitors-in-plugins#mirror-or-span-monitors) explains the modes, and the
[Display](/reference/std/display) reference has a whole example.

## Next: input devices

[Input devices](/guides/input-devices) sets up your keyboard, mouse and touchpad.
