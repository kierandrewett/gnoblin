# Appearance

This page covers the light or dark preference, themes, the pointer, the magnifier and colour filters, the wallpaper and the
night light. For how windows look, see [Window effects](/guides/window-effects).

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
    gtk-theme "adw-gtk3"
    icon-theme "Papirus"
    radius 10
}
```

| Setting          | Accepted values                          | Default                                 |
| ---------------- | ---------------------------------------- | --------------------------------------- |
| `color-scheme`   | `default`, `prefer-dark`, `prefer-light` | `default`                               |
| `accent`         | A named accent, `#rgb` or `#rrggbb`      | none: applications keep their own       |
| `reduced-motion` | `true`, `false`                          | `false`                                 |
| `high-contrast`  | `true`, `false`                          | `false`                                 |
| `gtk-theme`      | A GTK theme name                         | `Adwaita`                               |
| `icon-theme`     | An icon theme name                       | `Adwaita`                               |
| `radius`         | Points, `0` to `64`                      | none: each bundled plugin keeps its own |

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
- `gtk-theme`: the theme GTK 3 applications load. GTK 3 has no colour-scheme setting and ships no dark theme of its
  own. A session that prefers dark asks GTK 3 for the dark variant of this theme instead, so the stock Adwaita turns
  dark. GTK 4 and libadwaita apps follow `color-scheme` and ignore it.
- `icon-theme`: the icon theme applications load, such as `Papirus` or `breeze`. It must be installed.
- `radius`: the corner radius of the cards and menus the bundled plugins draw. Their smaller parts, such as a menu row,
  keep their proportion to it. The dialogs round at most 24 points.

The bundled plugins also draw with your `accent`, in the exact colour you wrote rather than the nearest named accent:

- the launcher's entry ring and the edge of a notification toast;
- the picked row of the window menu and the power menu, and the picked button of an alert;
- a titlebar button under the pointer, and the primary button of a dialog.

Without an `accent`, they keep their own colours. `dialogs.style` sets its own accent and radius for the dialogs, which
win over these.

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

GTK 3 apps follow the GTK theme instead. They read the dark preference from a GTK `settings.ini` the services role
writes beside the dconf layer, and they read it only when they start. Your own `~/.config/gtk-3.0/settings.ini` wins over
it.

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

Two read-only properties are for plugins that draw:

- `accent_colour` is the accent as `#rrggbb`: the exact colour of `accent`, a named accent as its colour. It is empty
  while no accent is set.
- `corner_radius` is `radius`, or `-1` while none is set.

Each tells its change, as `on_accent_colour_changed` and `on_corner_radius_changed`. This draws with the accent, or a
colour of its own without one:

```rust
use gnoblin::Gnoblin;

fn accent(g: &Gnoblin) -> gnoblin::Result<String> {
    let colour = g.appearance()?.accent_colour()?;
    Ok(if colour.is_empty() { "#3584e4".to_owned() } else { colour })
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

A theme file over its size limit is skipped the same way, and the log names it. The limit is 16 MiB for an Xcursor file
and 1 MiB for a scalable or Hyprcursor file.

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

The bundled `wallpaper` plugin paints a picture or a colour under the windows of each monitor. It is off until
`config.kdl` has a `wallpaper` block. Saving the file applies a change at once:

```kdl
// ~/.config/gnoblin/config.kdl
wallpaper {
    image "~/Pictures/hills.jpg"
    mode "fill"
    colour "#1e1e2e"
    output "HDMI-A-1" {
        image "~/Pictures/tile.png"
        mode "tile"
    }
}
```

| Setting  | Accepted values                                          | Default                |
| -------- | -------------------------------------------------------- | ---------------------- |
| `image`  | A path to a PNG, JPEG or WebP file; `~/` is your home    | none: the colour alone |
| `mode`   | `fill`, `fit`, `centre`, `tile`                          | `fill`                 |
| `colour` | `#rgb` or `#rrggbb`                                      | `#000000`              |
| `output` | A monitor's name, then its own `image`, `mode`, `colour` | none                   |

The modes:

- `fill` scales the picture to cover the whole monitor and keeps its shape. The edges that don't fit are cut off equally
  on both sides.
- `fit` scales the picture to fit inside the monitor and keeps its shape. The colour shows around it.
- `centre` shows the picture at its own size in the middle. The colour shows around a smaller picture, and a larger one is
  cut off.
- `tile` repeats the picture at its own size from the top-left corner.

An `output` entry changes the look of one monitor, named as `gnoblinctl output list` shows it (`DP-1`). The keys it
leaves out come from the block. `image ""` in an entry shows the colour alone on that monitor. You can also write the
keys as properties: `output "DP-2" colour="#202020" image=""`.

The picture is made at the monitor's own resolution, and again when a monitor is added, moved, or changes its resolution
or scale. If the file can't be read, the log names the file and the error, and that monitor shows the colour.

The plugin draws over a wallpaper client such as `swaybg`, because its picture sits just above the background layer. Run
either the plugin or a client. To use a client, leave out the `wallpaper` block and start the client with the session as
[Autostart](/guides/autostart) describes:

```kdl
autostart {
    swaybg {
        command "swaybg" "--color" "#242424"
    }
}
```

Without either, the background is black.

When an app asks to set a wallpaper, the portal backend can show a confirmation preview. After you approve, it copies the
image to `$XDG_CONFIG_HOME/background` and updates `org.gnome.desktop.background`. The `wallpaper` plugin doesn't read
those settings: write the path in its block. A wallpaper client that reads them shows the image.

## Night light

The bundled `night-light` plugin makes the colours of every monitor warmer at night. It is off until `config.kdl` has a
`night-light` block:

```kdl
// ~/.config/gnoblin/config.kdl
night-light {
    temperature 4000
    from "21:00"
    to "07:00"
    transition 30
}
```

| Setting           | Accepted values                                | Default              |
| ----------------- | ---------------------------------------------- | -------------------- |
| `temperature`     | The night's white in kelvin, `1000` to `10000` | `4000`               |
| `day-temperature` | The day's white in kelvin, `1000` to `10000`   | `6500`               |
| `from`, `to`      | Local times as `"HH:MM"`, 24-hour              | `"20:00"`, `"07:00"` |
| `latitude`        | Degrees, `-90` to `90`; north is positive      | none                 |
| `longitude`       | Degrees, `-180` to `180`; east is positive     | none                 |
| `transition`      | Minutes, `0` to `720`                          | `30`                 |

With `latitude` and `longitude` instead of `from` and `to`, the night runs from sunset to sunrise at that place, worked
out each day. Where the sun doesn't set, there is no night; where it doesn't rise, it is night all day.

The night fades in over `transition` minutes after it starts and fades out over `transition` minutes before it ends.
`transition 0` switches at once. The day's white is your monitor's own colours, so by day the plugin changes nothing.
A lower `temperature` is warmer: `3400` is about a halogen lamp and `2700` a household bulb.

The plugin reads the local time in the session's time zone, as the lock screen's clock does.

- It checks the time every ten seconds and when a monitor is added. Saving the file applies a change at once.
- The warmer colours apply on the lock screen too, after any [colour filter](#magnifier-and-colour-filter).
- Turning the plugin off, or removing its block, gives every monitor its own colours back.
- Plugins can set the same transform through the monitor's
  [`colour_matrix`](/guides/monitors#switch-a-monitor-off-from-a-plugin).

## Next: autostart

[Autostart](/guides/autostart) starts your bar, wallpaper and other programs when you log in.
