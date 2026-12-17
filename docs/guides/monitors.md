# Monitors

A monitor's mode, scale, rotation, position, power and HDR are the settings of an output. There are three places to set them.

- An `output` section in [config.kdl](/guides/configuration-files) is plain settings, one section for each connector.
- A profile of the `output-profiles` block of config.kdl sets several monitors at once, and applies only when exactly
  those monitors are connected, as kanshi does. See [Profiles for sets of monitors](#profiles-for-sets-of-monitors).
- An output profile in a [plugin](/write-a-plugin) is code. It selects the hardware with a
  match, and it can place one monitor against another.

Each way the settings apply whenever the monitors are connected, so they survive unplugging and hotplug. Use one of the
three for a given monitor.

## Read a monitor's numbers

`gnoblinctl output list`, the devkit's **Outputs** menu and its stats overlay all show an output as the same two lines:

```text
NESTED-1  1280x800@60  scale 1.50  supersample 2.00
          logical 853x533  render 2560x1600 @3.00
```

- `NESTED-1` is the connector name.
- `1280x800@60` is the mode: the monitor's pixels and its refresh rate, rounded to whole hertz.
- `scale 1.50` is how much bigger everything is drawn. Programs see the monitor at its logical size.
- `supersample 2.00` draws the desktop at twice the mode in each direction and scales it down to the monitor, which
  sharpens fractional scales. `1.00` means no supersampling.
- `logical 853x533` is the size programs lay out in: the mode divided by the scale, rounded to whole pixels.
- `render 2560x1600` is the size the compositor draws at: the mode times the supersample.
- `@3.00` is the scale times the supersample: how many drawn pixels one logical pixel takes.

### The work area

The work area is the part of a monitor that new windows, maximised and snapped windows and the layouts use. With no plugin
deciding otherwise it is the whole monitor: a bar or panel that reserves space at an edge takes nothing off it, and a window
can be placed or dragged anywhere.

Gnoblin publishes the facts a plugin needs to decide:

- The output's tree node has `reserved`: what is reserved along the monitor's edges, as top, right, bottom and left, in
  pixels. Two bars on one edge add up, and a strip goes back when its bar goes or its plugin stops. Every reserver adds
  to it:
    - A layer-shell bar adds its exclusive zone and its margin on the edge it is anchored to. A bar 32 pixels high and 6
      pixels off the top reserves 38.
    - A plugin's own bar adds what it sets with `desks.reserve`.
- It has `area`, which a plugin writes to say which part of the monitor windows use: x, y, width and height. Empty means
  the whole monitor.

The bundled `safe-areas` plugin works the area out from `reserved` and keeps windows inside it. See
[Safe areas](/guides/safe-areas).

## Set a monitor in config.kdl

This puts a 3440x1440 monitor at the origin at 144 Hz with a scale of 1.25, a second monitor to its right, and a third
that shows the same picture as the first:

```kdl
// ~/.config/gnoblin/config.kdl

// One section for each connector. `gnoblinctl output list` prints the names.
output "DP-1" {
    // The video mode: preferred, WIDTHxHEIGHT, or WIDTHxHEIGHT@HERTZ.
    mode "3440x1440@144"
    // 0.5 to 4. It wins over monitors.global-scale for this output.
    scale 1.25
    // Draw at this multiple of the mode and scale down: 1, 2 or 4.
    supersample 1
    // normal, or a turn such as rotate-90 for a monitor stood on its side (see Rotation below).
    transform "normal"
    // Both x and y, in logical pixels. Leave it out and the output follows the row of outputs.
    position x=0 y=0
    enabled true
}

output "HDMI-A-1" {
    // The monitor's own preferred mode.
    mode "preferred"
    // 3440 / 1.25 = 2752 logical pixels from the left, which is the right edge of DP-1.
    position x=2752 y=0
}

output "DP-2" {
    // Show DP-1's picture here. An empty string stops mirroring.
    mirror-of "DP-1"
}

// Every output that has no scale of its own starts at this integer scale.
monitors {
    global-scale 2
}
```

| Setting          | Values                                                                       | Default                 |
| ---------------- | ---------------------------------------------------------------------------- | ----------------------- |
| `mode`           | `preferred`, `WIDTHxHEIGHT`, or `WIDTHxHEIGHT@HERTZ` such as `3440x1440@144` | the monitor's preferred |
| `scale`          | 0.5 to 4                                                                     | the backend's           |
| `supersample`    | 1 to 16; 1, 2 and 4 are recommended                                          | 1                       |
| `transform`      | `normal`, or one of the seven turns, see below                               | `normal`                |
| `position`       | `x=` and `y=`, whole numbers; give both or neither                           | follows the row         |
| `enabled`        | `true`, `false`                                                              | `true`                  |
| `mirror-of`      | Another connector's name; an empty string stops mirroring                    | none                    |
| `hdr`            | `true`, `false`; see [HDR](#hdr) below                                       | `false`                 |
| `sdr-white-nits` | 80 to 1000: how bright white is on an HDR monitor, in nits (cd/m²)           | 203                     |

The `monitors` section holds the settings for every monitor:

| Setting          | Values                                                      | Default      |
| ---------------- | ----------------------------------------------------------- | ------------ |
| `global-scale`   | A whole number from `0` to `4`, or `"inherit"`              | the system's |
| `privacy-screen` | `true`, `false` or `"inherit"`; accepted, and has no effect | the system's |

- **When it applies.** A section applies when its connector appears, when another monitor is plugged into that connector,
  and when the section changes. A section for a monitor that is not plugged in waits for it. A `WIDTHxHEIGHT` mode with no
  rate takes the highest rate the monitor lists at that size.
- **A refused section.** A section the monitor refuses is logged, and is tried again at the next save of `config.kdl`, the
  next `gnoblinctl config reload`, and whenever a monitor is plugged in or removed.
- **Stored settings.** When a monitor connects, a stored mode, scale or supersample factor it cannot take is dropped and
  logged. The monitor keeps what it can drive, and other sections are not held back.
- **Applying.** The sections of one document and its `monitors.global-scale` are tried as one transaction:
    - Outputs that swap places do not overlap on the way.
    - A position is checked against the scale every output will have, so write positions for the new global scale, whether it
      goes up or down.
- **When the compositor refuses.** If the compositor refuses a mode or a layout, no output moves in that transaction. The
  sections are then tried in these steps:
    1. A section its own monitor cannot take, such as a mode the monitor cannot drive, is left out.
    2. The other sections are tried together with the global scale, so sections placed against each other still move
       together.
    3. If they are refused too, they are taken one at a time in connector order. Each one that fits beside the ones taken
       before it is applied.
    4. A section left out in step 3 is tried once more on its own, at the scale each output really has, so a global scale
       the monitor refuses does not hold back a position. A section left out in step 1 stays out.

    Each section still left out is logged with the connector and the setting. If no section applies, the global scale is
    applied on its own.

- **Global scale.** `monitors.global-scale` moves every output that has no scale of its own. An output has one when a
  section gives it a scale, or when you set one with `gnoblinctl output call ID apply`, a plugin's `apply` or a
  `zwlr_output_management_v1` tool such as `wlr-randr`. An output whose section with a scale is refused follows the global
  scale.
- **Other tools.** Tools that use `zwlr_output_management_v1`, such as `wlr-randr` and `kanshi`, see new positions and
  outputs turned on, off or mirrored when a section applies.
- **Going back.** A setting you delete from `config.kdl`, or a whole section, goes back to its default on the next reload,
  for every monitor that has been on that connector, including one plugged in again later. An output the file never names
  keeps what you set with `gnoblinctl output call ID apply`.
- **Rotation.** `transform` turns the picture on the monitor:
    - `rotate-90`, `rotate-180` and `rotate-270` turn it counter-clockwise (the `wl_output` transforms), which stands it
      upright on a monitor turned that far clockwise.
    - `flipped`, `flipped-90`, `flipped-180` and `flipped-270` mirror it first.
    - Every backend turns an output: the frame is composed upright and the GPU draws it turned into what the monitor scans
      out. The nested backend asks its host to turn the window's picture.
    - A quarter turn exchanges the output's width and height, and a touchscreen or tablet on it is turned with it.
- **A nested session.** When Gnoblin runs as a window of another compositor, each output is a window named `NESTED-1`,
  `NESTED-2` and so on. A setting the file leaves out follows that window:
    - the mode is the window's size in pixels at the rate of the host monitor the window is on, and changes when you move
      the window to a monitor with another rate;
    - the scale is the one the host gives the window, a fraction such as 1.5 included;
    - `gnoblinctl output list` shows both, for example `mode="1600x900@144.000"` and `scale=1.5`.

    A setting the file gives wins over the host:

    - a `mode` gives the window that many pixels and the output that rate, and frames are sent no faster than the rate;
    - a `scale` or `monitors.global-scale` is the scale the session lays out at, and the host still shows the window at its
      own scale;
    - a `transform` turns the picture inside the window, as a turned monitor would show it; the window keeps its size;
    - `position` places the output as it places any other;
    - a setting you delete gives the output back to the host.

    The output reports 60 Hz only when the host states no refresh rate for any of its monitors, and the log says so.

### HDR

`hdr true` switches a monitor to HDR. Apps that support HDR, such as video players, games and photo viewers, can then show
highlights brighter than white and colours richer than an ordinary screen shows.

Everything else, which is most windows and Gnoblin's own effects, is shown as before at a fixed brightness:
`sdr-white-nits`. Raise it if the desktop looks dim in HDR, and lower it if white is glaring.

```kdl
output "DP-1" {
    hdr true
    // How bright ordinary white is, in nits. 203 is the broadcast standard.
    sdr-white-nits 203
}
```

- **What it needs.** An HDR10 monitor, a GPU and cable that carry HDR, and the GLES or Vulkan renderer. The software
  renderer, a nested session and a monitor without HDR stay in SDR.
- **When it does not switch.** The rest of the section still applies and the monitor stays in SDR. The log says why, and so
  do `gnoblinctl config validate` (run with no file) and the `hdr_refused` property in `gnoblinctl output list`. The
  `hdr` property there is `true` while the monitor is in HDR.
- **On a real monitor.** Switching HDR on or off changes the signal to the monitor, so the screen can go black for a
  moment, as it does for a mode change. Like a mode change, it only works when the session was started with
  `GNOBLIN_DRM_MODESET=1`.
- **Brightness.** The monitor's peak brightness and black level are read from the monitor. A monitor that does not say is
  treated as a 1000-nit monitor.
- **Screenshots and screen sharing** of an HDR monitor show an ordinary SDR picture.
- A virtual output of a headless session drawn by GLES or Vulkan takes HDR too, as a 1000-nit monitor.

To try HDR on your monitor:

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
    profile "laptop" {
        output "eDP-1" {
            scale 1.25
        }
    }
}
```

An `output` names its monitor in one of two ways:

- by its connector (`output "eDP-1"`);
- by what the monitor reports with `make`, `model` and `serial`, all of which must match. `gnoblinctl output list` prints
  these. Write them as children beside the settings, as above, or as properties of an `output` with no block
  (`output make="Dell Inc."`). A monitor named this way is found on whichever connector it is plugged into.

An `output` with no block takes the monitor as it is.

| Setting       | Value                                                                 |
| ------------- | --------------------------------------------------------------------- |
| `mode`        | `preferred`, `WIDTHxHEIGHT` or `WIDTHxHEIGHT@HERTZ`                   |
| `scale`       | 0.5 to 4                                                              |
| `supersample` | 1 to 16                                                               |
| `transform`   | `normal`, `rotate-90`, `rotate-180`, `rotate-270` or a `flipped` form |
| `position`    | `x` and `y`, whole numbers in logical pixels: `position x=1920 y=0`   |
| `enabled`     | `false` switches the monitor off                                      |
| `mirror-of`   | The connector of the monitor to show a copy of; `""` stops mirroring  |

A setting you leave out keeps the monitor's value.

- **Which profile.** A profile applies when it has as many monitors as are connected, and each connected monitor is
  matched by an `output` of its own. The first profile written that applies is used. With none, nothing changes.
- **When.** The plugin chooses a profile when the session starts, when a monitor is plugged in or out, and when you save
  the block.
- **How.** All the monitors of the profile are applied as one transaction, an
  [OutputTransaction](/reference/core/output-transaction). The layout is checked with every monitor's settings in place,
  so monitors can swap places. The compositor sets up the monitors the profile leaves on first, so the session always has
  one on.
- **A refusal.** If the compositor refuses the profile, such as a mode a monitor cannot drive or two monitors that
  overlap, no monitor changes, and the log names the profile, its connectors and the reason.

A mistake in the block is logged with its file and line, and leaves its profile out.

## Set up a monitor in a plugin

This puts a 3440x1440 monitor at the origin at 144 Hz with a scale of 1.25, and a second monitor to its right, aligned at
the top:

```rust
use gnoblin::Gnoblin;
use gnoblin::std::GnoblinStdExt;
use gnoblin::std::ObjectsStdExt;
use gnoblin::std::{
    DisplayManager, OutputMatch, OutputPosition, OutputProfile, OutputProfileOptions, PositionKind, ProfileSettings,
};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let std = g.objects()?.std()?;
    let manager = DisplayManager::get(&std)?;

    let mut origin = OutputPosition::new(PositionKind::Absolute);
    origin.x = Some(0);
    origin.y = Some(0);
    let main_profile = OutputProfile::new_with(
        &std,
        &OutputMatch {
            connector: Some("DP-1".to_owned()),
            ..OutputMatch::default()
        },
        OutputProfileOptions {
            id: None,
            settings: Some(ProfileSettings {
                mode: Some("3440x1440@144".to_owned()),
                scale: Some(1.25),
                position: Some(origin),
                ..ProfileSettings::default()
            }),
        },
    )?;
    manager.add_profile(&main_profile)?;

    let mut beside = OutputPosition::new(PositionKind::RightOf);
    beside.profile = Some(main_profile);
    beside.align = Some("top".to_owned());
    let side = OutputProfile::new_with(
        &std,
        &OutputMatch {
            connector: Some("HDMI-A-1".to_owned()),
            ..OutputMatch::default()
        },
        OutputProfileOptions {
            id: None,
            settings: Some(ProfileSettings {
                mode: Some("preferred".to_owned()),
                position: Some(beside),
                ..ProfileSettings::default()
            }),
        },
    )?;
    manager.add_profile(&side)?;
    Ok(())
}
```

- **Match.** One or more of `connector` (such as `DP-1`), `make`, `model` and `serial`. Every key you give must match. Run
  `gnoblinctl output list` to see the names. Give at least one.
- **`id`.** An option: the profile's name. It defaults to the keys of the match.
- **`mode`.** `preferred`, or `WIDTHxHEIGHT@HERTZ` such as `3440x1440@144`.
- **`scale`.** A number from 0.5 to 4.
- **`supersample`.** Composes the output at this multiple of its mode, from 1 to 16. 1, 2 and 4 are recommended.
- **`transform`.** `normal`, `rotate-90`, `rotate-180`, `rotate-270`, `flipped`, `flipped-90`, `flipped-180` or
  `flipped-270`.
- **`enabled`.** `false` switches the output off.
- **`vrr`.** Accepted and reported as not applied: the backends have no variable refresh rate.
- **`position`.** An absolute place or a place against another output, below.

A key you leave out asks for nothing. A position is one of two forms:

- An absolute place takes `x` and `y`, whole numbers in logical pixels for the top-left corner.
- A relative place has a `kind` of `right_of`, `left_of`, `above` or `below`, and the `profile` it sits against. `align`
  places it along the shared edge: `top`, `center` or `bottom` beside another output, and `left`, `center` or `right` above
  or below one. A relative position waits until its neighbour has been placed.

The settings apply as one transaction. If the compositor refuses a mode or a layout, the last good arrangement stays and
the refusal is reported as a note that names the profile and the key. Removing a profile leaves the last arrangement in
place.

A mode change on a hardware (DRM) output is off until the session starts with `GNOBLIN_DRM_MODESET=1`. A nested session
leaves its host's monitors alone.

## Switch a monitor off from a plugin

A plugin can put a monitor's panel to sleep, or show black on it, without taking the monitor out of the desktop: windows
keep their places and the pointer still crosses it. This switches every monitor off, and on again after five seconds:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    for output in g.outputs()?.to_list()? {
        output.set_powered(false)?;
    }
    g.timers()?.after(5000.0, |g| {
        for output in g.outputs()?.to_list()? {
            output.set_powered(true)?;
        }
        Ok(())
    })?;
    Ok(())
}
```

