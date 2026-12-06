# Autostart

The `autostart` section of [config.kdl](/guides/configuration-files) lists the programs that start with the session, such
as a bar, a notification daemon or a wallpaper. Each entry has a name of your choosing and the command to run:

```kdl
// ~/.config/gnoblin/config.kdl
autostart {
    // The bar.
    bar {
        command "waybar"
    }
    // Notification popups.
    notifications {
        command "mako"
    }
    // A wallpaper: the program, then each argument as its own string.
    wallpaper {
        command "swaybg" "--image" "/usr/share/backgrounds/default.png" "--mode" "fill"
    }
    // Kept in the file, but not started.
    clipboard {
        command "wl-paste" "--watch" "cliphist" "store"
        enable false
    }
}
```

Log in, and the enabled entries start with the session, whichever plugins run.

## Settings

The name of an entry is 1 to 64 letters, digits, underscores or dashes. It identifies the entry across edits and in the
log.

| Setting   | Accepted values                                                 | Default    |
| --------- | --------------------------------------------------------------- | ---------- |
| `command` | The program, then each argument as a separate string (required) | none       |
| `enable`  | `true` starts the entry, `false` keeps it in the file unstarted | `true`     |
| `when`    | `on_login`, the only time an entry starts                       | `on_login` |

## Edit the list while the session runs

Saving `config.kdl` applies the section at once:

- An entry you add starts.
- An entry you remove, or set to `enable false`, stops.
- The entries you did not touch keep running; a save does not start a second copy.

## What a program gets

An autostart program is started like any app of the session, and a program started from the launcher gets the same:

- `WAYLAND_DISPLAY`, the session's display, so the program opens its windows in this session and not on a host desktop.
- `GNOBLIN_IPC_SOCKET`, so [`gnoblinctl`](/gnoblinctl) run from it reaches this session.
- `GNOBLIN_PRIVILEGED_DISPLAY`, the session's privileged socket, for screenshot and screen-recording tools; see
  [Troubleshooting](/troubleshooting#an-app-cannot-take-a-screenshot).
- `DISPLAY`, once the session's X server is ready. Before that it is unset, so an X11 program started early does not reach
  another X server. See [X11 apps](/guides/x11-apps).

The program gets its standard input, output and error, and no other open file of the session.

## When the session ends

When the session stops, each autostart program gets `SIGTERM`, and so does every process it started that stayed in its
process group. Whatever still runs two seconds later gets `SIGKILL`. A process that left the group (with `setsid`, for
example) is not reached.

If the `gnoblin` process itself is killed (`SIGKILL`), it stops nothing. Gnoblin's own processes end with it. An autostart
program keeps running unless it ends when the session's display goes away, which Wayland programs do.

## Commands

Gnoblin runs a command directly, with no shell. `$HOME`, `~`, pipes and redirection are not expanded, so use an absolute path
or a program on `PATH`. For shell syntax, run a shell yourself:

```kdl
autostart {
    welcome {
        command "sh" "-c" "date >> \"$HOME/logins.log\""
    }
}
```

Gnoblin does not read XDG autostart `.desktop` files. A program that starts gnome-keyring takes `org.freedesktop.secrets`
from Gnoblin's keyring; see [Desktop services](/guides/desktop-services#apps-reach-gnome-keyring-instead).

To start a program on a key instead, see [Shortcuts](/guides/shortcuts).

## Next: the lock screen

[Lock screen](/guides/lock-screen) shows how to lock the session and use the locker you prefer.
