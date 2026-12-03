# Monitors

A monitor's mode, scale, rotation, position and power are the settings of an output. There are two places to set them.

- An `output` section in [config.kdl](/guides/configuration-files) is plain settings, one section for each connector.
- An output profile in your [shell file](/guides/configuration-files) is code. It selects the hardware with a match, and it
  can place one monitor against another.

Either way the settings apply whenever the monitor is connected, so they survive unplugging and hotplug. Use one of the two
for a given monitor.

## Set a monitor in config.kdl

This puts a 3440x1440 monitor at the origin at 144 Hz with a scale of 1.25, and a second monitor to its right:

```kdl
// ~/.config/gnoblin/config.kdl

// One section for each connector. `gnoblinctl output list` prints the names.
output "DP-1" {
    // The video mode: preferred, WIDTHxHEIGHT, or WIDTHxHEIGHT@HERTZ.
    mode "3440x1440@144"
    // 0.5 to 4. It wins over monitors.global-scale for this output.
    scale 1.25
    // Both x and y, in logical pixels. Leave it out and the output follows the row of outputs.
    position x=0 y=0
}

output "HDMI-A-1" {
    // The monitor's own preferred mode.
    mode "preferred"
    // 3440 / 1.25 = 2752 logical pixels from the left, which is the right edge of DP-1.
    position x=2752 y=0
}

// Every output that has no scale of its own starts at this integer scale.
monitors {
    global-scale 2
}
```

| Setting       | Values                                                                       | Default                 |
| ------------- | ---------------------------------------------------------------------------- | ----------------------- |
| `mode`        | `preferred`, `WIDTHxHEIGHT`, or `WIDTHxHEIGHT@HERTZ` such as `3440x1440@144` | the monitor's preferred |
| `scale`       | 0.5 to 4                                                                     | the backend's           |
| `supersample` | 1 to 16; 1, 2 and 4 are recommended                                          | 1                       |
| `transform`   | `normal` is the only one drawn; the other seven names are refused, see below | `normal`                |
| `position`    | `x=` and `y=`, whole numbers; give both or neither                           | follows the row         |
| `enabled`     | `true`, `false`                                                              | `true`                  |
| `mirror-of`   | Another connector's name; an empty string stops mirroring                    | none                    |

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
    1. A section its own monitor cannot take, such as a rotation or a mode the monitor cannot drive, is left out.
    2. The other sections are tried together with the global scale, so sections placed against each other still move
       together.
    3. If they are refused too, they are taken one at a time in connector order. Each one that fits beside the ones taken
       before it is applied.
    4. A section left out in step 3 is tried once more on its own, at the scale each output really has. A global scale the
       monitor refuses, as a nested session's window keeps the scale its host gives it, does not hold back a position. A
       section left out in step 1 stays out.

    Each section still left out is logged with the connector and the setting. If no section applies, the global scale is
    applied on its own.

- **Global scale.** `monitors.global-scale` moves every output that has no scale of its own. An output has one when a
  section gives it a scale, or when you set one with `gnoblinctl output call ID apply`, a shell's `screen.apply` or a
  `zwlr_output_management_v1` tool such as `wlr-randr`. An output whose section with a scale is refused follows the global
  scale.
- **Other tools.** Tools that use `zwlr_output_management_v1`, such as `wlr-randr` and `kanshi`, see new positions and
  outputs turned on, off or mirrored when a section applies.
- **Going back.** A setting you delete from `config.kdl`, or a whole section, goes back to its default on the next reload,
  for every monitor that has been on that connector, including one plugged in again later. An output the file never names
  keeps what you set with `gnoblinctl output call ID apply`.
- **Rotation.** The renderers draw an output upright only. A section with `transform` set to anything but `normal` is refused
  whole, scale and position included, and `gnoblinctl config validate` warns at the line that wrote it.

## Set up a monitor in the shell

This puts a 3440x1440 monitor at the origin at 144 Hz with a scale of 1.25, and a second monitor to its right, aligned at
the top:

::: tabs

```typescript
import { DisplayManager, OutputMatch, OutputPosition, OutputProfile, ProfileSettings } from "gnoblin/std";

const manager = DisplayManager.get();
const main = new OutputProfile(new OutputMatch({ connector: "DP-1" }), {
    settings: new ProfileSettings({
        mode: "3440x1440@144",
        scale: 1.25,
        position: new OutputPosition({ kind: "absolute", x: 0, y: 0 }),
    }),
});
const side = new OutputProfile(new OutputMatch({ connector: "HDMI-A-1" }), {
    settings: new ProfileSettings({
        mode: "preferred",
        position: new OutputPosition({ kind: "right_of", profile: main, align: "top" }),
    }),
});
manager.addProfile(main);
manager.addProfile(side);
```

```python
from gnoblin.std import (
    DisplayManager,
    OutputMatch,
    OutputPosition,
    OutputProfile,
    PositionKind,
    ProfileSettings,
)

manager = DisplayManager.get()
main = OutputProfile(
    OutputMatch(connector="DP-1"),
    settings=ProfileSettings(
        mode="3440x1440@144",
        scale=1.25,
        position=OutputPosition(PositionKind.ABSOLUTE, x=0, y=0),
    ),
)
side = OutputProfile(
    OutputMatch(connector="HDMI-A-1"),
    settings=ProfileSettings(
        mode="preferred",
        position=OutputPosition(PositionKind.RIGHT_OF, profile=main, align="top"),
    ),
)
manager.add_profile(main)
manager.add_profile(side)
```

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

:::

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

## Mirror or span monitors

A display presents what you choose on one or several outputs: `single` shows one workspace on one output, `mirror` copies
the first output to the others, and `span` lays one workspace over the union of the outputs, each showing a part. Gnoblin
gives every output that no display of yours presents a `single` display of its own. This spans a workspace over two
monitors:

::: tabs

```typescript
import {
    Camera2D,
    Display,
    DisplayManager,
    DisplaySelector,
    OutputMatch,
    OutputProfile,
    Viewport,
    Workspace,
    Workspaces,
} from "gnoblin/std";

const manager = DisplayManager.get();
const main = new OutputProfile(new OutputMatch({ connector: "DP-1" }));
const side = new OutputProfile(new OutputMatch({ connector: "HDMI-A-1" }));
manager.addProfile(main);
manager.addProfile(side);

const desktop = new Workspace("desktop");
Workspaces.get().add(desktop);

const spanned = new Display([new DisplaySelector({ profile: main }), new DisplaySelector({ profile: side })], {
    mode: "span",
    viewport: new Viewport({ content: desktop, camera: new Camera2D() }),
});
manager.addDisplay(spanned);
```

```python
from gnoblin.std import (
    Camera2D,
    Display,
    DisplayManager,
    DisplaySelector,
    OutputMatch,
    OutputProfile,
    PresentMode,
    Viewport,
    Workspace,
    Workspaces,
)

manager = DisplayManager.get()
main = OutputProfile(OutputMatch(connector="DP-1"))
side = OutputProfile(OutputMatch(connector="HDMI-A-1"))
manager.add_profile(main)
manager.add_profile(side)

desktop = Workspace("desktop")
Workspaces.get().add(desktop)

spanned = Display(
    [DisplaySelector(profile=main), DisplaySelector(profile=side)],
    mode=PresentMode.SPAN,
    viewport=Viewport(content=desktop, camera=Camera2D()),
)
manager.add_display(spanned)
```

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

:::

The reference has every member: [OutputProfile](/reference/std/output-profile), [ProfileSettings](/reference/std/types/display#profile_settings),
[OutputPosition](/reference/std/types/display#output_position), [Display](/reference/std/display) and
[DisplayManager](/reference/std/display-manager). To change a connected output once, without keeping a profile, call `apply`
on the [Output](/reference/core/output).