- **`powered`.** `false` puts the panel to sleep (DPMS) and `true` lights it again with the picture it had. A program that
  uses the wlr output power protocol switches the same power, and the request made last wins. A nested session cannot
  switch its host's monitors and leaves the panel lit.
- **`black_out`.** `true` shows only black on the output, the pointer included, while the panel stays lit; `false` shows
  the desktop again. A locked session always shows its lock screen.
- **`colour_matrix`.** A colour transform for everything the monitor shows, the lock screen included. It takes 20
  numbers: four rows (red, green, blue, alpha out) of five (red, green, blue, alpha in, then an offset). It applies
  after the [colour filter](/guides/appearance#magnifier-and-colour-filter). Empty, the default, is no transform.
  Another length is refused with `bad-value`, and a number that isn't finite with `not-finite`.

`colour_matrix` is set on the monitors of `g.host().outputs()`. This makes the whites of every monitor warmer by keeping
red, dimming green a little and blue more:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    for output in g.host().outputs()? {
        output.set_colour_matrix(&[
            1.0, 0.0, 0.0, 0.0, 0.0, //
            0.0, 0.8, 0.0, 0.0, 0.0, //
            0.0, 0.0, 0.6, 0.0, 0.0, //
            0.0, 0.0, 0.0, 1.0, 0.0,
        ])?;
    }
    Ok(())
}
```

When the plugin host stops, Gnoblin lights every monitor a plugin switched off, shows the desktop on every black one and
clears every colour transform.

## Read a monitor's frame timing

Every monitor reports how long Gnoblin takes to draw its frames and how steadily they reach the screen. `frame_times` on an
output holds the figures of the last half second in which the monitor showed new frames:

| Field             | Meaning                                                                    |
| ----------------- | -------------------------------------------------------------------------- |
| `draw_ms`         | The mean time Gnoblin took to draw a frame, in milliseconds.               |
| `draw_max_ms`     | The longest draw, in milliseconds.                                         |
| `interval_ms`     | The mean time between two frames drawn one after another, in milliseconds. |
| `interval_max_ms` | The longest of those, in milliseconds.                                     |
| `missed`          | The frames shown a refresh late since the monitor appeared.                |
| `presented`       | The frames the monitor showed since it appeared.                           |

A frame is missed when it reaches the screen more than one and a half refreshes after the frame before, although
Gnoblin started drawing it within one refresh of that frame. The first frame after a still stretch is never missed, and
a monitor whose mode states no refresh rate misses none.

A still screen draws nothing and keeps the last figures. The tree has the same numbers on the screen node as
`frame_draw_ms`, `frame_draw_max_ms`, `frame_interval_ms`, `frame_interval_max_ms`, `frame_missed_total` and
`frame_presented_total`.

To hear about every frame, set `frame_events` to `true` and listen to the output's `frame` event. This logs each frame
that missed a refresh:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    for output in g.outputs()?.to_list()? {
        output.set_frame_events(true)?;
        output
            .on_frame(|_, output, sequence, draw_ms, _interval_ms, missed, _presented_ms| {
                if missed {
                    let name = output.name().unwrap_or_default();
                    eprintln!("{name}: frame {sequence} missed a refresh ({draw_ms:.1} ms to draw)");
                }
            })?
            .keep();
    }
    Ok(())
}
```

