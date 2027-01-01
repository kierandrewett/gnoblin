# Monitors in plugins

A plugin can place monitors, switch them off, tint them, watch for dropped frames and show one workspace across several
monitors. Each example below is a whole `src/lib.rs` of a plugin; [Write a plugin](/write-a-plugin) shows
how to build and load one. For settings in `config.kdl`, see [Monitors](/guides/monitors).

## Place a monitor

An output profile keeps settings for one monitor and applies them at once when it is connected, and again whenever it
is plugged in. This gives `DP-1` a scale of 1.25 and puts its top-left corner at the origin:

```rust
use gnoblin::Gnoblin;
use gnoblin::stdlib::{
    DisplayManager, GnoblinStdExt, ObjectsStdExt, OutputMatch, OutputPosition, OutputProfile, OutputProfileOptions,
    PositionKind, ProfileSettings,
};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let std = g.objects()?.std()?;
    let mut origin = OutputPosition::new(PositionKind::Absolute);
    origin.x = Some(0);
    origin.y = Some(0);
    let profile = OutputProfile::new_with(
        &std,
        // Which monitor: here by connector name.
        &OutputMatch {
            connector: Some("DP-1".to_owned()),
            ..OutputMatch::default()
        },
        OutputProfileOptions {
            id: None, // the profile's name; left out, it is the match written out, `DP-1`
            settings: Some(ProfileSettings {
                scale: Some(1.25),
                position: Some(origin),
                ..ProfileSettings::default()
            }),
        },
    )?;
    DisplayManager::get(&std)?.add_profile(&profile)?;
    Ok(())
}
```

`OutputMatch` picks the monitor. Give at least one field, and enough of them to pick one monitor; each one you give
must equal what the monitor reports, capital letters included.

| Field       | Type | Accepted values                                                        | Default     |
| ----------- | ---- | ---------------------------------------------------------------------- | ----------- |
| `connector` | text | a name from `gnoblinctl output list`, such as `DP-1`                   | `None`: any |
| `make`      | text | the output's `make`, from `gnoblinctl output get ID make`              | `None`: any |
| `model`     | text | the output's `model`, from `gnoblinctl output get ID model`            | `None`: any |
| `serial`    | text | the part after the second colon of `gnoblinctl output get ID identity` | `None`: any |

`OutputProfileOptions` takes `id`, the profile's name: any text that is not empty. Left out, it is the match written
out, such as `DP-1`.

`ProfileSettings` holds what to set. Every field is optional, and adding the profile applies it at once:

| Field         | Type   | Accepted values                                                                                          | Default               | Effect                                                                       |
| ------------- | ------ | -------------------------------------------------------------------------------------------------------- | --------------------- | ---------------------------------------------------------------------------- |
| `mode`        | text   | `preferred` or `WIDTHxHEIGHT@HERTZ`, such as `3440x1440@144`                                             | `None`: the monitor's | the pixels and refresh rate; `preferred` is the monitor's best               |
| `scale`       | number | 0.5 to 4                                                                                                 | `None`: the monitor's | how much bigger everything is drawn                                          |
| `supersample` | number | 1 to 16; 1, 2 and 4 are recommended                                                                      | `None`: the monitor's | draws at this multiple of the mode and scales down                           |
| `transform`   | enum   | `normal`, `rotate-90`, `rotate-180`, `rotate-270`, `flipped`, `flipped-90`, `flipped-180`, `flipped-270` | `None`: the monitor's | turns or mirrors the picture, as [Rotation](/guides/monitors#rotation) shows |
| `enabled`     | bool   | `true` or `false`                                                                                        | `None`: the monitor's | `false` switches the monitor off                                             |
| `position`    | record | an `OutputPosition`, below                                                                               | `None`: the monitor's | where the monitor sits in the layout                                         |

