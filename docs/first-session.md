# Your first session

You chose **Gnoblin** at the login screen. This page shows what the bundled plugins give you, the keys to know, and how
to change the desktop in `config.kdl`.

To try Gnoblin in a window of the desktop you have now, see [Start Gnoblin](starting-gnoblin.md#in-a-window).

## What you see

The first session is a black screen. There is no bar, dock or wallpaper: you choose those programs yourself.

The [bundled plugins](plugins.md#bundled-plugins) run from the first login and give you:

- Four workspaces, `1` to `4`.
- A titlebar on every window, with minimise, maximise and close buttons.
- A launcher that finds applications by name and starts commands.
- `Alt+Tab` to switch windows, and an overview of every workspace.
- Volume and media keys, and a toast for each desktop notification.
- The password and permission dialogs, and the lock screen.

## Open a terminal

Gnoblin does not install a terminal. If you have none, install one first: [Optional packages](optional-packages.md)
suggests `foot`.

Press `Super+space`. The launcher opens an entry over the screen. Type part of an application's name, such as `foot` or
`fire`, and the applications that match are listed under the entry. `Up` and `Down` move the highlight, Return starts the
highlighted application, and Escape closes the entry.

The search reads the desktop entries in the `applications` folders of `XDG_DATA_HOME` and `XDG_DATA_DIRS`, and ignores
case. It matches an entry's name, generic name and keywords, and lists the best matches first. These entries are not
listed:

- an entry marked `NoDisplay` or `Hidden`
- an entry that needs a terminal
- an entry whose `TryExec` program is not installed

Text that matches no application runs as a command with its arguments. Quotes and backslashes group words as they do in a
shell, but nothing expands: there are no variables, no `~` and no `*`.

```text
firefox --new-window
notify-send "Build done" 'in 3 minutes'
```

A word that starts with `#` ends the command, and a quote that is never closed keeps the entry open until you fix it. To
open your terminal with one key, add a shortcut, as [Change a setting](#change-a-setting) shows.

## Keys to know

| Keys                      | What they do                                    |
| ------------------------- | ----------------------------------------------- |
| `Super+space`             | Opens the launcher                              |
| `Alt+Tab`                 | Switches to the window you used before          |
| `Super`, tapped alone     | Opens the overview of every workspace           |
| `Super+1` to `Super+4`    | Shows that workspace                            |
| `Super` and a left drag   | Moves the window under the pointer              |
| `Super` and a right drag  | Resizes the window under the pointer            |
| `Alt+space`               | Opens the window menu of the focused window     |
| `Super+Shift+H`           | Brings back the last window you minimised       |
| `Super+Shift+E`           | Opens the power menu                            |
| A three-finger swipe      | Slides to the next or previous workspace        |
| The volume and media keys | Change the volume and control the playing media |

[Shortcuts](guides/shortcuts.md#keys-the-bundled-plugins-bind) lists every key the bundled plugins bind.

## Work with windows

- Drag a titlebar to move the window. Drop it on the left or right edge of the screen to fill that half, or on the top
  edge to fill the screen.
- Right-click a titlebar for the [window menu](guides/window-menu.md): move it to another workspace, keep it on top, or
  close it.
- A window that stops answering gets an alert with **Wait** and **Force quit**.

[Window management](guides/window-management.md) covers focus, raising and the titlebar clicks.

## Change a setting

Your settings live in one file, `~/.config/gnoblin/config.kdl`. It does not exist until you make it, and saving it applies
it at once.

Create the file with this, then save it:

```kdl
// ~/.config/gnoblin/config.kdl
shortcuts {
    // Super+Return opens a terminal. Use the one you have installed.
    terminal {
        binding "Super+Return"
        command "foot"
    }
    // Super+L locks the screen.
    lock {
        binding "Super+l"
        command "gnoblinctl" "lock"
    }
}
```

`gnoblinctl config validate` checks the file and names the line of any mistake. [Configuration files](guides/configuration-files.md)
explains the file, and each guide in the sidebar covers one section of it.

## Turn a bundled plugin off

Write the plugin's name and `false` in `config.kdl`. For example, to use a launcher of your own instead of the bundled one:

```kdl
// ~/.config/gnoblin/config.kdl
launcher false
```

When you save the file, the plugin stops and its keys are free. [Plugins](plugins.md) lists every bundled plugin and shows
how to add one.

## Add a bar and a wallpaper

[Build a small desktop](recipes/small-desktop.md) starts a bar, a wallpaper and a notification daemon with the session.
[Autostart](guides/autostart.md) starts any other program when you log in.

## Log out

Press `Super+Shift+E`. The power menu lists Lock, Log out, Suspend, Restart and Power off. Up, Down and Tab move between
the rows, Return picks one, and Escape closes the menu. Every row except Lock asks first, with the keyboard on Cancel.

From a terminal, `gnoblinctl` does the same, without asking:

```sh
gnoblinctl logout      # ends the session
gnoblinctl poweroff    # also: reboot, suspend, hibernate
gnoblinctl lock
```

[gnoblinctl](gnoblinctl.md#session-commands) describes each verb.

## When something goes wrong

Read the recent warnings and errors:

```sh
gnoblinctl log --level WARN --since 10m
```

[Troubleshooting](troubleshooting.md) starts from the symptom.

## Next: configuration files

[Configuration files](guides/configuration-files.md) shows how `config.kdl` is written, how to split it into several files,
and when each change applies.
