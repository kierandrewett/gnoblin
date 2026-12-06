# Install Gnoblin

Gnoblin is a Wayland compositor and session for Linux, where plugins make the desktop. Install it from the package
repository for your system, then log in to a Gnoblin session.

## Quick setup

One script adds the Gnoblin repository and signing key for your system. It installs no packages. Read it at
[repo.gnoblin.org/setup.sh](https://repo.gnoblin.org/setup.sh), then run it:

```sh
curl -fsSL https://repo.gnoblin.org/setup.sh | sh
```

The script lists the repositories it can add, with Gnoblin selected. Press Enter. To add Bingux too, a desktop built on
Gnoblin, press Space on its line first.

Then install the `gnoblin` package with your package manager. The guide for your system shows the command, and the same
repository steps by hand.

## Choose your system

::: systems

- [Fedora](install-fedora.md): dnf
- [openSUSE](install-opensuse.md): zypper
- [Debian](install-debian.md): apt
- [Arch Linux](install-arch.md): pacman, also CachyOS
- [Alpine](install-alpine.md): apk
- [Build from source](install-source.md): any other system

:::

Each guide shows how to install, update and remove Gnoblin on that system. [Optional packages](optional-packages.md)
lists the programs you may want beside it, such as a terminal and a bar.

## Next: your first session

Log out. At the login screen, choose your user, open the session menu and choose **Gnoblin**.
[Your first session](first-session.md) shows what you get and how to change it. If the session does not start, see
[Troubleshooting](troubleshooting.md#the-session-returns-to-the-login-screen).
