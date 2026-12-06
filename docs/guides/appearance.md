# Appearance

This page covers the light or dark preference, the pointer, the magnifier and colour filters, and the wallpaper. For how
windows look, see [Window effects](/guides/window-effects).

## Light and dark

A Gnoblin session tells applications which colour scheme you prefer. GTK 4 and libadwaita apps, Qt 6.5 and later, Chromium and
Firefox read it from the Settings portal and choose their light or dark appearance.

The `appearance` section of [config.kdl](/guides/configuration-files) sets it. The configured colour scheme and accent reach
apps from the moment the session starts. Saving the file applies a change at once, and it reaches the applications that are
already running:

```kdl
// ~/.config/gnoblin/config.kdl
appearance {
    color-scheme "prefer-dark"
    accent "teal"
    reduced-motion false
    high-contrast false
}
```

| Setting          | Accepted values                          | Default                           |
| ---------------- | ---------------------------------------- | --------------------------------- |
| `color-scheme`   | `default`, `prefer-dark`, `prefer-light` | `default`                         |
| `accent`         | A named accent, `#rgb` or `#rrggbb`      | none: applications keep their own |
| `reduced-motion` | `true`, `false`                          | `false`                           |
| `high-contrast`  | `true`, `false`                          | `false`                           |

The colour schemes:

| Value          | Meaning                                      | A style query sees it as |
| -------------- | -------------------------------------------- | ------------------------ |
| `default`      | Leave each application to its own choice.    | `light`                  |
| `prefer-dark`  | The user prefers dark application surfaces.  | `dark`                   |
| `prefer-light` | The user prefers light application surfaces. | `light`                  |

The other settings:

- `accent`: the named accents are `blue`, `teal`, `green`, `yellow`, `orange`, `red`, `pink`, `purple` and `slate`. A hex
  colour is published as the nearest named accent, because GTK takes only names.
- `reduced-motion`: makes every Gnoblin animation instant and tells applications to stop animating. See
  [Animations](/guides/animations).
- `high-contrast`: tells applications to use a high-contrast theme.

The preference does not force every application to change: some apps use their own theme controls. Gnoblin does not pick an
application theme. It publishes your preference.

### How applications hear it

The compositor publishes the section as one settings object. The Settings portal serves that object to applications as
`org.freedesktop.appearance`.

Gnoblin never reads dconf, so a `gsettings set` of the colour scheme does not change the preference. Gnoblin writes dconf instead:

- When the session starts, the services role writes a dconf layer from the settings object, for the apps that read GSettings,
  such as GTK 3 apps.
- Programs that Gnoblin starts read that layer before your own dconf database, so `gsettings get` there reports the
  configuration's value even after a `gsettings set`.
- The role writes the layer again each time the settings object changes. A program that starts after the change reads the
  new value. A running program sees it only if it watches the key.

GTK 3 apps commonly follow the GTK theme setting instead, such as Adwaita or Adwaita-dark.

### Set the preference from a plugin

A [plugin](/write-a-plugin) can write the same preference:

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

Each property has a getter and a `set_` method, and reads the value applications are told. A colour that is exactly a named
accent reads back as its name.

- The write applies at once, and lasts while the plugin holds it. A reload runs the plugin again, and a setting it stops
  writing goes back to the configuration's.
- A `config.kdl` that has an `appearance` section wins: the session applies that section whole and ignores the plugin's
  writes. Take the section out of `config.kdl` to let the plugin's writes through.

A plugin hears a change of the colour scheme with `on_color_scheme_changed`:

```rust
use gnoblin::Gnoblin;

fn watch(g: &Gnoblin) -> gnoblin::Result<()> {
    g.appearance()?
        .on_color_scheme_changed(|g, scheme| g.log(&format!("Colour scheme: {scheme:?}")))?
        .keep();
    Ok(())
}
```

### Style windows by the scheme

A style can select on the scheme, so it restyles itself when the preference changes and no code of yours runs. A style query
takes `scheme`, `dark` or `light`. This gives windows a light shadow, and a deeper one while the session prefers dark:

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

