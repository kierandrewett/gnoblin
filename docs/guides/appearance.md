# Appearance

This page covers the light or dark preference, the accent colour, the pointer, the wallpaper, blur behind panels and the
screen magnifier. Put the settings in your [config.toml](/guides/configuration-files).

## Light and dark

A Gnoblin session tells applications which colour scheme you prefer. GTK 4 and libadwaita apps, Qt 6.5 and later, Chromium and
Firefox read it from the Settings portal and choose their light or dark appearance.

```toml
# ~/.config/gnoblin/config.toml

[appearance]
color-scheme = "prefer-dark"   # applications are told you prefer dark
accent = "#3584e4"             # the accent colour, as a name or a hex colour
```

Run `gnoblinctl config reload`. The settings are live: running applications are told when one changes.

| Setting          | Accepts                                    | Default   | Effect                                              |
| ---------------- | ------------------------------------------ | --------- | --------------------------------------------------- |
| `color-scheme`   | `default`, `prefer-dark` or `prefer-light` | `default` | Which appearance applications should use.           |
| `accent`         | A named accent, `#rgb` or `#rrggbb`        | none      | The accent colour that applications use.            |
| `reduced-motion` | `true` or `false`                          | `false`   | Turns off animations. See [below](#reduced-motion). |
| `high-contrast`  | `true` or `false`                          | `false`   | Tells applications you prefer high contrast.        |

The colour schemes:

- `default` states no preference: each application keeps its own choice, and a style query in the application sees `light`.
- `prefer-dark` says you prefer dark application surfaces.
- `prefer-light` says you prefer light application surfaces.

The named accents are `blue`, `teal`, `green`, `yellow`, `orange`, `red`, `pink`, `purple` and `slate`. GTK takes only these
names, so a hex colour is published as the nearest named accent.

The preference does not force every application to change: some apps use their own theme controls, and GTK 3 apps often
follow the GTK theme setting, such as Adwaita or Adwaita-dark. Gnoblin does not pick an application theme. It publishes
your preference.

### Where the preference comes from

The `appearance` section is the only source. The compositor publishes it, and the Settings portal serves it to applications as
`org.freedesktop.appearance`.

Gnoblin never reads dconf, so a `gsettings set` of the colour scheme does not change the preference. Gnoblin writes dconf
instead: when the session starts and each time the settings change, it writes a dconf layer for the apps that read GSettings,
such as GTK 3 apps.

A program that starts after a change reads the new value, and a running program sees it only if it watches the key.
[Desktop services](/guides/desktop-services#settings-the-portal-publishes) lists the keys the portal publishes.

### Reduced motion

`reduced-motion = true` makes every animation instant and tells applications to stop animating: a window change lands at
once, and the Settings portal publishes the preference.

## Pointer

Gnoblin draws the pointer from an installed cursor theme. The `cursor` section chooses the theme and its size:

```toml
[cursor]
theme = "Adwaita"   # the name of an installed theme
size = 32           # logical pixels, from 1 to 256
# Which kinds of theme to look for, in order. The built-in arrow is the last resort.
providers = ["hyprcursor", "kde-gnome-svg", "xcursor"]
```

| Setting     | Accepts                                            | Default                  | Effect                                               |
| ----------- | -------------------------------------------------- | ------------------------ | ---------------------------------------------------- |
| `theme`     | A theme name                                       | `default`                | The cursor theme, which is the system's by default.  |
| `size`      | A whole number from 1 to 256                       | `24`                     | The pointer size in logical pixels.                  |
| `providers` | A list of `hyprcursor`, `kde-gnome-svg`, `xcursor` | All three, in that order | Which theme formats are searched, and in what order. |

The providers:

- `hyprcursor` reads compiled Hyprcursor themes. Install one in `~/.local/share/icons/<theme>/` or `~/.icons/<theme>/` and
  select it by its installed name. The upstream [theme guide](https://github.com/hyprwm/hyprcursor/blob/main/docs/MAKING_THEMES.md)
  describes the files.
- `kde-gnome-svg` reads scalable SVG themes that have `cursors_scalable` and a `metadata.json`.
- `xcursor` reads Xcursor themes, including the themes they inherit from through `index.theme`.

If the named theme is not installed, Gnoblin draws the `default` theme. The theme and size apply to compositor cursors and to
the cursor shown while an app launches, and animated frames keep their hotspots and timing. An application that supplies its
own cursor surface keeps drawing it.

![The pointer visible while Fuzzel searches for Firefox](../images/gnoblin-waybar-launcher.png)

## Wallpaper

Gnoblin paints a solid black background behind desktop surfaces and is not a wallpaper client. Run one wallpaper program, so
that separate background surfaces do not cover each other, and configure it with that project's instructions.

To start `swaybg` with a solid colour when the session starts, add an [autostart](/guides/autostart) entry:

```toml
# A solid grey wallpaper. Install swaybg first.
[autostart.wallpaper]
command = ["swaybg", "-c", "#242424"]
```

When an app asks to set a wallpaper, the portal backend can show a confirmation preview. After you approve, it copies the
image to `$XDG_CONFIG_HOME/background` and updates `org.gnome.desktop.background`. Your wallpaper program still has to read
those settings and show the image.

## Blur behind a panel or popup

A bar, launcher or popup that draws its own panel asks for blur behind it with the `ext-background-effect-v1` protocol and
its `blur` capability. Blur follows the surface's alpha, so transparent margins and shadows stay sharp. The panel's author
sets this up: see the program's own documentation.

For a program you write, the client side is:

1. Create a `wl_region` in surface-local coordinates.
2. Set it as the effect's blur region.
3. Commit the surface with the matching buffer.

The compositor copies the region, keeps holes and disjoint rectangles, and clips it to the surface. A null or empty region
removes blur on the next commit.

The protocol sends a shape and no strength: every request gets a radius of 24. The blur fades with the surface's own alpha,
so a panel's fade-in and fade-out need no help from the client. Layer surfaces in the same stack layer share one backdrop
captured before the layer paints, so adjacent panels do not sample each other's tint.

To turn the protocol off, set `protocols.ext-background-effect-v1 = false`: see [Wayland protocols](/wayland-protocols).

## Magnifier and colour filter

The `accessibility` section turns on a screen magnifier and a colour filter. Both apply to every output and are off by default.

```toml
[accessibility]
magnifier = true        # a magnified view centred on the pointer
magnifier-zoom = 3.0    # from 1 (no zoom) to 32
colour-filter = "greyscale"
```

| Setting          | Accepts               | Default | Effect                                                         |
| ---------------- | --------------------- | ------- | -------------------------------------------------------------- |
| `magnifier`      | `true` or `false`     | `false` | Shows a magnified view of each output, centred on the pointer. |
| `magnifier-zoom` | A number from 1 to 32 | `2.0`   | The magnification factor.                                      |
| `colour-filter`  | See below             | `none`  | A colour transform applied to every output.                    |

The colour filters:

- `none` leaves colours unchanged.
- `invert` inverts each colour channel and keeps alpha.
- `greyscale` replaces each colour with its luma.
- `protanopia`, `deuteranopia` and `tritanopia` simulate how a viewer with that deficiency sees the screen: no working red,
  green or blue cones. They do not correct the colours.
