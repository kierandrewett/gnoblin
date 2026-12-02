# Autostart

Declare each program that should start with your session as a table named `autostart.NAME` in your
[config.toml](/guides/configuration-files). Use it for a bar, a notification daemon, a wallpaper or a tray applet.

## Start a program with the session

This starts Waybar and Mako, and a wallpaper with a solid colour:

```toml
# ~/.config/gnoblin/config.toml

# The bar.
[autostart.waybar]
command = ["waybar"]

# Notification popups.
[autostart.mako]
command = ["mako"]

# A solid grey wallpaper. Each argument is its own string.
[autostart.wallpaper]
command = ["swaybg", "-c", "#242424"]
```

Install the programs first, save the file and run `gnoblinctl config reload`. Gnoblin starts the entries you added and leaves
unchanged ones running. Log out and in again to see them start from a fresh session.

## Autostart settings

The table name, such as `waybar`, is 1 to 64 letters, digits, underscores or dashes. It identifies the entry, so renaming
an entry makes a new one. Each entry has these settings:

| Setting   | Accepts                      | Default    | Effect                                                   |
| --------- | ---------------------------- | ---------- | -------------------------------------------------------- |
| `command` | A list of strings (required) |            | The program, then each argument as its own string.       |
| `when`    | `on_login`                   | `on_login` | When the program starts. `on_login` is the only value.   |
| `enable`  | `true` or `false`            | `true`     | `false` keeps the entry in the file but does not run it. |

`autostart` settings are live: a reload starts new entries, keeps unchanged ones running and asks removed ones to exit.

## Commands and shell syntax

Gnoblin runs a command directly, without shell expansion. Pass the program and then each argument as a separate string. If
you need pipes, redirection or `$HOME`, run a shell yourself:

```toml
# `sh -c` is a shell, so the pipe works inside the string.
[autostart.clock-log]
command = ["sh", "-c", "while sleep 60; do date; done >> \"$HOME/clock.log\""]
```

## Other ways to start programs

- A systemd user unit, enabled with `systemctl --user enable --now waybar.service`, for a program that should run for the
  whole login session whether or not Gnoblin starts it.
- A shortcut that starts the program on demand: see [Shortcuts](/guides/shortcuts).

Gnoblin does not read XDG autostart `.desktop` files. While the built-in keyring is on, an entry that starts
`gnome-keyring-daemon` is refused, because a second keyring would take `org.freedesktop.secrets` from Gnoblin's: see
[Desktop services](/guides/desktop-services#apps-reach-gnome-keyring-instead).