The event comes one batch after the frame. When two frames reach the screen between batches, the plugin hears the later
one, and `sequence` says how many it skipped. A frame event is a change in every batch, so turn `frame_events` off once
the plugin has what it needs. Gnoblin turns it off when the plugin host stops.

## Read what draws a monitor

`renderer` on an output says what draws it, in the driver's own words. Gnoblin copies the values as the driver reports
them and does not shorten or interpret them. The tree has the same values on the screen node:

| Field         | Screen node property   | Meaning                                                                                    |
| ------------- | ---------------------- | ------------------------------------------------------------------------------------------ |
| `kind`        | `renderer_kind`        | `gles`, `vulkan` or `software`.                                                            |
| `api_version` | `renderer_api_version` | The graphics API version: `3.2` for OpenGL ES, `1.4.311` for Vulkan. Empty for `software`. |
| `device`      | `renderer_device`      | The device: `GL_RENDERER` for OpenGL ES, the device name for Vulkan. Empty for `software`. |
| `driver`      | `renderer_driver`      | The driver's name for itself, such as `radeonsi` or `radv`. `pixman` for `software`.       |
| `driver_info` | `renderer_driver_info` | What the driver says of its version, such as `Mesa 25.1.3`.                                |

A value the driver does not report is empty. An OpenGL ES driver names itself only through the EGL extension
`EGL_MESA_query_driver`, so `driver` is empty on a driver without it. The values change only when Gnoblin makes the
monitor's renderer again, after a GPU reset.

