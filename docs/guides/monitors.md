# Monitors

A monitor's mode, scale, rotation, position and power are the settings of an output profile. A profile selects the hardware
with a match, and the shell applies it whenever that monitor is connected, so it survives unplugging and hotplug. Put the
profiles in your [shell file](/guides/configuration-files).

## Set up a monitor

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
use gnoblin_core::{self as gnoblin, Gnoblin};
use gnoblin_std::GnoblinStdExt;
use gnoblin_std::ObjectsStdExt;
use gnoblin_std::{
    DisplayManager, OutputMatch, OutputPosition, OutputProfile, OutputProfileOptions, PositionKind, ProfileSettings,
};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin_std::Result<()> {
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
use gnoblin_core::{self as gnoblin, Gnoblin};
use gnoblin_std::GnoblinStdExt;
use gnoblin_std::ObjectsStdExt;
use gnoblin_std::{
    Camera2D, Display, DisplayManager, DisplayOptions, DisplaySelector, OutputMatch, OutputProfile, PresentMode,
    Viewport, ViewportOptions, Workspace, Workspaces,
};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin_std::Result<()> {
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
