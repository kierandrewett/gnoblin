# Appearance

This page covers the light or dark preference, the wallpaper and the pointer. For how windows look, see
[Window effects](/guides/window-effects).

## Light and dark

A Gnoblin session tells applications which colour scheme you prefer. GTK 4 and libadwaita apps, Qt 6.5 and later, Chromium and
Firefox read it from the Settings portal and choose their light or dark appearance.

| Value          | Meaning                                      | A style query sees it as |
| -------------- | -------------------------------------------- | ------------------------ |
| `default`      | Leave each application to its own choice.    | `light`                  |
| `prefer-dark`  | The user prefers dark application surfaces.  | `dark`                   |
| `prefer-light` | The user prefers light application surfaces. | `light`                  |

The preference does not force every application to change: some apps use their own theme controls. Gnoblin does not pick an
application theme. It publishes your preference.

### Where the preference comes from

The `appearance` section of Gnoblin's configuration is the only source. It sets four things:

- the colour scheme,
- the accent colour,
- high contrast,
- reduced motion.

The compositor publishes the section as one settings object. The Settings portal serves that object to applications as
`org.freedesktop.appearance`, and a change reaches the applications that are already running.

Write the section in [config.kdl](/guides/configuration-files):

```kdl
// ~/.config/gnoblin/config.kdl
appearance {
    // default, prefer-dark or prefer-light.
    color-scheme "prefer-dark"
    // A named accent, or a #rrggbb colour.
    accent "teal"
    // Suppress animations and tell applications to stop animating.
    reduced-motion false
    // Tell applications to use a high-contrast theme.
    high-contrast false
}
```

Gnoblin never reads dconf, so a `gsettings set` of the colour scheme does not change the preference. Gnoblin writes dconf instead:

- When the session starts, the services role writes a dconf layer from the settings object, for the apps that read GSettings,
  such as GTK 3 apps.
- Programs that Gnoblin starts read that layer before your own dconf database, so `gsettings get` there reports the
  configuration's value even after a `gsettings set`.
- The role writes the layer again each time the settings object changes, whether the configuration reloaded or a shell set
  `gnoblin.appearance`. A program that starts after the change reads the new value. A running program sees it only if it
  watches the key.

GTK 3 apps commonly follow the GTK theme setting instead, such as Adwaita or Adwaita-dark.

### Set the preference

Set it from your shell file with `gnoblin.appearance`:

::: tabs

```typescript
import { gnoblin } from "gnoblin";

gnoblin.appearance.colorScheme = "prefer-dark";
gnoblin.appearance.accent = "#3584e4";
```

```python
from gnoblin import ColorScheme, Gnoblin

appearance = Gnoblin.get().appearance
appearance.color_scheme = ColorScheme.PREFER_DARK
appearance.accent = "#3584e4"
```

```rust
use gnoblin::{ColorScheme, Gnoblin};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let appearance = g.appearance()?;
    appearance.set_color_scheme(ColorScheme::PreferDark)?;
    appearance.set_accent("#3584e4")?;
    Ok(())
}
```

:::

| Property        | Accepts                                    | Default                           |
| --------------- | ------------------------------------------ | --------------------------------- |
| `colorScheme`   | `default`, `prefer-dark` or `prefer-light` | `default`                         |
| `accent`        | A named accent, `#rgb` or `#rrggbb`        | None: applications keep their own |
| `contrast`      | `normal` or `high`                         | `normal`                          |
| `reducedMotion` | `true` or `false`                          | `false`                           |

The named accents are `blue`, `teal`, `green`, `yellow`, `orange`, `red`, `pink`, `purple` and `slate`. A colour that is exactly a
named accent reads back as its name.

Python spells the names `color_scheme` and `reduced_motion`, and Rust has a getter and a `set_` method for each. A property reads
the value applications are told.

A write is part of the `appearance` section your shell commits:

- Gnoblin commits it with the rest of your shell's settings, and the compositor applies it at once.
- The write lasts while your shell holds it. A reload runs the file again, and a setting the file stops writing goes back to
  the configuration's.
- A session with a [`config.kdl`](/guides/configuration-files) that has an `appearance` section applies that section whole
  and ignores the shell's `appearance`, so a write has no effect while the file names the section. Take the section out of
  `config.kdl` to let the shell's writes through.
- `gnoblin.appearance.reset("color_scheme")` takes one override back without a reload.

A key binding can write the same property, so a dark mode switch is a function that flips `colorScheme`.

### React to a change

