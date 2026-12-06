<div align="center">

# Gnoblin

A Wayland compositor and session for Linux, where plugins make the desktop.

[Documentation](https://gnoblin.org/docs) | [Install](docs/installation.md) | [First session](docs/first-session.md) |
[Configure](docs/guides/configuration-files.md) | [Plugins](docs/plugins.md) | [Contribute](CONTRIBUTING.md)

</div>

Gnoblin runs your windows, input, monitors and the session around them: login, portals, the keyring and password
dialogs. Everything the desktop shows is a plugin, and many plugins run at once. Gnoblin is written in Rust on
[Smithay](https://github.com/Smithay/smithay).

## Install

Add the Gnoblin package repository for your system and install the `gnoblin` package:

```sh
curl -fsSL https://repo.gnoblin.org/setup.sh | sh
```

[Install Gnoblin](docs/installation.md) has the steps for Fedora, Arch Linux, Debian, openSUSE and Alpine, and
[Build from source](docs/install-source.md) covers any other system.

## Start

Log out, and choose **Gnoblin** at the login screen. The bundled plugins give you workspaces, titlebars, a launcher on
`Super+space`, notifications, the password dialogs and the lock screen. There is no bar or wallpaper until you choose
one. [Your first session](docs/first-session.md) has the keys to know.

## Configure

One file, `~/.config/gnoblin/config.kdl`, sets shortcuts, workspaces, input, monitors, appearance, autostart and plugins.
Saving the file applies it.

```kdl
// ~/.config/gnoblin/config.kdl
shortcuts {
    // Super+Return opens a terminal.
    terminal {
        binding "Super+Return"
        command "foot"
    }
}
```

[Configuration files](docs/guides/configuration-files.md) explains the file, and
[Build a small desktop](docs/recipes/small-desktop.md) adds a bar, a wallpaper and notifications.

## Plugins

- To turn a bundled plugin off, write its name and `false` in `config.kdl`, such as `launcher false`.
- To add a plugin, put its `.so` file in `~/.config/gnoblin/plugins/` and turn it on with its name and `true`.

[Plugins](docs/plugins.md) lists the bundled plugins.

A plugin is a Rust library built with the `gnoblin` crate. [Write a plugin](docs/write-a-plugin.md) builds one, and the
[examples](examples/README.md) show one feature each.

## Contribute

[CONTRIBUTING.md](CONTRIBUTING.md) shows how to build, test and send a change, and
[ARCHITECTURE.md](ARCHITECTURE.md) maps the code.

Gnoblin is GPL-2.0-or-later.
