# Plugins

Gnoblin's desktop is made of plugins. Workspaces, titlebars, the window menu, the launcher and the rest are each a plugin,
and Gnoblin runs many of them at once. The bundled plugins are on from the first login. You turn them off and add your own
in [config.kdl](/guides/configuration-files), and every edit applies when you save the file.

## Bundled plugins

These plugins ship with Gnoblin and run unless `config.kdl` turns them off. The name is the one you write in
`config.kdl`.

Some run only when `config.kdl` has a section for them:

- `visual-bell`
- `wobbly`
- `cube`
- `wallpaper`
- `night-light`

| Plugin                | What it does                                                                                                                                                                                         |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `workspace-switcher`  | Makes the [workspaces](/guides/workspaces) its block declares, none without one; `Super+1` to `Super+9` show one                                                                                     |
| `window-frames`       | Draws a titlebar and resize handles on every window; turned off, windows have no frame                                                                                                               |
| `window-menu`         | The [window menu](/guides/window-menu); `Alt+F7` and `Alt+F8` move and resize with the arrow keys                                                                                                    |
| `window-state`        | Focuses new and clicked windows; answers maximise, minimise, fullscreen, close, move, resize; [its block](/guides/window-management) sets focus, raising, titlebar clicks and drags                  |
| `safe-areas`          | Off until you write `safe-areas true`: keeps windows [inside the monitor and clear of bars](/guides/safe-areas)                                                                                      |
| `window-rules`        | Applies the [window rules](/guides/window-rules) of its `window-rules` block in `config.kdl`                                                                                                         |
| `layer-rules`         | Gives bars, docks and launchers the blur, opacity, corners or pointer pass-through of [its block](/guides/blur-and-layer-rules#bars-docks-and-launchers)                                             |
| `output-profiles`     | Applies the [profile](/guides/monitors#profiles-for-sets-of-monitors) of its block for exactly the connected monitors                                                                                |
| `input-devices`       | Gives single [devices](/guides/input-devices#settings-for-one-device) settings of their own, by name or vendor:product                                                                               |
| `alerts`              | Shows Wait and Force quit over a window that stopped answering                                                                                                                                       |
| `pointer-drags`       | `Super` and a left drag moves a window; `Super` and a right drag resizes it                                                                                                                          |
| `workspace-slide`     | A three-finger swipe slides to the next or previous workspace                                                                                                                                        |
| `launcher`            | `Super+space` opens an entry that lists the installed applications you search for and runs the command you type                                                                                      |
| `window-switcher`     | `Alt+Tab` cycles through the windows with [live thumbnails](/guides/window-switcher); letting go of `Alt` switches                                                                                   |
| `overview`            | Shows every [workspace](/guides/window-switcher#overview) and its windows: the hot corner, a tap of `Super` or a pinch                                                                               |
| `notification-toasts` | Serves desktop notifications and shows each one as a toast                                                                                                                                           |
| `system-dialogs`      | Draws the [dialogs](/guides/dialogs) asking for consent, a keyring passphrase or polkit password                                                                                                     |
| `lock-screen`         | Draws the clock and the password entry over a [locked session](/guides/lock-screen)                                                                                                                  |
| `idle`                | [Locks and switches the monitors off](/guides/lock-screen#lock-and-blank-after-a-time-without-input) after idle time, and [locks before sleep](/guides/lock-screen#lock-before-sleep-and-on-request) |
| `shortcuts`           | The [shortcuts](/guides/shortcuts) of its block: key chords that run a command or call an export                                                                                                     |
| `blur`                | Blurs behind its [block](/guides/blur-and-layer-rules#blur-behind-windows)'s windows and clients' blur regions                                                                                       |
| `touchpad-gestures`   | The [touchpad gestures](/guides/touchpad-gestures) of its block run a command                                                                                                                        |
| `autostart`           | Starts the [programs](/guides/autostart) of its block once in the session                                                                                                                            |
| `visual-bell`         | Off until you write `visual-bell true`: a rung bell [flashes](/starting-gnoblin#the-visual-bell)                                                                                                     |
| `window-fades`        | Windows fade in and out and slide to a new place over 200 ms; turned off, they move at once                                                                                                          |
| `wobbly`              | Off until you write `wobbly true`: windows [wobble](/guides/mesh-and-perspective#bend-a-window-with-a-mesh) while a pointer drags them, and when they resize or open                                 |
| `power-menu`          | Logs out, locks, suspends, restarts or powers off from a menu that asks first; a `call "power-menu::open"` shortcut opens it                                                                         |
| `cube`                | Off until you write `cube true`: `Super+Ctrl` and a left drag [turns the workspaces as a cube](/guides/workspaces#turn-the-workspaces-as-a-cube)                                                     |
| `media-keys`          | The volume, microphone and media keys run `wpctl` and `playerctl`                                                                                                                                    |
| `wallpaper`           | Off until you write a `wallpaper` block: a [picture or a colour](/guides/appearance#wallpaper) under the windows                                                                                     |
| `night-light`         | Off until you write a `night-light` block: [warmer colours](/guides/appearance#night-light) at night, on fixed times or from sunset to sunrise                                                       |

More about what some of them do:

- `workspace-switcher`, `window-state` and `idle` export functions that the `shortcuts` block binds to keys with `call`:
  switching workspaces, moving, snapping, maximising and closing windows, and holding the session awake. See
  [Functions of the bundled plugins](/guides/shortcuts#functions-of-the-bundled-plugins).
- `window-state` binds `Super+Shift+H`, which brings back, and focuses, the last-opened window that is still minimised. A
  minimised window is hidden completely, so this key is the way back.
- `notification-toasts` serves `org.freedesktop.Notifications`. Another daemon that holds the name first keeps it, and the
  plugin keeps running; see [Notifications](/services/notifications).
- `media-keys` needs `wpctl` (WirePlumber) and `playerctl` installed.
- `power-menu` binds `Super+Shift+E`. A shortcut opens it as well:
  `power binding="Super+Alt+Delete" call="power-menu::open"` in your `shortcuts` block.
    - Up, Down and Tab move between the rows, Return or a click picks one, and Escape or a click outside the menu
      closes it.
    - Lock acts at once. Log out, Suspend, Restart and Power off ask first, with the keyboard on Cancel, so no single
      key press ends the session or stops the machine.
    - Log out ends the session; Suspend locks the session first. A refused request is written to the log with its
      reason.
    - A [nested](/starting-gnoblin#in-a-window) or [devkit](/starting-gnoblin#in-a-window-with-the-developer-viewer)
      session cannot suspend, restart or power off the machine: those rows are refused as `unavailable`. Only a session
      on hardware can.

[Shortcuts](/guides/shortcuts#keys-the-bundled-plugins-bind) lists every key the bundled plugins bind.

## Turn a plugin off

Write the plugin's name and `false` at the top level of `config.kdl`:

```kdl
// ~/.config/gnoblin/config.kdl
launcher false
media-keys false
```

When you save the file, the plugin stops: its keys are free again, and what it drew goes away. Windows, outputs and
workspaces stay. Delete the line, or write `true`, to turn the plugin back on.

`launcher false` is the short form of `launcher { enabled false }`. Use the block form when the plugin has other keys.

## Configure a plugin

A block named after a plugin configures it. These keys belong to Gnoblin; any other key in the block is left to the plugin.

| Key       | Accepted values                                     | Default | Effect                               |
| --------- | --------------------------------------------------- | ------- | ------------------------------------ |
| `enabled` | `true`, `false`                                     | `true`  | `false` turns the plugin off         |
| `path`    | A path to a `.so` file; `~/` is your home directory | none    | Loads this file instead of searching |

Gnoblin watches the file of every plugin that is on, a bundled plugin's too. When you rebuild the file or a package update
replaces it, the plugin reloads; no key asks for that.

A relative `path` is read from the directory the session started in. Write an absolute path or one that starts with `~/`.

## Add a plugin

A plugin is a native library or a program. A native library, a `.so` file, runs inside the compositor. A program, such
as a Python or TypeScript file, runs as a process of its own: Gnoblin starts it, connects it to the session and starts it
again when it crashes. To add one:

1. Copy the file or directory, or a symlink to it, into `~/.config/gnoblin/plugins/`.
2. For a native plugin, check that it loads: `gnoblinctl plugin check FILE` loads it in a dry run, without a session,
   and prints `ok` or the reason it cannot load.
3. Turn it on in `config.kdl` with its name:

```kdl
// ~/.config/gnoblin/config.kdl
osd true
```

Saving the file loads the plugin. A file in the folder with no line in `config.kdl` does not load. The name is the plugin's
name in `gnoblinctl plugin list` and in the log.

Gnoblin looks for a plugin in these directories, in order, and the first that has the file wins:

1. `~/.config/gnoblin/plugins/`, or `$XDG_CONFIG_HOME/gnoblin/plugins/`.
2. `~/.local/share/gnoblin/plugins/`, or `$XDG_DATA_HOME/gnoblin/plugins/`.
3. `gnoblin/plugins/` in each `$XDG_DATA_DIRS` entry: `/usr/local/share/gnoblin/plugins/`, then
   `/usr/share/gnoblin/plugins/`, when the variable is unset.
4. The bundled plugins: `gnoblin/plugins/` beside the Gnoblin libraries, such as `/usr/lib64/gnoblin/plugins/`.

In a directory, the plugin `my-osd` is one of these. `-` and `_` are the same, so `my_osd.py` is `my-osd` too.

| File or directory                                                                  | Kind         | Gnoblin runs it with                                 |
| ---------------------------------------------------------------------------------- | ------------ | ---------------------------------------------------- |
| `libmy_osd.so` or `my-osd.so`                                                      | `native`     | The compositor, which loads it                       |
| `my-osd.py`, or a directory `my-osd/` with `__main__.py`                           | `python`     | `.venv/bin/python` beside the plugin, else `python3` |
| `my-osd.js`, `.mjs`, `.ts` or `.mts`, or a directory `my-osd/` with `package.json` | `node`       | `node`, which runs TypeScript without a build step   |
| `my-osd` with a `#!` line or the execute bit                                       | `executable` | The file itself, such as a compiled program          |

A file whose first line is a `#!` line runs with the program that line names, whatever its kind. A program starts in
its own directory. Two plugins of one name in one directory are an error that names both.

A file with a bundled plugin's name in your own directory replaces the bundled plugin. The log says which file it replaced.

To load a file kept somewhere else, give the block a `path`:

```kdl
// ~/.config/gnoblin/config.kdl
osd {
    path "~/plugins/libosd.so"
}
```

To build a plugin of your own, see [Write a plugin](/write-a-plugin).

## Load order

Gnoblin loads the plugins in this order:

1. The bundled plugins that have no block in `config.kdl`, in the order of the table above.
2. Every plugin that has a line or a block, in the order they are written. A bundled plugin with a block loads here.

The order decides two things:

- Events, such as a key press or a new window, reach the plugins in load order.
- When two plugins export a function of the same name, the one earlier in load order runs it. See
  [Call a plugin's functions](#call-a-plugin-s-functions).

`gnoblinctl config validate` checks the file and prints a line for each plugin that has a block, in load order:

```sh
gnoblinctl config validate
```

```text
valid
plugin launcher: off, bundled
plugin osd: on, path ~/plugins/libosd.so
```

## See what runs

`gnoblinctl plugin list` prints every plugin of the session in load order:

```sh
gnoblinctl plugin list
```

```text
workspace-switcher  running   native      bundled    /usr/lib64/gnoblin/plugins/libworkspace_switcher.so  generation 1
    generation 1 is running
    0 reload(s) committed, 0 failed
launcher            disabled
osd                 running   native      path       /home/me/plugins/libosd.so  generation 1
    generation 1 is running
    0 reload(s) committed, 0 failed
    exports: osd::show
```

Each row has the plugin's name, its state, its kind, where its file came from, the file and the running generation. A
generation is one load of the plugin, or one run of a program: each reload starts a new one. An error, when there is
one, ends the row.

| State      | Meaning                                                                          |
| ---------- | -------------------------------------------------------------------------------- |
| `starting` | A program was started and has not said it is ready yet                           |
| `running`  | Loaded and serving                                                               |
| `disabled` | Turned off in `config.kdl`                                                       |
| `missing`  | No file was found for it; the error says where Gnoblin looked                    |
| `failed`   | Its file did not load or start, or it was degraded too often; the error says why |
| `degraded` | It was too slow, so it was stopped; it starts again by itself                    |
| `crashed`  | A program ended without being asked to; it starts again by itself                |
| `stopped`  | It asked to stop; it loads again when its block in `config.kdl` changes          |

The source is `bundled`, `user` (your config directory), `installed` (a data directory) or `path` (the block's `path`).

The indented lines count the plugin's reloads and list its exports. `--json` prints one object per plugin with the members
`name`, `state`, `kind`, `source`, `path`, `generation`, `error` and `status`.

## Reload a plugin

A plugin reloads in place: windows stay open, and the new generation takes over only if it started cleanly. A reload that
fails leaves the running generation serving, and the plugin's row keeps the reason.

A plugin reloads when:

- Its file changes, such as when you rebuild it or install a new version. For a program that is a directory, any file
  in it counts, except under `__pycache__`, `.venv`, `node_modules`, `.git` and `target`.
- You change its `path` in `config.kdl`.
- It was `failed`, `stopped` or `degraded` and you edit its block in `config.kdl`, its own settings included.

The other plugins are not touched. The old generation's library is unmapped once nothing of it runs; see
[What keeps a retired library mapped](/write-a-plugin#what-keeps-a-retired-library-mapped).

A native library you cannot write (a package's file, or one in a read-only folder) runs from its own file. A library you
can write runs from a copy in `$XDG_CACHE_HOME/gnoblin/modules`, so a build that overwrites the file in place leaves
a running plugin alone. To make a prefix that you unpack yourself run from its own files, install them without write
permission.

A program's reload starts the new program beside the running one. The new one takes over when it says it is ready, and
the old one is stopped. A new program that fails, or is not ready within 5 seconds, leaves the old one serving.

## When a program crashes

A program that ends without being asked to is `crashed`, and everything it registered is removed. It starts again
after 1 second, then 2, then 4. The third crash within 30 seconds makes it `failed`, and it stays stopped until its file
changes or you edit its block in `config.kdl`.

A program that hangs does not hang the session: Gnoblin never waits for it. A call to one of its exports that gets no
answer within 2 seconds fails, and three of those within 30 seconds stop the program.

## Call a plugin's functions

A plugin can export functions by name, such as `osd::show`. You call one from a terminal or from a key.

`gnoblinctl plugin call NAME [ARG...]` runs the export and prints its answer:

```sh
gnoblinctl plugin call osd::show "Volume 40%"
```

Each argument is read as a bare value in `config.kdl` is:

- `true` and `false` are booleans.
- A whole number is an integer, and a number with a fraction is a decimal.
- Anything else is text.

Put `--` before an argument that starts with a dash, such as `-5`. `--json` prints `{"name": ..., "answer": ...}`. A name no
plugin exports, or an export that fails, exits 1 with the reason.

A [shortcut](/guides/shortcuts#call-a-plugin-s-function) with `call` runs an export when you press its key:

```kdl
// ~/.config/gnoblin/config.kdl
shortcuts {
    volume-osd {
        binding "Super+v"
        call "osd::show" "Volume 40%"
    }
}
```

When two plugins export the same name, the one earlier in [load order](#load-order) runs it. The later one waits, marked
`dormant` in `gnoblinctl plugin list`, and takes over when the earlier one stops or reloads without the export.

## Slow plugins

All plugins share one thread, so a plugin that is slow to answer delays the others.

- A callback that runs longer than 2 seconds is a strike against its plugin.
- Three strikes within 30 seconds make the plugin `degraded`. Gnoblin stops it, its keys and frames go to the next plugin,
  and the others keep running.
- A degraded plugin starts again after 1 second, then 2, then 4, or at once when you save `config.kdl`. One that is
  degraded three times within 30 seconds is `failed` and stays stopped until you edit its block or replace its file.

A call that runs on holds the other plugins for at most 30 seconds. Then Gnoblin lets go of them all and removes what they
drew. When the call returns, it starts them all again.

A call that never returns leaves the session without plugins, and nothing in the session can unlock a locked screen.
End the session from another virtual terminal or over SSH; see
[Without a lock screen](/guides/lock-screen#without-a-lock-screen). [Slow callbacks](/write-a-plugin#slow-callbacks) has
the exact limits for plugin authors.

## Read a plugin's log

Every log line about a plugin has a `plugin` field with the plugin's name, and so do the lines the plugin writes itself.
`gnoblinctl log --plugin NAME` shows only those:

```sh
gnoblinctl log --plugin osd --since 10m
```

[Logging](/guides/logging#read-one-plugin-s-records) has more.

## Next: shortcuts

[Shortcuts](/guides/shortcuts) binds keys to programs and to the functions plugins export.