`default` and `prefer-light` are both `light`, because `default` states no preference and an application with none to follow
draws light. The scheme belongs to the session, not to a window, so every window matches the same value. Another value is
refused. Gnoblin follows the preference from the first style that names `scheme`.

## Cursor theme and size

The `cursor` section picks the pointer's theme and size. Saving the file applies it at once:

```kdl
// ~/.config/gnoblin/config.kdl
cursor {
    theme "Adwaita"
    size 32
    providers "kde-gnome-svg" "hyprcursor" "xcursor"
}
```

| Setting     | Accepted values                                                               | Default                                |
| ----------- | ----------------------------------------------------------------------------- | -------------------------------------- |
| `theme`     | The name of an installed cursor theme                                         | `default`, the system cursor theme     |
| `size`      | `1` to `256` logical pixels                                                   | `24`                                   |
| `providers` | A list of `kde-gnome-svg`, `hyprcursor` and `xcursor`, in the order to search | `kde-gnome-svg` `hyprcursor` `xcursor` |

The kinds of theme `providers` names:

- `kde-gnome-svg`: a scalable SVG theme, `cursors_scalable` with a `metadata.json`.
- `hyprcursor`: a compiled Hyprcursor theme.
- `xcursor`: an Xcursor theme, with the themes it inherits from its `index.theme`.

If a shape is missing from one kind of theme, Gnoblin tries the next in the list, and the built-in arrow is the last resort.
A theme name that is not installed shows the default cursor. The theme name is the name of its directory in
`~/.local/share/icons/`, `~/.icons/` or `/usr/share/icons/`.

Install a compiled Hyprcursor theme in `~/.local/share/icons/<theme>/` or `~/.icons/<theme>/` and select it by its installed
name. The upstream [theme guide](https://github.com/hyprwm/hyprcursor/blob/main/docs/MAKING_THEMES.md) describes the theme
files.

The theme and size apply to compositor cursors and to the cursor shown while an app launches, and animated frames keep their
hotspots and timing. An application that supplies its own cursor surface keeps drawing it.

![The pointer visible while Fuzzel searches for Firefox](../images/gnoblin-waybar-launcher.png)

## Magnifier and colour filter

The `accessibility` section turns on a magnifier and a colour filter for every monitor. Both are off by default, and saving
the file applies them at once:

```kdl
// ~/.config/gnoblin/config.kdl
accessibility {
    magnifier true
    magnifier-zoom 2.5
    colour-filter "greyscale"
}
```

| Setting          | Accepted values                                                           | Default |
| ---------------- | ------------------------------------------------------------------------- | ------- |
| `magnifier`      | `true`, `false`                                                           | `false` |
| `magnifier-zoom` | A number from `1` (no zoom) to `32`                                       | `2`     |
| `colour-filter`  | `none`, `invert`, `greyscale`, `protanopia`, `deuteranopia`, `tritanopia` | `none`  |

- `magnifier` shows a magnified view of each monitor, centred on the pointer while it is on that monitor, at
  `magnifier-zoom` times.
- `colour-filter` changes the colours of every monitor:
    - `none` leaves colours unchanged.
    - `invert` inverts each colour.
    - `greyscale` shows each colour as its brightness.
    - `protanopia`, `deuteranopia` and `tritanopia` show the screen as a person with no working red, green or blue cones
      sees it. They simulate that vision, for checking a design; they do not correct it.

Keyboard accessibility, such as Sticky Keys and Slow Keys, is in the `input` section; see
[Input devices](/guides/input-devices#keyboard-accessibility).

## Wallpaper

Gnoblin paints a solid black background behind desktop surfaces and is not a wallpaper client. Run one wallpaper client, so
that separate background surfaces do not cover each other, and start it with the session as [Autostart](/guides/autostart)
describes:

```kdl
autostart {
    wallpaper {
        command "swaybg" "--color" "#242424"
    }
}
```

When an app asks to set a wallpaper, the portal backend can show a confirmation preview. After you approve, it copies the
image to `$XDG_CONFIG_HOME/background` and updates `org.gnome.desktop.background`. Your wallpaper client has to read those
settings and show the image.

## Next: autostart

[Autostart](/guides/autostart) starts your bar, wallpaper and other programs when you log in.
