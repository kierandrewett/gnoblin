# Optional packages

Install these only if you need them. Use your system's package manager, for example `sudo dnf install NAME` on Fedora,
`sudo apt install NAME` on Debian, `sudo pacman -S NAME` on Arch Linux, `sudo zypper install NAME` on openSUSE and
`apk add NAME` on Alpine.

| Package                      | What it adds                                                         |
| ---------------------------- | -------------------------------------------------------------------- |
| `xdg-desktop-portal-gnoblin` | Gnoblin's portal backend, which shows the permission dialogs of apps |

Without `xdg-desktop-portal-gnoblin`, Gnoblin uses another portal backend that is installed.

## Programs for your desktop

The bundled plugins give you windows, workspaces and a launcher. These come from programs you choose. The names are
examples:

- **A terminal**, such as `foot`. Open it from the launcher with `Super+space`.
- **Volume and media keys:** `wireplumber`, which has `wpctl`, and `playerctl`.
- **A bar, a wallpaper and a notification daemon**, such as `waybar`, `swaybg` and `mako`.
  [Build a small desktop](recipes/small-desktop.md) starts them with the session.
- **Input methods:** `ibus` and an engine such as `ibus-m17n`.

::: details GNOME applications

Install each GNOME application with your package manager and it brings what it needs. On a minimal system, add these too:

| Package         | What it does                                             |
| --------------- | -------------------------------------------------------- |
| `gvfs`          | Mounts and the trash, for file managers that use them    |
| `xdg-user-dirs` | Makes the usual folders, such as Documents and Downloads |

```sh
# Fedora
sudo dnf install gvfs xdg-user-dirs
# Debian
sudo apt install gvfs xdg-user-dirs
# Arch Linux
sudo pacman -S gvfs xdg-user-dirs
# openSUSE Tumbleweed
sudo zypper install gvfs xdg-user-dirs
```

Gnoblin keeps passwords and other secrets for apps itself, so you do not need `gnome-keyring`; see
[Desktop services](guides/desktop-services.md#keyring).

Neither package is a file manager, a browser or a settings app, so install the ones you want, such as `nautilus` for
Files. Gnoblin does not mount USB sticks or discs by itself: open them in your file manager.

:::

## Next: your first session

Log out, and choose **Gnoblin** in the session menu at the login screen. [Your first session](first-session.md) shows what
you get and how to change it.
