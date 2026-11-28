# Appearance

This page covers the light or dark preference, the wallpaper and the pointer. For how windows look, see
[Window effects](/guides/window-effects).

## Light and dark

A Gnoblin session tells applications which colour scheme you prefer. GTK 4 and libadwaita apps use it to choose their light
or dark appearance.

| Value          | Meaning                                      |
| -------------- | -------------------------------------------- |
| `default`      | Leave each application to its own choice.    |
| `prefer-dark`  | The user prefers dark application surfaces.  |
| `prefer-light` | The user prefers light application surfaces. |

Your shell file does not set the preference. Set it with `gsettings`:

```sh
gsettings set org.gnome.desktop.interface color-scheme prefer-dark
```

The preference reaches applications through the Settings portal and the dconf layer, and a change is announced to apps that are
already running. GTK 3 apps commonly follow the `gtk-theme` setting instead, such as `Adwaita` or `Adwaita-dark`.

The preference does not force every application to change: some apps use their own theme controls, and some non-GTK apps read
`color-scheme` themselves. Gnoblin does not pick an application theme. It publishes your preference.

The shell API has no colour-scheme event. To restyle windows for dark mode, edit the style statements and save.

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

Gnoblin draws the pointer from an installed Xcursor theme or a compiled Hyprcursor theme. The theme name defaults to
`default`, the system cursor theme, and the size to 24 logical pixels (1 to 256). If the named theme is not installed,
Gnoblin shows the default cursor.

Install a compiled Hyprcursor theme in `~/.local/share/icons/<theme>/` or `~/.icons/<theme>/` and select it by its installed
name. The upstream [theme guide](https://github.com/hyprwm/hyprcursor/blob/main/docs/MAKING_THEMES.md) describes the theme
files.

The theme and size apply to compositor cursors and to the cursor shown while an app launches, and animated frames keep their
hotspots and timing. If the theme or shape is unavailable through Hyprcursor, Gnoblin tries Xcursor. An application that
supplies its own cursor surface keeps drawing it.

![The pointer visible while Fuzzel searches for Firefox](../images/gnoblin-waybar-launcher.png)
