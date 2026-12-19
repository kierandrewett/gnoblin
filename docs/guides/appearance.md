# Appearance

This page sets how applications and the desktop look: light or dark, the accent colour, the pointer, the magnifier and
colour filters, the wallpaper and the night light. Each section is a block of
[config.kdl](/guides/configuration-files), and saving the file applies it at once. For how windows look, see
[Window effects](/guides/window-effects).

## Light and dark

The `appearance` block tells applications whether you prefer light or dark, which accent colour to use and which themes to
load. This makes applications dark, with a teal accent:

```kdl
// ~/.config/gnoblin/config.kdl
appearance {
    color-scheme "prefer-dark"
    accent "teal"
    radius 12
}
```

![Text Editor drawn dark, with the window menu open and its picked row in teal](../images/gnoblin-appearance-dark-teal.png)

Every setting is optional:

| Setting          | Accepted values                                 | Default                           | Effect                                                   |
| ---------------- | ----------------------------------------------- | --------------------------------- | -------------------------------------------------------- |
| `color-scheme`   | `default`, `prefer-dark` or `prefer-light`      | `default`                         | Whether applications draw light or dark                  |
| `accent`         | A named accent, or a colour as `#rgb`/`#rrggbb` | none: applications keep their own | The highlight colour of applications and bundled plugins |
| `reduced-motion` | `true` or `false`                               | `false`                           | Tells applications to stop animating                     |
| `high-contrast`  | `true` or `false`                               | `false`                           | Asks applications for a high-contrast theme              |
| `gtk-theme`      | The name of an installed GTK theme              | `Adwaita`                         | The theme GTK 3 applications load                        |
| `icon-theme`     | The name of an installed icon theme             | `Adwaita`                         | The icons applications load                              |
| `radius`         | A whole number of points, `0` to `64`           | none: each plugin keeps its own   | The corner radius of the bundled plugins' cards, menus   |

The colour schemes:

| Value          | Effect                                                              |
| -------------- | ------------------------------------------------------------------- |
| `default`      | No preference: each application keeps its own choice, usually light |
| `prefer-dark`  | Applications that follow the preference draw dark                   |
| `prefer-light` | Applications that follow the preference draw light                  |

The named accents are `blue`, `teal`, `green`, `yellow`, `orange`, `red`, `pink`, `purple` and `slate`. Applications
are told a named accent, so a hex colour reaches them as the nearest name.

The bundled plugins draw with the exact colour you wrote. Without an `accent` they keep their own colours, and
`dialogs.style` in [Dialogs](/guides/dialogs) can give the dialogs an accent and radius of their own. The accent shows
on:

- the launcher's entry ring and the edge of a notification toast;
- the picked row of the window menu and the power menu, and the picked button of an alert;
- a titlebar button under the pointer, and the primary button of a dialog.

`radius` rounds the cards and menus of the bundled plugins; their smaller parts, such as a menu row, keep their
proportion to it. Dialogs round at most 24 points. `reduced-motion` also makes Gnoblin's own animations instant: see
[Animations](/guides/animations).

### How applications hear it

GTK 4, libadwaita, Qt, Chromium and Firefox read the colour scheme, accent, contrast and reduced motion from the
Settings portal. They follow a change at once, while they run. Some applications have a theme setting of their own,
which wins over the preference.

GTK 3 applications have no colour-scheme setting. They load `gtk-theme`, and its dark variant while the session prefers
dark, so the stock Adwaita turns dark. They read the theme only when they start: restart one to see a change. Your own
`~/.config/gtk-3.0/settings.ini` wins over what Gnoblin tells them.

`icon-theme` must name an installed theme, such as `Papirus` or `breeze`. Find the names in `/usr/share/icons/` and
`~/.local/share/icons/`.

::: details GSettings and dconf

Gnoblin does not read dconf, so `gsettings set org.gnome.desktop.interface color-scheme` does not change the
preference. Set `color-scheme` in `config.kdl` instead.

Programs that Gnoblin starts read the `appearance` values from a dconf layer that sits in front of your own dconf
database. There `gsettings get` reports the configuration's value, even after a `gsettings set`. The layer is written
again after each change: a program that starts later reads the new value, and a running program sees it only if it
watches the key.