A field left out keeps the monitor's value. A value outside its range, such as a scale of 5, is refused with an error
that names the field. Logical pixels are the mode divided by the scale, as
[Read a monitor's numbers](/guides/monitors#read-a-monitor-s-numbers) shows.

An `OutputPosition` has a `kind` and the fields that kind uses:

| Kind                     | Places the monitor                        | Uses               |
| ------------------------ | ----------------------------------------- | ------------------ |
| `PositionKind::Absolute` | its top-left corner at `x`, `y`           | `x`, `y`           |
| `PositionKind::RightOf`  | to the right of another profile's monitor | `profile`, `align` |
| `PositionKind::LeftOf`   | to the left of it                         | `profile`, `align` |
| `PositionKind::Above`    | above it                                  | `profile`, `align` |
| `PositionKind::Below`    | below it                                  | `profile`, `align` |

| Field     | Type          | Accepted values                                                              | Left out                |
| --------- | ------------- | ---------------------------------------------------------------------------- | ----------------------- |
| `x`, `y`  | whole number  | logical pixels, negative allowed                                             | required for `Absolute` |
| `profile` | OutputProfile | the profile whose monitor this one sits against                              | required for a side     |
| `align`   | text          | beside: `top`, `center`, `bottom`; above or below: `left`, `center`, `right` | the start of the edge   |

If the compositor refuses a mode or a layout, the last good arrangement stays and a note names the profile and the
setting.

On a real monitor, a mode change works only when the session was started with `GNOBLIN_DRM_MODESET=1`; without it, the
default, modes stay as they are and scale changes still apply ([On hardware](/starting-gnoblin#on-hardware)).

The [OutputMatch](/reference/std/types/display#output_match) and
[ProfileSettings](/reference/std/types/display#profile_settings) reference has every field, and example 33
(`examples/33-native-displays` in the source) is a whole plugin.

## Switch a monitor off

A monitor that is off keeps its place, its mode and its windows, and the pointer still crosses it:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    for output in g.outputs()?.to_list()? {
        output.set_powered(false)?; // `true` lights it again
    }
    Ok(())
}
```

| Property    | Type | Default | Effect                                                             |
| ----------- | ---- | ------- | ------------------------------------------------------------------ |
| `powered`   | bool | `true`  | `false` puts the panel to sleep                                    |
| `black_out` | bool | `false` | `true` shows only black, the pointer included; the panel stays lit |

Both take effect at once. When Gnoblin runs in a window it cannot switch its host's monitors, and the panel stays lit.

## Tint a monitor

`colour_matrix` changes the colours of everything a monitor shows, the lock screen included. This makes white warmer:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    for output in g.host().outputs()? {
        output.set_colour_matrix(&[
            1.0, 0.0, 0.0, 0.0, 0.0, // red out: all of the red in
            0.0, 0.8, 0.0, 0.0, 0.0, // green out: 80 % of the green in
            0.0, 0.0, 0.6, 0.0, 0.0, // blue out: 60 % of the blue in
            0.0, 0.0, 0.0, 1.0, 0.0, // alpha out: unchanged
        ])?;
    }
    Ok(())
}
```

| Property        | Type            | Default | Effect                                                      |
| --------------- | --------------- | ------- | ----------------------------------------------------------- |
| `colour_matrix` | list of numbers | empty   | 20 numbers tint the monitor; an empty list removes the tint |

Each row gives one channel out from red, green, blue and alpha in, then an offset. Colours run from 0 to 1, so an
offset of 0.1 adds a tenth of full brightness. A list of another length is refused with `bad-value`. The tint shows at
once.

When the plugin host stops, Gnoblin lights every monitor a plugin switched off, shows the desktop on every black one and
clears every tint.

## Read a monitor's scales

A monitor's node holds three read-only numbers. Each is published with the mode and again when it changes:

| Property          | Type   | Value                                                              | Use it for                   |
| ----------------- | ------ | ------------------------------------------------------------------ | ---------------------------- |
| `output_scale`    | number | The scale the user set, such as `1.25`                             | Showing the setting          |
| `supersample`     | number | The factor the monitor is composed above its mode; `1` is none     | Showing the setting          |
| `effective_scale` | number | `output_scale` times `supersample`: the scale every client is told | Sizing the pictures you draw |

In Rust they are `output_scale()`, `supersample()` and `effective_scale()` of the monitor. Draw a picture at
`effective_scale`, so that it is as sharp on a supersampled monitor as on one with no supersampling. A picture drawn at
`output_scale` is stretched by the factor and shows soft. [Draw a picture](/write-a-plugin#draw-a-picture) has a whole
plugin.

## Watch for dropped frames

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    for output in g.outputs()?.to_list()? {
        output.set_frame_events(true)?;
        output
            .on_frame(|_, output, sequence, _draw_ms, _interval_ms, missed, _presented_ms| {
                if missed {
                    eprintln!("{}: frame {sequence} missed a refresh", output.name().unwrap_or_default());
                }
            })?
            .keep();
    }
    Ok(())
}
```

| Property       | Type | Default | Effect                                         |
| -------------- | ---- | ------- | ---------------------------------------------- |
| `frame_events` | bool | `false` | `true` sends the `frame` event for every frame |

The `frame` event passes:

| Argument       | Type   | Meaning                                                 |
| -------------- | ------ | ------------------------------------------------------- |
| `output`       | Output | the monitor that showed the frame                       |
| `sequence`     | number | frames the monitor has shown since it appeared          |
| `draw_ms`      | number | how long the frame took to draw, in milliseconds        |
| `interval_ms`  | number | milliseconds since the frame before; `0` for the first  |
| `missed`       | bool   | whether the frame missed a refresh                      |
| `presented_ms` | number | when the frame reached the screen, on a monotonic clock |

A frame is missed when it reaches the screen more than one and a half refreshes after the frame before it. Gnoblin
turns `frame_events` off when the plugin host stops. Example 47 (`examples/47-native-frame-time`) logs frame times.

## Mirror or span monitors

A display shows a workspace on one or several monitors. Its mode is one of:

| Mode                  | Shows                                                    |
| --------------------- | -------------------------------------------------------- |
| `PresentMode::Single` | one workspace on one monitor; the default                |
| `PresentMode::Mirror` | the first monitor's picture on the others                |
| `PresentMode::Span`   | one workspace over all the monitors, each showing a part |

A monitor that none of your displays shows gets a `Single` display of its own. The [Display](/reference/std/display)
reference has a whole example that spans a workspace over two monitors.

## Next: input devices

[Input devices](/guides/input-devices) sets up your keyboard, mouse and touchpad.
