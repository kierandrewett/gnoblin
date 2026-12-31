# Shortcuts

The bundled `shortcuts` plugin binds a key chord to a command, or to a function a plugin exports. Its block in
[config.kdl](/guides/configuration-files) has one entry per shortcut: a name of your choosing, the chord, and the command
or the call. Write the settings of an entry on its line, as properties:

```kdl
// ~/.config/gnoblin/config.kdl
shortcuts {
    terminal binding="Super+Return" command="foot"
    launcher binding="Super+d" command="fuzzel"
    brighter binding="XF86MonBrightnessUp" command="brightnessctl set 5%+"
    lock binding="Super+Escape" command="swaylock" trigger="release"
    screenshot binding="Print" command="grim" enable=#false
}
```

A `command` property is one string, split into words the way a shell splits them: quotes keep a space inside one word, as
in `command="foot -T 'my terminal'"`. No shell runs: see [Commands and shell syntax](#commands-and-shell-syntax).

Or write each setting as a child of the entry. Then each string of `command` is one argument, exactly as written. One
entry can mix the two forms:

```kdl
// ~/.config/gnoblin/config.kdl
shortcuts {
    // Super+Enter opens a terminal.
    terminal {
        binding "Super+Return"
        command "foot"
    }
    // Each string of `command` is one argument, so the % needs no quoting.
    brighter {
        binding "XF86MonBrightnessUp"
        command "brightnessctl" "set" "5%+"
    }
    // Runs when the keys are let go, not when they go down.
    lock {
        binding "Super+Escape"
        command "swaylock"
        trigger "release"
    }
    // Kept in the file, but not bound.
    screenshot {
        binding "Print"
        command "grim"
        enable false
    }
}
```

Replace `foot`, `fuzzel`, `brightnessctl`, `swaylock` and `grim` with programs you have installed. Saving the file applies
the section at once. The `launcher` entry opens `fuzzel`:

![Fuzzel searching for Firefox on a clean Waybar desktop, with the pointer visible](../images/gnoblin-waybar-launcher.png)

## Settings

The name of an entry is 1 to 64 letters, digits, underscores or dashes. It identifies the shortcut in the log.

| Setting   | Accepted values                                                                                 | Default  | Effect                                                             |
| --------- | ----------------------------------------------------------------------------------------------- | -------- | ------------------------------------------------------------------ |
| `binding` | One key chord, as under [Chord syntax](#chord-syntax)                                           | required | The keys that run the entry                                        |
| `command` | The program, then each argument as a separate string                                            | none     | What runs; one of `command` and `call` is required                 |
| `call`    | An export's name, then each argument; see [Call a plugin's function](#call-a-plugin-s-function) | none     | The plugin function that runs                                      |
| `trigger` | `press` or `release`                                                                            | `press`  | `press` runs when the chord goes down, `release` when it is let go |
| `enable`  | `true` or `false`                                                                               | `true`   | `false` keeps the entry in the file, unbound                       |

An entry has exactly one of `command` and `call`. `shortcut "terminal" binding="Super+Return" command="foot"` is another
way to write the entry named `terminal`.

The plugin checks its block when it loads. It leaves out an entry with a mistake and binds the others. The log names
each mistake with its file and line, such as:

- an entry with neither `command` nor `call`, or with both
- an unknown key
- a setting written twice

`gnoblinctl config validate` does not check the entries: read the log after you save.

`shortcuts false` turns the plugin off, and then no shortcut of the block is bound. The names `enabled` and `path`
belong to the plugin host at the top of the block, so a shortcut cannot have one of them as its name.

## Call a plugin's function

A plugin can export functions by name, such as `osd::show`. A shortcut with `call` runs one when you press its chord:

```kdl
// ~/.config/gnoblin/config.kdl
shortcuts {
    volume-osd {
        binding "Super+v"
        call "osd::show" "Volume 40%"
    }
}
```

`call` takes the export's name, then its arguments. Each argument is read as a bare value is: `true` and `false` are
booleans, a number is an integer or a decimal, and anything else is text.

- `gnoblinctl plugin list` shows each plugin's exports on its `exports:` line.
- When two plugins export the same name, the one earlier in [load order](/plugins#load-order) runs it.
- A name no plugin exports does nothing, and the log says so.

[Plugins](/plugins#call-a-plugin-s-functions) shows how to try a call from a terminal first.

### Functions of the bundled plugins

The bundled plugins bind no keys for these; bind the ones you want:

- `window-state::close`, `maximise`, `fullscreen`, `minimise`, `keep-above`, `sticky`, `snap ZONE`, `restore` and
  `centre` act on the window that has the keyboard: see [Window keys](/guides/window-management#window-keys).
- `workspace-switcher::next`, `previous`, `go-to N`, `move-to N`, `move-next`, `move-previous`, `focus-left` and
  `focus-right` switch workspaces and move windows between them: see [Workspace keys](/guides/workspaces#workspace-keys).
- `idle::toggle` holds the session awake, or lets it idle again: see
  [Keep the session awake from a key](/guides/lock-screen#keep-the-session-awake-from-a-key).

A block of window, workspace and idle keys:

```kdl
// ~/.config/gnoblin/config.kdl
shortcuts {
    close binding="Super+q" call="window-state::close"
    close-alt binding="Alt+F4" call="window-state::close"
    fullscreen binding="Super+f" call="window-state::fullscreen"
    maximise binding="Super+Up" call="window-state::maximise"
    restore binding="Super+Down" call="window-state::restore"
    snap-left binding="Super+Left" call="window-state::snap left"
    snap-right binding="Super+Right" call="window-state::snap right"
    previous binding="Super+Control+Left" call="workspace-switcher::previous"
    next binding="Super+Control+Right" call="workspace-switcher::next"
    move-1 binding="Super+Shift+1" call="workspace-switcher::move-to 1"
    stay-awake binding="Super+z" call="idle::toggle"
}
```

## Chord syntax

A chord is modifiers and one key, joined by `+`:

| Chord           | Keys                           |
| --------------- | ------------------------------ |
| `Super+Return`  | Super + Enter                  |
| `Super+Shift+q` | Super + Shift + Q              |
| `Alt+F8`        | Alt + F8                       |
| `Control+minus` | Ctrl + the minus key           |
| `XF86AudioMute` | The mute key, with no modifier |

- The key is an XKB keysym name, such as `Return`, `F9`, `q` or `XF86AudioMute`. A letter can be written in either case:
  `Super+Shift+e` and `Super+Shift+E` are the same chord.
- Write Super as `Super`, because `Mod4` and `Logo` are refused with a message. Super is usually the Windows-logo key.
- A key never depends on the layout, so `Super+1` and `Super+Shift+1` are two chords, and `Super+!` is refused. Write
  `Super+Shift+1` or `Super+exclam`. A minus or plus key is `minus` or `plus`.
- The order of the modifiers does not matter, and the `<Super>Return` spelling works too.

These are the modifiers:

| Modifier  | Key                  |
| --------- | -------------------- |
| `Shift`   | Shift                |
| `Control` | Control; `Ctrl` too  |
| `Alt`     | Alt                  |
| `Meta`    | Meta                 |
| `Super`   | The Windows-logo key |
| `Hyper`   | Hyper                |

`gnoblinctl config validate` names the line of a chord that does not parse.

The [XKB keysym list](https://xkbcommon.org/doc/current/keysyms.html) has every key name. To find the name of a key you
press, run `wev` or `xev` and read the `sym` it prints.

## Keys the bundled plugins bind

The [bundled plugins](/plugins#bundled-plugins) bind these. A shortcut cannot use one of their chords: see
[When a shortcut is refused](#when-a-shortcut-is-refused). Turning a plugin off frees its keys.

| Chord                                                           | What it does                                                       | Plugin               |
| --------------------------------------------------------------- | ------------------------------------------------------------------ | -------------------- |
| `Super+1` to `Super+9`                                          | Shows the Nth declared workspace on the monitor under the pointer  | `workspace-switcher` |
| `Super+space`                                                   | Opens the launcher                                                 | `launcher`           |
| `Alt+Tab`, `Alt+Shift+Tab`                                      | Switches windows, last used first                                  | `window-switcher`    |
| `Super`, tapped on its own                                      | Opens and closes the overview                                      | `overview`           |
| `Super+Shift+H`                                                 | Brings back the last-opened minimised window, focused              | `window-state`       |
| `Super+Shift+E`                                                 | Opens the power menu: lock, log out, suspend, restart, power off   | `power-menu`         |
| `Alt+space`                                                     | Opens the [window menu](/guides/window-menu) of the focused window | `window-menu`        |
| `Alt+F7`, `Alt+F8`                                              | Moves or resizes the focused window with the arrow keys            | `window-menu`        |
| `Super` and a left drag                                         | Moves the window under the pointer                                 | `pointer-drags`      |
| `Super` and a right drag                                        | Resizes it from the nearest corner                                 | `pointer-drags`      |
| `XF86AudioRaiseVolume`, `XF86AudioLowerVolume`, `XF86AudioMute` | Change the volume with `wpctl`                                     | `media-keys`         |
| `XF86AudioMicMute`                                              | Mutes the microphone with `wpctl`                                  | `media-keys`         |
| `XF86AudioPlay`, `XF86AudioNext`, `XF86AudioPrev`               | Control the media player with `playerctl`                          | `media-keys`         |

`Super+1` to `Super+9` reach the workspaces that the `workspace-switcher` block of `config.kdl` declares, in the order it
declares them. With no `workspace-switcher` block there are no workspaces, so these keys do nothing. A key past the last
declared workspace also does nothing. [Workspaces](/guides/workspaces) shows how to declare them.

Two more gestures open the overview: resting the pointer in the top-left corner, and a four-finger pinch in on the
touchpad. [Window switcher and overview](/guides/window-switcher) sets the key, the corner and the pinch.

A tap of `Super` does not take `Super` from your other chords: `Super` with another key or a click is that chord as
before.

Install `wpctl` (WirePlumber) and `playerctl` if you use those keys. Brightness keys are not bound; the example above binds
them to `brightnessctl`.

## When a shortcut is refused

A chord is bound once. An entry whose chord does not parse, or that another entry or a plugin already binds, is not bound,
and the log names it and the reason. The other entries are bound:

```sh
gnoblinctl log --level WARN --since 10m
```

Change or remove the entry the log names, and save again.

## Commands and shell syntax

A command runs directly. `$HOME`, `~`, pipes and redirection are not expanded. Use an absolute path, a program on `PATH`,
or run a shell yourself:

```kdl
// ~/.config/gnoblin/config.kdl
shortcuts {
    log-time {
        binding "Super+Shift+t"
        command "sh" "-c" "date >> \"$HOME/shortcut.log\""
    }
}
```

This appends the time to `~/shortcut.log` when you press Super+Shift+T.

## Next: workspaces

[Workspaces](/guides/workspaces) names your workspaces and says how many there are.