A shell hears a change of any property as the event `<property>Changed`, with the new value. A value the compositor publishes is
told once for each change, and so is every write your own shell makes:

::: tabs

```typescript
import { gnoblin } from "gnoblin";

gnoblin.appearance.on("colorSchemeChanged", (colorScheme) => {
    gnoblin.spawn(["notify-send", `Colour scheme: ${colorScheme}`]);
});
```

```python
from gnoblin import Gnoblin

gnoblin = Gnoblin.get()


def on_scheme(color_scheme):
    gnoblin.spawn(["notify-send", f"Colour scheme: {color_scheme}"])


gnoblin.appearance.on("color_scheme_changed", on_scheme)
```

```rust
use gnoblin::Gnoblin;

fn watch(g: &Gnoblin) -> gnoblin::Result<()> {
    g.appearance()?
        .on_color_scheme_changed(|g, scheme| g.log(&format!("Colour scheme: {scheme:?}")))?
        .keep();
    Ok(())
}
```

:::

### Style windows by the scheme

A style can select on the scheme, so it restyles itself when the preference changes and no code of yours runs. A style query
takes `scheme`, `dark` or `light`. This gives windows a light shadow, and a deeper one while the session prefers dark:

::: tabs

```typescript
import { ClientStyle } from "gnoblin/std";

const clients = ClientStyle.ofClients();
clients.shadows = [{ y: 8, blur: 24, color: "#00000033" }];
clients.where({ scheme: "dark" }).shadows = [{ y: 8, blur: 24, color: "#000000aa" }];
```

```python
from gnoblin.std import ClientStyle, Shadow, StyleQuery

clients = ClientStyle.of_clients()
clients.shadows = [Shadow(y=8, blur=24, color="#00000033")]
clients.where(StyleQuery(scheme="dark")).shadows = [Shadow(y=8, blur=24, color="#000000aa")]
```

```rust
use gnoblin::std::prelude::*;
use gnoblin::std::{ClientStyle, Shadow, StyleQuery};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let clients = ClientStyle::of_clients(&objects)?;
    clients.set_shadows(&[Shadow {
        y: 8.0,
        blur: 24.0,
        color: "#00000033".to_owned(),
        ..Shadow::default()
    }])?;
    let dark = StyleQuery {
        scheme: Some("dark".to_owned()),
        ..StyleQuery::default()
    };
    clients.where_(&dark)?.set_shadows(&[Shadow {
        y: 8.0,
        blur: 24.0,
        color: "#000000aa".to_owned(),
        ..Shadow::default()
    }])?;
    Ok(())
}
```

:::

`default` and `prefer-light` are both `light`, because `default` states no preference and an application with none to follow
draws light. The scheme belongs to the session, not to a window, so every window matches the same value. Another value is
refused. Gnoblin follows the preference from the first style that names `scheme`.

## Wallpaper

Gnoblin paints a solid black background behind desktop surfaces and is not a wallpaper client. The shell you run owns
wallpaper surfaces, so configure its wallpaper client with that project's instructions. Run one wallpaper client, so that
separate background surfaces do not cover each other.

To start a separate wallpaper client with the session, start it as [Autostart](/guides/autostart) describes. A systemd user
unit whose `ExecStart` is `swaybg -c "#242424"` starts `swaybg` with a solid colour. Install the command first.

When an app asks to set a wallpaper, the portal backend can show a confirmation preview. After you approve, it copies the
image to `$XDG_CONFIG_HOME/background` and updates `org.gnome.desktop.background`. Your shell still has to read those
settings and show the image.

## Pointer

Gnoblin draws the pointer from an installed cursor theme: a scalable SVG theme (`cursors_scalable` with a `metadata.json`),
a compiled Hyprcursor theme or an Xcursor theme, looked for in that order. The theme name defaults to `default`, the system
cursor theme, and the size to 24 logical pixels (1 to 256). If the named theme is not installed, Gnoblin shows the default
cursor.

Install a compiled Hyprcursor theme in `~/.local/share/icons/<theme>/` or `~/.icons/<theme>/` and select it by its installed
name. The upstream [theme guide](https://github.com/hyprwm/hyprcursor/blob/main/docs/MAKING_THEMES.md) describes the theme
files.

The theme and size apply to compositor cursors and to the cursor shown while an app launches, and animated frames keep their
hotspots and timing. If a shape is missing from one kind of theme, Gnoblin tries the next. An application that supplies its
own cursor surface keeps drawing it.

![The pointer visible while Fuzzel searches for Firefox](../images/gnoblin-waybar-launcher.png)