:::

### Set the preference from a plugin

A [plugin](/write-a-plugin) reads and writes the same preference through `g.appearance()`. This plugin turns dark mode
on with a teal accent when it starts:

```rust
use gnoblin::{ColorScheme, Gnoblin};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let appearance = g.appearance()?;
    appearance.set_color_scheme(ColorScheme::PreferDark)?;
    appearance.set_accent("teal")?;
    Ok(())
}
```

A write applies at once and tells running applications. It lasts while the plugin writes it: a reload runs the plugin
again, and a setting the new run leaves alone goes back to the configuration's value.

An `appearance` block in `config.kdl` wins over every plugin. The session applies that block whole and ignores the
plugin's writes, so take the block out of `config.kdl` to let a plugin set the preference.

| Member           | Reads or writes                                                          |
| ---------------- | ------------------------------------------------------------------------ |
| `color_scheme`   | `color-scheme`, as `ColorScheme::Default`, `PreferDark` or `PreferLight` |
| `accent`         | `accent`: a named accent, or a colour that reads back as `#rrggbb`       |
| `contrast`       | `high-contrast`, as `ContrastLevel::Normal` or `High`                    |
| `reduced_motion` | `reduced-motion`                                                         |
| `accent_colour`  | Read-only: the accent as `#rrggbb`, empty while none is set              |
| `corner_radius`  | Read-only: `radius`, or `-1` while none is set                           |
| `reset(name)`    | Takes back the plugin's write of one setting                             |

Each property has a getter, a `set_` method for the writable ones and an `on_<property>_changed` listener. The
[Appearance reference](/reference/core/appearance) lists every member, and
[its types](/reference/core/types/appearance) the values.

This plugin logs each change of the colour scheme, for example to restyle something it draws:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    g.appearance()?
        .on_color_scheme_changed(|g, scheme| g.log(&format!("Colour scheme: {scheme:?}")))?
        .keep();
    Ok(())
}
```

A plugin that draws its own cards uses `accent_colour` with a colour of its own when none is set:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let colour = g.appearance()?.accent_colour()?;
    let accent = if colour.is_empty() { "#3584e4".to_owned() } else { colour };
    g.log(&format!("Drawing with {accent}"));
    Ok(())
}
```

### Style windows by the scheme

A [window style](/guides/window-effects) can select on the colour scheme, so it restyles itself when the preference
changes and no code of yours runs. This gives windows a light shadow, and a deeper one while the session prefers dark:

```rust
use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{ClientStyle, Shadow, StyleQuery};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let clients = ClientStyle::of_clients(&objects)?;
    // Every window.
    clients.set_shadows(&[Shadow {
        y: 8.0,
        blur: 24.0,
        color: "#00000033".to_owned(),
        ..Shadow::default()
    }])?;
    // Every window, while the session prefers dark.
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

`scheme` takes `dark` or `light`, and any other value is refused:

- `prefer-dark` matches `dark`.
- `prefer-light` and `default` match `light`, because an application with no preference to follow draws light.

The scheme belongs to the session, so every window matches the same value. The
[StyleQuery reference](/reference/std/types/style#style_query) lists the other fields.

## Cursor theme and size

The `cursor` block picks the pointer's theme and size:

```kdl
// ~/.config/gnoblin/config.kdl
cursor {
    theme "Adwaita"
    size 48
}
```

![The text cursor at size 48 over Text Editor](../images/gnoblin-cursor-size-48.png)

| Setting     | Accepted values                                                               | Default                                | Effect                              |
| ----------- | ----------------------------------------------------------------------------- | -------------------------------------- | ----------------------------------- |
| `theme`     | The name of an installed cursor theme                                         | `default`, the system's cursor theme   | The pictures the pointer uses       |
| `size`      | A whole number of logical pixels, `1` to `256`                                | `24`                                   | How big the pointer is              |
| `providers` | A list of `kde-gnome-svg`, `hyprcursor` and `xcursor`, in the order to search | `kde-gnome-svg` `hyprcursor` `xcursor` | Which kinds of theme files are read |

A theme's name is the name of its directory in `~/.local/share/icons/`, `~/.icons/` or `/usr/share/icons/`. A name that
is not installed shows the default cursor.

The theme and size apply to the cursors Gnoblin draws and to the cursor shown while an application starts, and
animated cursors keep their timing. An application that draws its own cursor keeps it.

### Theme formats

`providers` names the kinds of theme to try, in order:

- `kde-gnome-svg`: a scalable SVG theme, `cursors_scalable` with a `metadata.json`.
- `hyprcursor`: a compiled Hyprcursor theme. Its [theme guide](https://github.com/hyprwm/hyprcursor/blob/main/docs/MAKING_THEMES.md)
  describes the files.
- `xcursor`: an Xcursor theme, with the themes it inherits from its `index.theme`.

When a shape is missing from one kind of theme, Gnoblin tries the next in the list, and the built-in arrow is the last
resort. A theme file over its size limit is skipped the same way, and the log names it: 16 MiB for an Xcursor file, and
1 MiB for a scalable or Hyprcursor file.

## Magnifier and colour filter

The `accessibility` block turns on a magnifier and a colour filter for every monitor. This shows the screen in shades of
grey:

```kdl
// ~/.config/gnoblin/config.kdl
accessibility {
    colour-filter "greyscale"
}
```

![Firefox and Text Editor side by side, with the desktop and the dock in shades of grey](../images/gnoblin-colour-filter-greyscale.png)

| Setting          | Accepted values                                                             | Default | Effect                                                      |
| ---------------- | --------------------------------------------------------------------------- | ------- | ----------------------------------------------------------- |
| `magnifier`      | `true` or `false`                                                           | `false` | Magnifies each monitor around the pointer while it is there |
| `magnifier-zoom` | A number from `1` (no zoom) to `32`                                         | `2`     | How many times the magnifier enlarges                       |
| `colour-filter`  | `none`, `invert`, `greyscale`, `protanopia`, `deuteranopia` or `tritanopia` | `none`  | Changes the colours of every monitor                        |

The colour filters:

| Value          | Effect                                                           |
| -------------- | ---------------------------------------------------------------- |
| `none`         | Colours are unchanged                                            |
| `invert`       | Each colour is inverted                                          |
| `greyscale`    | Each colour shows as its brightness                              |
| `protanopia`   | Shows the screen as a person with no working red cones sees it   |
| `deuteranopia` | Shows the screen as a person with no working green cones sees it |
| `tritanopia`   | Shows the screen as a person with no working blue cones sees it  |

The last three simulate that vision, to check a design; they do not correct it.

Keyboard accessibility, such as Sticky Keys and Slow Keys, is in the `input` block: see
[Input devices](/guides/input-devices#keyboard-accessibility).

## Wallpaper

The bundled `wallpaper` plugin paints a picture or a colour under the windows of each monitor. It is off until
`config.kdl` has a `wallpaper` block. This fits a square picture to the screen, with a colour on each side:

```kdl
// ~/.config/gnoblin/config.kdl
wallpaper {
    image "~/Pictures/square.jpg"
    mode "fit"
    colour "#241f31"
}
```

![A square picture in the middle of the screen, between the top bar and the dock, with a dark purple colour either side](../images/gnoblin-wallpaper-fit.png)

| Setting  | Accepted values                                          | Default                | Effect                                |
| -------- | -------------------------------------------------------- | ---------------------- | ------------------------------------- |
| `image`  | A path to a PNG, JPEG or WebP file; `~/` is your home    | none: the colour alone | The picture                           |
| `mode`   | `fill`, `fit`, `centre` or `tile`                        | `fill`                 | How the picture covers the monitor    |
| `colour` | `#rgb` or `#rrggbb`                                      | `#000000`              | What shows where the picture does not |
| `output` | A monitor's name, then its own `image`, `mode`, `colour` | none                   | A different look for one monitor      |

The modes:

| Value    | Effect                                                                                        |
| -------- | --------------------------------------------------------------------------------------------- |
| `fill`   | Scales the picture to cover the monitor, keeping its shape; the edges that do not fit are cut |
| `fit`    | Scales the picture to fit inside the monitor, keeping its shape; the colour shows around it   |
| `centre` | Shows the picture at its own size in the middle; the colour shows around a smaller one        |
| `tile`   | Repeats the picture at its own size from the top-left corner                                  |

The picture is made at the monitor's own resolution, and again when a monitor is added, moved, or changes its
resolution or scale. If the file cannot be read, the log names the file and the error, and that monitor shows the
colour.

### One monitor's own wallpaper

An `output` entry gives one monitor its own look. Name the monitor as `gnoblinctl output list` shows it, such as
`HDMI-A-1`; the keys the entry leaves out come from the block:

```kdl
// ~/.config/gnoblin/config.kdl
wallpaper {
    image "~/Pictures/hills.jpg"
    output "HDMI-A-1" {
        image "~/Pictures/tile.png"
        mode "tile"
    }
    // The colour alone on this monitor.
    output "DP-2" colour="#202020" image=""
}
```

### A wallpaper program instead

The plugin draws over a wallpaper program such as `swaybg`, so run one or the other. To use a program, leave out the
`wallpaper` block and start the program with the session, as [Autostart](/guides/autostart) describes:

```kdl
// ~/.config/gnoblin/config.kdl
autostart {
    swaybg {
        command "swaybg" "--color" "#242424"
    }
}
```

Without either, the background is black.

::: details Applications that set the wallpaper

When an application asks to set the wallpaper, the portal can show a preview to confirm. After you approve, it copies
the picture to `$XDG_CONFIG_HOME/background` and updates `org.gnome.desktop.background`. The `wallpaper` plugin does not
read those settings, so write the path in its block. A wallpaper program that reads them shows the picture.

:::

## Night light

The bundled `night-light` plugin makes the colours of every monitor warmer at night. It is off until `config.kdl` has a
`night-light` block:

```kdl
// ~/.config/gnoblin/config.kdl
night-light {
    temperature 3400
    from "21:00"
    to "07:00"
    transition 30
}
```

![Firefox at night with a temperature of 3400, its white page turned a warm orange](../images/gnoblin-night-light.png)

| Setting           | Accepted values                                | Default   | Effect                                      |
| ----------------- | ---------------------------------------------- | --------- | ------------------------------------------- |
| `temperature`     | The night's white in kelvin, `1000` to `10000` | `4000`    | How warm the night is; lower is warmer      |
| `day-temperature` | The day's white in kelvin, `1000` to `10000`   | `6500`    | The white your monitor shows by day         |
| `from`            | A local time as `"HH:MM"`, 24-hour             | `"20:00"` | When the night starts                       |
| `to`              | A local time as `"HH:MM"`, 24-hour             | `"07:00"` | When the night ends                         |
| `latitude`        | Degrees, `-90` to `90`; north is positive      | none      | With `longitude`, the night follows the sun |
| `longitude`       | Degrees, `-180` to `180`; east is positive     | none      | With `latitude`, the night follows the sun  |
| `transition`      | Minutes, `0` to `720`                          | `30`      | How long the night fades in and out         |

For a sense of `temperature`: `3400` is about a halogen lamp and `2700` a household bulb. By day the monitor shows its
own colours, so the plugin changes nothing then.

- With `latitude` and `longitude` instead of `from` and `to`, the night runs from sunset to sunrise at that place,
  worked out each day. Where the sun does not set there is no night, and where it does not rise it is night all day.
- The night fades in over `transition` minutes after it starts and fades out over `transition` minutes before it ends.
  `transition 0` switches at once.
- The plugin reads the local time in the session's time zone, as the lock screen's clock does. It checks the time every
  ten seconds and when a monitor is added.
- The warmer colours apply on the lock screen too, after any [colour filter](#magnifier-and-colour-filter).
- Turning the plugin off, or removing its block, gives every monitor its own colours back.

A plugin can set the same colour change through a monitor's
[`colour_matrix`](/guides/monitors#switch-a-monitor-off-from-a-plugin).

## Next: autostart

[Autostart](/guides/autostart) starts your bar, wallpaper and other programs when you log in.
