# Plugins

Gnoblin's desktop is made of plugins. Workspaces, titlebars, the window menu, the launcher and the rest are each a plugin,
and Gnoblin runs many of them at once. The bundled plugins are on from the first login. You turn them off and add your own
in [config.kdl](/guides/configuration-files), and every edit applies when you save the file.

## Bundled plugins

These plugins ship with Gnoblin and run unless `config.kdl` turns them off, except `visual-bell`, which runs only when
`config.kdl` has a `visual-bell` section. The name is the one you write in `config.kdl`.

| Plugin                | What it does                                                                                      |
| --------------------- | ------------------------------------------------------------------------------------------------- |
| `workspace-switcher`  | Makes the [workspaces](/guides/workspaces); `Super+1` to `Super+9` show one                       |
| `window-frames`       | Draws a titlebar and resize handles on every window; turned off, windows have no frame            |
| `window-menu`         | The [window menu](/guides/window-menu); `Alt+F7` and `Alt+F8` move and resize with the arrow keys |
| `window-state`        | Focuses new and clicked windows; answers maximise, minimise, fullscreen, close, move, resize      |
| `alerts`              | Shows Wait and Force quit over a window that stopped answering                                    |
| `pointer-drags`       | `Super` and a left drag moves a window; `Super` and a right drag resizes it                       |
| `workspace-slide`     | A three-finger swipe slides to the next or previous workspace                                     |
| `launcher`            | `Super+space` opens an entry that starts the command you type                                     |
| `notification-toasts` | Serves desktop notifications and shows each one as a toast                                        |
| `system-dialogs`      | Draws the [dialogs](/guides/dialogs) asking for consent, a keyring passphrase or polkit password  |
| `lock-screen`         | Draws the clock and the password entry over a [locked session](/guides/lock-screen)               |
| `shortcuts`           | The [shortcuts](/guides/shortcuts) of its block: key chords that run a command or call an export  |
| `touchpad-gestures`   | The [touchpad gestures](/guides/input-devices#touchpad-gestures) of its block run a command       |
| `autostart`           | Starts the [programs](/guides/autostart) of its block once in the session                         |
| `visual-bell`         | Off until you write `visual-bell true`: a rung bell [flashes](/starting-gnoblin#the-visual-bell)  |
| `window-fades`        | Windows fade in and out and slide to a new place over 200 ms; turned off, they move at once       |
| `media-keys`          | The volume, microphone and media keys run `wpctl` and `playerctl`                                 |

More about what some of them do:

- `workspace-switcher` also binds `Super+Left` and `Super+Right`, which move the focus between the columns of a strip
  workspace.
- `window-state` binds `Super+Shift+H`, which brings back, and focuses, the last-opened window that is still minimised. A minimised window is hidden
  completely, so this key is the way back.
- `notification-toasts` serves `org.freedesktop.Notifications`. Another daemon that holds the name first keeps it, and the
  plugin keeps running; see [Notifications](/services/notifications).
- `media-keys` needs `wpctl` (WirePlumber) and `playerctl` installed.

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

| Key       | Accepted values                                     | Default | Effect                                 |
| --------- | --------------------------------------------------- | ------- | -------------------------------------- |
| `enabled` | `true`, `false`                                     | `true`  | `false` turns the plugin off           |
| `path`    | A path to a `.so` file; `~/` is your home directory | none    | Loads this file instead of searching   |
| `isolate` | `true`, `false`                                     | `false` | Gnoblin reports the plugin as `failed` |
| `command` | A command, as one string                            | none    | Gnoblin reports the plugin as `failed` |

Gnoblin runs every plugin in the compositor's process, so a block that sets `isolate true` or a `command` is not loaded.
`gnoblinctl plugin list` shows it as `failed` with the reason.

Gnoblin watches the file of every plugin that is on, a bundled plugin's too. When the file changes, because you rebuilt it or a
package update replaced it, the plugin reloads; no key asks for that. `watch` was such a key and is gone: a block that still
has it loads as before, and `gnoblinctl config validate` shows a warning that names the line, which does nothing.

A relative `path` is read from the directory the session started in. Write an absolute path or one that starts with `~/`.

## Add a plugin

A plugin is a native library, a `.so` file. [Write a plugin](/write-a-plugin) shows how to build one. To add one:

1. Copy the file, or a symlink to it, into `~/.config/gnoblin/plugins/`.
2. Turn it on in `config.kdl` with its name:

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

In a directory, the plugin `my-osd` is `libmy_osd.so`, as Cargo names it, or `my-osd.so`. `-` and `_` are the same.
Two of those files in one directory are an error that names both.

A file with a bundled plugin's name in your own directory replaces the bundled plugin. The log says which file it replaced.

To load a file kept somewhere else, give the block a `path`:

```kdl
// ~/.config/gnoblin/config.kdl
osd {
    path "~/dev/osd/target/debug/libosd.so"
}
```

`gnoblinctl plugin check FILE` loads a plugin file in a dry run, without a session, and prints `ok` or why it cannot load.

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
plugin osd: on, path ~/dev/osd/target/debug/libosd.so
```

## See what runs

`gnoblinctl plugin list` prints every plugin of the session in load order:

```sh
gnoblinctl plugin list
```

```text
workspace-switcher  running   bundled    /usr/lib64/gnoblin/plugins/libworkspace_switcher.so  generation 1
    generation 1 is running
    0 reload(s) committed, 0 failed
launcher            disabled
osd                 running   path       /home/me/dev/osd/target/debug/libosd.so  generation 3
    generation 3 is running
    2 reload(s) committed, 0 failed
    exports: osd::show
```

Each row has the plugin's name, its state, where its file came from, the file and the running generation. A generation is
one load of the plugin's file: each reload starts a new one. An error, when there is one, ends the row.

| State      | Meaning                                                                          |
| ---------- | -------------------------------------------------------------------------------- |
| `running`  | Loaded and serving                                                               |
| `disabled` | Turned off in `config.kdl`                                                       |
| `missing`  | No file was found for it; the error says where Gnoblin looked                    |
| `failed`   | Its file did not load or start, or it was degraded too often; the error says why |
| `degraded` | Its callbacks ran too long, so it was stopped; it starts again by itself         |
| `stopped`  | It asked to stop; it loads again when its block in `config.kdl` changes          |

The source is `bundled`, `user` (your config directory), `installed` (a data directory) or `path` (the block's `path`).

The indented lines describe the plugin's reloads:

- The reloads committed and failed, a reload that is waiting, and how the last one ended. A failed build is not shown here: `cargo xtask watch-plugin` prints the last one.
- `exports:` lists the functions the plugin exports. One marked `dormant` is held by a plugin earlier in load order.
- `callback budget` counts the plugin's callbacks that ran too long. The line appears after the first one; see
  [Slow plugins](#slow-plugins).

`--json` prints one object per plugin with the members `name`, `state`, `source`, `path`, `generation`, `error` and
`status`.

## Reload a plugin

A plugin reloads in place: windows stay open, and the new generation takes over in one step only if it started cleanly. A
reload that fails leaves the running generation serving, and the plugin's row keeps the reason.

A plugin reloads when:

- Its file changes, such as when you rebuild it or a package update replaces it.
- You change its `path` in `config.kdl`.
- It was `failed`, `stopped` or `degraded` and you edit its block in `config.kdl`, its own settings included.

The other plugins are not touched. [Write a plugin](/write-a-plugin#what-a-reload-keeps) lists what a plugin keeps across a
reload.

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

Every plugin's callbacks run on one thread, the plugin host, so a slow callback delays every plugin. Gnoblin watches each
callback:

1. A callback that runs longer than 2 seconds is a strike against its plugin, and the log names the plugin.
2. Three strikes within 30 seconds make the plugin `degraded`. Gnoblin stops it, and its keys, frames and layouts go to the
   next plugin. The other plugins keep running.
3. A degraded plugin starts again after 1 second, then 2 seconds, then 4 seconds at most. Saving `config.kdl` starts it at
   once.
4. A plugin degraded three times within 30 seconds is `failed`. It stays stopped until you edit its block in `config.kdl`
   or replace its file, such as by rebuilding it.

A callback that never returns cannot be stopped: native code cannot be interrupted. It holds the plugin host thread, so no
plugin receives events until it returns, and editing `config.kdl` does not restart them.

The compositor keeps drawing. A locked session keeps its cover and blocks input, and nothing in the session can unlock it:
end the session from another virtual terminal or over SSH ([without a lock screen](/guides/lock-screen#without-a-lock-screen)).
Keep callbacks short, and move long work to a thread of your own.

## Read a plugin's log

Every log line about a plugin has a `plugin` field with the plugin's name, and so do the lines the plugin writes itself.
`gnoblinctl log --plugin NAME` shows only those:

```sh
gnoblinctl log --plugin osd --since 10m
```

[Logging](/guides/logging#read-one-plugin-s-records) has more.
