# Autostart

The bundled `autostart` plugin starts the programs of its block in [config.kdl](/guides/configuration-files) with the
session, such as a bar, a notification daemon or a wallpaper. Each entry has a name of your choosing and the command to
run:

```kdl
// ~/.config/gnoblin/config.kdl
autostart {
    // A terminal with a title, to greet you.
    welcome command="foot -T autostart"
    // The bar.
    bar command="waybar"
    // A wallpaper: as a child, `command` takes the program, then each argument as its own string.
    wallpaper {
        command "swaybg" "--image" "/usr/share/backgrounds/default.png" "--mode" "fill"
    }
    // Kept in the file, but not started.
    clipboard command="wl-paste --watch cliphist store" enable=false
}
```

Log in, and the enabled entries start with the session. `autostart false` turns the plugin off, and then no entry
starts.

## Settings

The name of an entry is 1 to 64 letters, digits, underscores or dashes. It identifies the entry across edits and in the
log. `enabled`, `path`, `command` and `isolate` name settings of the plugin section itself, so they cannot name an
entry.

Each setting of an entry is a property (`command="waybar"`) or a child (`command "waybar"`).

| Setting   | Accepted values                                                 | Default    |
| --------- | --------------------------------------------------------------- | ---------- |
| `command` | The program and its arguments (required); see below             | none       |
| `enable`  | `true` starts the entry, `false` keeps it in the file unstarted | `true`     |
| `when`    | `on_login`, the only time an entry starts                       | `on_login` |

As a property, `command` is one string that is split into words the way a shell splits them: quotes keep spaces
together, and no shell runs. As a child, each string is one word as written.

An entry with a mistake is logged as a warning with its file and line, and does not start. The other entries start.

## Once in the session

An entry runs once in the session:

- Saving `config.kdl` does not start an entry again, whether its program still runs or has ended.
- When the plugin starts again in the session (`autostart false` and back, or a reload of the plugin), an entry that ran
  before does not run again. The plugin logs each listed entry that ran earlier in the session and is not running now,
  such as `autostart: welcome ran earlier in this session and has ended; it does not start again this session`.
- The plugin records an entry before it starts the program. If the plugin stops between the two, the entry does not run
  in that session, and the log says so when the plugin starts again.

The records are in `$XDG_RUNTIME_DIR/gnoblin/autostart/`, one directory for each session, so the next login starts
clean. A compositor that crashes ends the session, so the entries run again at the next login.

## Edit the list while the session runs

Saving `config.kdl` applies the block at once:

- An entry you add starts.
- An entry you remove, set to `enable false`, or give another command, stops: its process group gets `SIGTERM`, and
  `SIGKILL` two seconds later if it still runs. An entry whose command you changed then starts with the new command.
- An entry you removed and add again starts again.
- The entries you did not touch keep running.

## X11 programs

While the session's X server is starting, an entry waits for it, for at most five seconds, so it starts with `DISPLAY`.
An X server that is ready or failed, or a session with no X server, starts the entries at once. An entry that waited the
whole five seconds starts without `DISPLAY` and logs `starts without DISPLAY`. See [X11 apps](/guides/x11-apps).

## What a program gets

An autostart program is started like any app of the session, and a program started from the launcher gets the same:

- `WAYLAND_DISPLAY`, the session's display, so the program opens its windows in this session and not on a host desktop.
- `GNOBLIN_IPC_SOCKET`, so [`gnoblinctl`](/gnoblinctl) run from it reaches this session.
- `GNOBLIN_PRIVILEGED_DISPLAY`, the session's privileged socket, for screenshot and screen-recording tools; see
  [Troubleshooting](/troubleshooting#an-app-cannot-take-a-screenshot).
- `DISPLAY`, once the session's X server is ready. Before that it is unset, so an X11 program started early does not reach
  another X server.

The program gets its standard input, output and error, and no other open file of the session.

## When the session ends

Every program a plugin started, autostart entries and launcher apps alike, stops before the rest of the session:

- Each gets `SIGTERM` at the same moment, and so does every process it started that stayed in its process group.
- Whatever still runs two seconds later gets `SIGKILL`, all at once.
- However many programs run, they add about two seconds to a logout at most. If the compositor cannot tell the session
  that the killed programs ended, it waits two seconds more, four in all.
- A process that left its group (with `setsid`, for example) is not reached.

If the `gnoblin` process itself is killed (`SIGKILL`), it stops nothing. Gnoblin's own processes end with it. An autostart
program keeps running unless it ends when the session's display goes away, which Wayland programs do.

## Commands

Gnoblin runs a command directly, with no shell. `$HOME`, `~`, pipes and redirection are not expanded, so use an absolute path
or a program on `PATH`. For shell syntax, run a shell yourself:

```kdl
autostart {
    logins command="sh -c 'date >> \"$HOME/logins.log\"'"
}
```

Gnoblin does not read XDG autostart `.desktop` files. While Gnoblin's keyring is on, the plugin refuses an entry that starts
gnome-keyring, which would take `org.freedesktop.secrets` from Gnoblin's keyring; see
[Desktop services](/guides/desktop-services#apps-reach-gnome-keyring-instead).

To start a program on a key instead, see [Shortcuts](/guides/shortcuts).

## Next: the lock screen

[Lock screen](/guides/lock-screen) shows how to lock the session and use the locker you prefer.