## Mirror or span monitors

A display presents what you choose on one or several outputs: `single` shows one workspace on one output, `mirror` copies
the first output to the others, and `span` lays one workspace over the union of the outputs, each showing a part. Gnoblin
gives every output that no display of yours presents a `single` display of its own. This spans a workspace over two
monitors:

```rust
use gnoblin::Gnoblin;
use gnoblin::std::GnoblinStdExt;
use gnoblin::std::ObjectsStdExt;
use gnoblin::std::{
    Camera2D, Display, DisplayManager, DisplayOptions, DisplaySelector, OutputMatch, OutputProfile, PresentMode,
    Viewport, ViewportOptions, Workspace, Workspaces,
};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let std = g.objects()?.std()?;
    let manager = DisplayManager::get(&std)?;
    let mut selectors = Vec::new();
    for connector in ["DP-1", "HDMI-A-1"] {
        let profile = OutputProfile::new(
            &std,
            &OutputMatch {
                connector: Some(connector.to_owned()),
                ..OutputMatch::default()
            },
        )?;
        manager.add_profile(&profile)?;
        selectors.push(DisplaySelector {
            profile: Some(profile),
            output: None,
        });
    }

    let desktop = Workspace::new(&std, "desktop")?;
    Workspaces::get(&std)?.add(&desktop)?;

    let viewport = Viewport::new_with(
        &std,
        ViewportOptions {
            content: Some(desktop),
            camera: Some(Camera2D::new(&std)?.as_scene_node()?),
            clear_color: None,
        },
    )?;
    let spanned = Display::new_with(
        &std,
        &selectors,
        DisplayOptions {
            id: None,
            mode: Some(PresentMode::Span),
            viewport: Some(viewport),
        },
    )?;
    manager.add_display(&spanned)?;
    Ok(())
}
```

The reference has every member: [OutputProfile](/reference/std/output-profile), [ProfileSettings](/reference/std/types/display#profile_settings),
[OutputPosition](/reference/std/types/display#output_position), [Display](/reference/std/display) and
[DisplayManager](/reference/std/display-manager).

To change a connected output once, without keeping a profile, call `apply` on the [Output](/reference/core/output). To
change several at once, add each change to an [OutputTransaction](/reference/core/output-transaction) and apply it: the
outputs change together or not at all.

## Next: input devices

[Input devices](/guides/input-devices) sets up your keyboard, mouse and touchpad.
