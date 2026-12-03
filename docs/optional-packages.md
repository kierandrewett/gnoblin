# Optional packages

Install these only if you need them. Use your system's package manager, for example
`sudo dnf install NAME` on Fedora, `sudo apt install NAME` on Debian, `sudo pacman -S NAME` on Arch Linux,
`sudo zypper install NAME` on openSUSE and `apk add NAME` on Alpine.

| Package                      | What it adds                                                         |
| ---------------------------- | -------------------------------------------------------------------- |
| `xdg-desktop-portal-gnoblin` | Gnoblin's portal backend, which shows the permission dialogs of apps |

Without `xdg-desktop-portal-gnoblin`, Gnoblin uses another portal backend that is installed.

## Other software you may need

- **Input methods:** install `ibus` and an engine such as `ibus-m17n`.

::: details GNOME applications

Install each GNOME application with your package manager and it brings what it needs. On a minimal system, add these too:

| Package         | What it does                                             |
| --------------- | -------------------------------------------------------- |
| `gvfs`          | Mounts and the trash, for file managers that use them    |
| `gnome-keyring` | Keeps passwords and other secrets for apps               |
| `xdg-user-dirs` | Makes the usual folders, such as Documents and Downloads |

```sh
# Fedora
sudo dnf install gvfs gnome-keyring xdg-user-dirs
# Debian
sudo apt install gvfs gnome-keyring xdg-user-dirs
# Arch Linux
sudo pacman -S gvfs gnome-keyring xdg-user-dirs
# openSUSE Tumbleweed
sudo zypper install gvfs gnome-keyring xdg-user-dirs
```

None of these is a file manager, a browser or a settings app, so install the ones you want, such as `nautilus` for Files.
Gnoblin does not mount USB sticks or discs by itself: open them in your file manager.

:::

## Next: Start Gnoblin

Log out, and choose **Gnoblin** in the session menu at the login screen. Then [Start Gnoblin](/starting-gnoblin) and set it
up in [config.kdl](/guides/configuration-files).
