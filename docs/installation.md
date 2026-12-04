# Install Gnoblin

Gnoblin is a Wayland compositor that runs plugins. Its bundled plugins give you workspaces, titlebars and a launcher; a
bar, a dock and a wallpaper are programs you install beside it.

## Quick setup

One script adds the Gnoblin repository and signing key for your system. It installs no packages. Read it at
[repo.gnoblin.org/setup.sh](https://repo.gnoblin.org/setup.sh), then run it:

```sh
curl -fsSL https://repo.gnoblin.org/setup.sh | sh
```

The script asks which repositories you want. Gnoblin is selected. Press Space to select Bingux too, then press Enter.
The guide for your system has the same steps by hand.

## Choose your system

::: systems

- [Fedora](install-fedora.md): dnf
- [openSUSE](install-opensuse.md): zypper
- [Debian](install-debian.md): apt
- [Arch Linux](install-arch.md): pacman, also CachyOS
- [Alpine](install-alpine.md): apk
- [Build from source](install-source.md): any other system

:::

Each guide shows how to install, update and remove Gnoblin on that system.

## After installing

Log out. At the login screen, choose your user, open the session menu and choose **Gnoblin**. Run `gnoblin --version` to see
which version you have installed. See [troubleshooting](troubleshooting.md) if the session does not start.

## Optional packages

Gnoblin has optional packages for a portal backend. See
[optional packages](optional-packages.md).

## Next: Start Gnoblin

[Start Gnoblin](/starting-gnoblin), then set it up in [config.kdl](/guides/configuration-files).
