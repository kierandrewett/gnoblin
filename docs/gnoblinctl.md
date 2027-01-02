# gnoblinctl

`gnoblinctl` is the command-line client for a running Gnoblin session.

It speaks the IPC version of the Gnoblin release it comes with. A compositor at another IPC version is refused with exit 4,
and the error names both versions.

`gnoblinctl --help` lists the object types this build knows. `gnoblinctl OBJECT --help` lists the verbs and signals of one
type, and `gnoblinctl OBJECT call --help` its methods and their possible values.

This page covers how the client connects, what its exit codes mean, how to read logs, and how to script its output.

## Version

`gnoblinctl --version` prints the client's own version and needs no session:

```sh
gnoblinctl --version
```

```text
gnoblinctl VERSION
```

`gnoblinctl version` asks the running compositor for the Gnoblin version and the
IPC version this connection speaks:

```sh
gnoblinctl version
```

```text
gnoblin VERSION
ipc VERSION
```

## Connection problems

Session commands connect to the compositor's IPC socket. Two environment variables say where it is, and there are no
command-line flags for it:

| Variable             | Accepted values                                    | When it is unset or empty                                |
| -------------------- | -------------------------------------------------- | -------------------------------------------------------- |
| `GNOBLIN_IPC_SOCKET` | The path of the session's socket                   | The socket is `$XDG_RUNTIME_DIR/gnoblin/ipc.sock`        |
| `XDG_RUNTIME_DIR`    | Your login's runtime folder, which your login sets | With no `GNOBLIN_IPC_SOCKET` either, the command exits 3 |

A session started from your login uses the default path, so you set `GNOBLIN_IPC_SOCKET` only to reach another session.

When the socket cannot be reached, the client exits 3 and names the path it
tried:

```sh
GNOBLIN_IPC_SOCKET=/nonexistent/ipc.sock gnoblinctl ping
```

```text
gnoblinctl: cannot-connect: cannot connect to /nonexistent/ipc.sock: No such file or directory (os error 2)
```

To diagnose it:

1. Run `gnoblinctl ping`. Exit 0 with `pong` means the compositor answered.
2. Check the socket path the client used. It is the value of
   `GNOBLIN_IPC_SOCKET`, or `$XDG_RUNTIME_DIR/gnoblin/ipc.sock`.
3. If the compositor answers but a command exits 4, the compositor and the
   client speak different IPC versions. Upgrade the one that is older.

These commands do not need a session, and work before Gnoblin is running:

- `gnoblinctl config validate [FILE]`
- `gnoblinctl plugin check FILE`
- `gnoblinctl plugin watch [DIR]`
- `gnoblinctl log`
- `gnoblinctl ipc dump [FILE]`
- `gnoblinctl completions SHELL`
- `gnoblinctl --version`

## Exit codes

Scripts can rely on these codes:

| Code | Meaning                                                                        |
| ---- | ------------------------------------------------------------------------------ |
| 0    | The command did what it was asked.                                             |
| 1    | The compositor answered with an error, or the command failed at runtime.       |
| 2    | The command line was wrong. A usage message goes to standard error.            |
| 3    | The compositor could not be reached. Start the session.                        |
| 4    | The compositor speaks an IPC version this client cannot use. Upgrade one side. |

A failed command prints one line to standard error, in this form:

```text
gnoblinctl: CODE: message
```

Asking for an object that is not the type the
command names gives `object-unknown` and exit 1:

```sh
gnoblinctl window get 1
```

```text
gnoblinctl: object-unknown: identity 1 is a gnoblin.session, not a gnoblin.window
```

A misspelt property or method is a usage error, so it exits 2 and lists the
values that are accepted:

```text
$ gnoblinctl output get 6 nosuch
```

```text
error: invalid value 'nosuch' for '[PROPERTY]'
  [possible values: name, make, model, modes, mode, scale, supersample, transform, primary, enabled, x, y, width, height, hdr, hdr_refused]
```

## Session commands

- `gnoblinctl ping` exits 0 and prints `pong` when the compositor answers the
  handshake.
- `gnoblinctl status` prints the session state, its revision and the lock. The lock is read from the compositor's `lock`
  node: `locked` from the moment a lock is taken until the cover is gone, `unlocked` otherwise, and `unavailable` when the
  compositor has no lock node or this connection may not read it.
- `gnoblinctl lock` locks the session and waits until the cover is up, then prints `locked`. It exits 0 at once on a
  session that is already locked, and exits 1 with `not-locked` when the lock falls back or does not confirm within
  5 seconds. It never unlocks: only the lock screen's password check does.
- `gnoblinctl logout` ends the session. `poweroff`, `reboot`, `suspend` and `hibernate` ask logind to do what their names say.
    - Each calls the `session` method of the same name and prints the operation's outcome, as
      `gnoblinctl session call ID METHOD` does. It exits 0 when the outcome is `done` and 1 when it `failed`.
    - None asks first: the [power menu](/plugins#bundled-plugins) is the one that does.
    - A session [in a window](/starting-gnoblin#in-a-window) refuses `poweroff`, `reboot` and `suspend` as `unavailable`,
      and `hibernate` is refused `unsupported` when the machine cannot.
- `gnoblinctl version` prints the Gnoblin and IPC versions.

```sh
gnoblinctl status
```

```text
state     running
revision  1880
lock      unlocked
```

With `--json`, `status` prints one object:

```sh
gnoblinctl status --json
```

```text
{"lock_available":true,"lock_state":"unlocked","revision":1880,"state":"running"}
```

## Objects

Each object type the compositor exposes has a command named after it, such as `output`, `window` or `workspace`. These are
the verbs:

- `gnoblinctl OBJECT list` lists the live objects of that type.
- `gnoblinctl OBJECT get ID [PROPERTY]` prints one object, or one property of it.
- `gnoblinctl OBJECT watch [ID] [--count N]` prints observations as they arrive.
  `--count N` stops after N observations. An object that emits no signal prints
  nothing until it is stopped.
- `gnoblinctl OBJECT call ID METHOD [NAME=VALUE]...` calls a declared method and
  waits for its operation to finish.

Not every type takes every verb. [Object types](#object-types) lists what each one has.

| Argument     | Accepted values                                             | When it is left out                      | Find a valid one                                     |
| ------------ | ----------------------------------------------------------- | ---------------------------------------- | ---------------------------------------------------- |
| `ID`         | A whole number: the object's identity                       | `watch` follows every object of the type | The first column of `gnoblinctl OBJECT list`         |
| `PROPERTY`   | One property the type declares                              | `get` prints every property              | `gnoblinctl OBJECT get --help` lists them with types |
| `METHOD`     | One method the type declares                                | Required                                 | [Object types](#object-types)                        |
| `NAME=VALUE` | A parameter of the method, with a value of its type (below) | Optional parameters keep their value     | A call without a required one names what it needs    |
| `--count N`  | A whole number of observations                              | `watch` runs until it is stopped         | Any count                                            |

```sh
gnoblinctl output list
```

`output list` shows each output's id and type, then two lines that give its numbers. See
[how a monitor's numbers read](/guides/monitors#read-a-monitor-s-numbers):

```text
6	gnoblin.output
NESTED-1  1280x800@60  scale 1.50  supersample 2.00
          logical 853x533  render 2560x1600 @3.00
```

With `--json`, each output also has `logical` and `render` sizes and an `effective_scale`. One property prints as its
bare value:

```sh
gnoblinctl output get 6 width
```

```text
853
```

### Object types

`gnoblinctl OBJECT --help` lists the verbs and signals of one type, and `gnoblinctl OBJECT call --help` its methods with
their possible values.

| Command          | Verbs                          | Methods                                                                                                                                                                                                             | Signals                                                                                                                        |
| ---------------- | ------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------ |
| `config`         | `list`, `watch`                | none; [Config](#config) has its other verbs                                                                                                                                                                         | `reload_failed`, `reloaded`                                                                                                    |
| `eis`            | `list`, `watch`, `call`        | `open`, `close`                                                                                                                                                                                                     | none                                                                                                                           |
| `idle`           | `list`, `get`, `watch`, `call` | `inhibit`, `uninhibit`                                                                                                                                                                                              | none                                                                                                                           |
| `input_devices`  | `list`, `get`, `watch`, `call` | `set`, `clear`                                                                                                                                                                                                      | none                                                                                                                           |
| `operation`      | `list`, `watch`                | none                                                                                                                                                                                                                | `completed`                                                                                                                    |
| `output`         | `list`, `get`, `watch`, `call` | `apply`                                                                                                                                                                                                             | `closed`, `added`, `changed`, `removed`                                                                                        |
| `plugin_host`    | `list`, `get`, `watch`         | none                                                                                                                                                                                                                | none                                                                                                                           |
| `portal_ui`      | `list`, `watch`, `call`        | `file_chooser`, `app_chooser`, `print`, `account`, `wallpaper`, `background`, `dynamic_launcher`, `screen_cast`, `remote_desktop`, `input_capture`, `screenshot`, `pick_color`, `secret`, `cancel`                  | none                                                                                                                           |
| `portal_outcome` | `list`, `watch`, `call`        | `handled`, `cancelled`, `declined`, `error`                                                                                                                                                                         | none                                                                                                                           |
| `request`        | `list`, `watch`, `call`        | `claim`, `answer`, `decline`                                                                                                                                                                                        | `offered`, `finished`                                                                                                          |
| `seat`           | `list`, `get`, `watch`         | none                                                                                                                                                                                                                | none                                                                                                                           |
| `session`        | `list`, `get`, `watch`, `call` | `logout`, `poweroff`, `reboot`, `suspend`, `hibernate`, `relay_sleep`, `relay_lock`, `delay_sleep`, `release_sleep_delay`                                                                                           | `ready`, `bell`, `reload_requested`, `lock_state_changed`, `before_sleep`, `after_sleep`, `lock_requested`, `unlock_requested` |
| `settings`       | `list`, `get`, `watch`         | none                                                                                                                                                                                                                | none                                                                                                                           |
| `window`         | `list`, `get`, `watch`, `call` | `focus`, `present`, `kill`, `close`, `set_minimized`, `set_maximized`, `set_fullscreen`, `move`, `resize`, `set_opacity`, `set_scale`, `set_offset`, `reset_visuals`, `set_workspace`, `set_output`, `request_menu` | `closed`, `created`, `changed`, `menu_requested`                                                                               |
| `workspace`      | `list`, `get`, `watch`         | none                                                                                                                                                                                                                | `created`, `removed`                                                                                                           |

These figures are for a tool that shows how the session is running. The compositor sets them, so they are read-only. It
publishes each object at most four times a second, and only while a figure changes. Before the first publication a number
reads 0 and a text reads empty (`none` for `pointer_surface` and `pointer_owner_kind`).

`gnoblinctl plugin_host get ID` shows what the one thread that runs every plugin is doing. A callback that runs long stalls
the callbacks of every other plugin until it returns.

| Property          | Type         | Values                                     | Meaning                                                                                            |
| ----------------- | ------------ | ------------------------------------------ | -------------------------------------------------------------------------------------------------- |
| `turn_max_ms`     | number       | 0 or more milliseconds                     | The longest callback the thread ran in the last second. One still running counts. 0 when none ran. |
| `turn_max_plugin` | text         | A plugin's name in `config.kdl`, or empty  | The plugin that ran that callback. Empty while `turn_max_ms` is 0.                                 |
| `strikes`         | list of text | One `name:count` per plugin, in load order | The plugin's callback-budget strikes inside the last 30 seconds. Three degrade the plugin.         |

`gnoblinctl seat get ID` shows where the main seat's pointer is, what is under it and how its keyboard is set.

| Property             | Type         | Values                                                            | Meaning                                                                                                                 |
| -------------------- | ------------ | ----------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------- |
| `pointer_output`     | text         | An output's connector, such as `DP-1`, or empty                   | The output the pointer is on. Empty while it is over none.                                                              |
| `pointer_x`          | number       | Logical pixels                                                    | The pointer's distance from that output's left edge.                                                                    |
| `pointer_y`          | number       | Logical pixels                                                    | The pointer's distance from that output's top edge.                                                                     |
| `pointer_surface`    | text         | `window`, `popup`, `layer`, `plugin`, `none`                      | What the pointer is over: a window, a menu or tooltip, a bar or launcher, a node a plugin drew, or the bare background. |
| `pointer_owner_kind` | text         | `plugin`, `client`, `none`                                        | Whether a plugin or an application owns it.                                                                             |
| `pointer_owner`      | text         | A plugin's name, an application id, a layer namespace, or empty   | The owner's name. Empty when it is not known.                                                                           |
| `keyboard_layout`    | text         | An XKB layout such as `us`, or a layout and variant `gb+dvorak`   | The layout in use. Empty while the configuration names none.                                                            |
| `modifiers`          | list of text | `shift`, `ctrl`, `alt`, `super`, `altgr`, `caps-lock`, `num-lock` | The modifiers in effect, held, latched or locked, in that order.                                                        |

Other objects have figures of the same kind. Each reads 0 or false until it is first published.

| Object    | Property                   | Type   | Meaning                                                                     |
| --------- | -------------------------- | ------ | --------------------------------------------------------------------------- |
| `output`  | `gpu_memory_target_bytes`  | number | Bytes of the output's render target.                                        |
| `output`  | `gpu_memory_scratch_bytes` | number | Bytes of its effect scratch targets.                                        |
| `output`  | `gpu_memory_staging_bytes` | number | Bytes of its upload and readback buffers.                                   |
| `output`  | `gpu_memory_views_bytes`   | number | Bytes of the pictures of the Views it draws.                                |
| `output`  | `gpu_memory_capture_bytes` | number | Bytes that screen capture keeps of its last frame.                          |
| `output`  | `gpu_memory_bytes`         | number | The sum of those five.                                                      |
| `output`  | `gpu_memory_clients_bytes` | number | Bytes of every client's live buffers, the same on every output.             |
| `output`  | `gpu_memory_budget_bytes`  | number | The session's memory budget in bytes, 0 when it is off.                     |
| `output`  | `gpu_memory_refused_total` | number | Requests the budget refused since the session began.                        |
| `output`  | `gpu_memory_evicted_total` | number | Bytes the budget evicted from caches since the session began.               |
| `window`  | `buffer_scale`             | number | The buffer scale the client committed with, 1 or more. 1 for an X11 window. |
| `window`  | `xwayland`                 | bool   | Whether it is an X11 window.                                                |
| `window`  | `commit_rate`              | number | How many times a second the client committed, over the last second.         |
| `session` | `window_count`             | number | How many windows the session manages.                                       |
| `session` | `client_count`             | number | How many clients are connected to the Wayland socket.                       |
| `session` | `layer_surface_count`      | number | How many layer surfaces, such as bars and launchers, clients made.          |
| `session` | `popup_count`              | number | How many menus and tooltips are open.                                       |

```sh
gnoblinctl plugin_host list
gnoblinctl plugin_host get 7 turn_max_plugin
```

The `session` methods `relay_sleep`, `relay_lock`, `delay_sleep` and `release_sleep_delay` carry logind's sleep and lock
requests to plugins.

`gnoblinctl workspace list` shows the desktop's workspaces, in its order. Each one has:

- `desktop_id`: the id the `workspace-switcher` block of `config.kdl` gives it, such as `main`.
- `name`: its name.
- `output`: the output that shows it, or empty when no output does.
- `active`: whether it is the active workspace.

While no plugin names any workspace, the list is empty. To move a window to one of them, pass its id to the window's
`set_workspace`. The desktop moves the window as the window menu's "Move to workspace" does:

```sh
gnoblinctl workspace list
gnoblinctl window call 6 set_workspace workspace=9
```

Calling a method takes its parameters by name. Leaving out a parameter the method
requires is refused with an error that names the ones it needs. A parameter the schema
marks optional may be left out, and the method keeps the value it has: `output apply`
takes only the settings it changes.

A value is written for its parameter's type:

| Type          | Format                                              | Example            |
| ------------- | --------------------------------------------------- | ------------------ |
| `bool`        | `true` or `false`                                   | `value=true`       |
| `int`         | A whole number, with `-` when it is negative        | `x=-40`            |
| `uint`        | A whole number with no sign                         | `width=800`        |
| `double`      | A decimal number                                    | `opacity=0.8`      |
| `string`      | Any text; quote it for the shell when it has spaces | `name="Two words"` |
| `bytes`       | Hexadecimal, two digits for each byte               | `data=00ff`        |
| `object:TYPE` | The identity of an object of that type              | `workspace=9`      |
| `list<TYPE>`  | A JSON array of values of that type                 | `ids=[1,2]`        |

A value that does not fit its type, an unknown parameter and a parameter given twice exit 2 before anything is sent.

```sh
gnoblinctl window call 6 set_opacity
gnoblinctl output call 6 apply supersample=2
```

## Config

- `gnoblinctl config get` prints the configuration the compositor last accepted.
- `gnoblinctl config reload` asks the session to read `config.kdl` and its includes again, and to apply what changed,
  plugin blocks included.
- `gnoblinctl config validate [FILE]` checks a `config.kdl`, and every file it includes, with the runtime's own reader. With
  no `FILE` it checks the file the running session reads (`gnoblin --config FILE`, else its `config.kdl`), or the
  `config.kdl` in your config directory when no session answers. It needs no session.

```sh
gnoblinctl config validate                 # ~/.config/gnoblin/config.kdl
gnoblinctl config validate ./other.kdl     # a file you name
```

```text
valid
```

A file with a problem exits 1 with `invalid-config`, and every message names the file, line and column of the setting it
is about, with a path relative to the config directory for a file it included:

```text
gnoblinctl: invalid-config: error: conf.d/20-bad.kdl:3:18: monitors.global-scale: expected an integer from 0 through 4
```

Some findings are warnings. They print after `valid`, and the exit code stays 0:

- A top-level section whose name is within two typing mistakes of a compositor section (`cursr` for `cursor`). Any other
  unknown section is taken to be a plugin's and is not reported.
- `hdr true` in an `output` section when `compositor.renderer` is `software`, which draws every monitor in SDR.
- With no `FILE`, each monitor the running session could not switch to HDR as its section asks, with the session's reason
  (the monitor or its cable does not support HDR, for example). This is the `output` object's `hdr_refused`.

A valid file is followed by one line for each plugin it has a block for, in [load order](/plugins#load-order): whether the
plugin is on, whether it is bundled, and its `path`. With `--json`, the `plugins` member lists every plugin, bundled ones
without a block included.

```text
valid
plugin launcher: off, bundled
plugin osd: on, path ~/dev/osd/target/debug/libosd.so
```

`watch` is not a key of a plugin block: Gnoblin watches the file of every plugin that is on. A block that sets it is valid,
with a warning that names the line, and the line does nothing.

A `config.kdl` that is not there is valid when you did not name it. It prints a `note:` that the session starts from the
built-in configuration. A file you name must exist.

Any file `config validate` is given is read as `config.kdl`. A file that is not UTF-8, such as a plugin's `.so` file, is
refused with `cannot read it: it is not valid UTF-8`.

`config reload` reads `config.kdl` and its includes again, applies what changed and replies with the revision:

```sh
gnoblinctl config reload
```

```text
reloaded: revision 3
```

- An error that leaves no document keeps the running configuration, and the command exits 1 with the error. Examples are
  a syntax error, an unreadable include, anything but `true` or `false` where a boolean belongs (or `"inherit"`, where a
  setting takes it), and a property on a block. [Reload config.kdl](/guides/configuration-files#reload-config-kdl) lists
  them all.
- A section that reads but does not validate keeps the value it had and is reported as a note, and the command exits 0.

## Plugins

`config.kdl` is the only control for plugins: edit a plugin's block to turn it on or off or point it at another file, and the
session applies the edit when the file is saved. [Plugins](/plugins) covers the blocks. `gnoblinctl` reads the plugins,
calls their exports and rebuilds a plugin you are writing.

- `gnoblinctl plugin list` prints every plugin of the session in load order: its name, its state, what its file is, where
  its file came from (`bundled`, `user`, `installed` or `path`), the file, the running generation and the last error.
- `gnoblinctl plugin call NAME [ARG...]` runs the function a plugin exports as `NAME` and prints its answer.
- `gnoblinctl plugin check FILE [--json]` loads a plugin file in a dry run, with no session, and prints `ok`, or the
  loader's reason and exits 1. Use it before you turn a new plugin on.
- `gnoblinctl plugin watch [DIR]` rebuilds a plugin you are writing on every save. See [Rebuild on save](#rebuild-on-save).

```sh
gnoblinctl plugin list
```

```text
window-frames  running   native      bundled    /usr/lib64/gnoblin/plugins/libwindow_frames.so  generation 1
    generation 1 is running
    0 reload(s) committed, 0 failed
launcher       disabled
```

What the file is reads `native` for a library the session loads, or `python`, `node` or `executable` for a program plugin.
It is left out when no file was found.

The state is one of `running`, `disabled`, `missing`, `failed`, `degraded` or `stopped`; [See what runs](/plugins#see-what-runs)
says what each means. Indented under each loaded plugin are:

- Its reloads committed and failed, a reload that is waiting, and the last reload's outcome.
- `exports:` and the names of the functions it exports, with `dormant` on a name a plugin earlier in load order holds.
- `callback budget`, once one of its callbacks has run past the budget: its strikes in the last 30 seconds and its overruns
  in all. See [Slow plugins](/plugins#slow-plugins).

With `--json`, `plugin list` prints one object per plugin with the members `name`, `state`, `kind` (what the file is),
`source`, `path`, `generation`, `error` and `status`, and `plugin call` prints `{"name": ..., "answer": ...}`.

```sh
gnoblinctl plugin call osd::show "Volume 40%"
```

Each `ARG` is read as a bare value in `config.kdl` is: `true`, `false`, an integer, a decimal number, or else text. Put `--`
before an argument that starts with a dash. A name no plugin exports, or an export that fails, exits 1 with the reason.

`plugin list` and `plugin call` need the session owner's connection, as `config reload` does. A session that runs no plugin
host answers `no-plugin-host`.

### Rebuild on save

`gnoblinctl plugin watch` runs `cargo build` in a plugin's folder, then again each time you save a file under it, until
you stop it with `Ctrl+C`. It needs no session, and Gnoblin itself never runs cargo:

- A build that succeeds rewrites the library. A session that runs the plugin from that file loads it at once.
- A build that fails prints the compiler's errors and leaves the library as it was, so the running plugin stays.
- A save counts when the file is a `.rs` file, `Cargo.toml` or `Cargo.lock`. Files in `target` and in folders whose
  name starts with `.` do not count.

```sh
cd ~/dev/myplugin
gnoblinctl plugin watch --debounce 300
```

```text
watching /home/user/dev/myplugin (Ctrl-C to stop)
built /home/user/dev/myplugin/target/debug/libmyplugin.so in 3.9s; a session that runs it loads it
changed /home/user/dev/myplugin/src/lib.rs
built /home/user/dev/myplugin/target/debug/libmyplugin.so in 2.1s; a session that runs it loads it
```

| Argument        | Accepted values                                   | Default               | Effect                                                            |
| --------------- | ------------------------------------------------- | --------------------- | ----------------------------------------------------------------- |
| `DIR`           | A folder with a `Cargo.toml`, or the `Cargo.toml` | The working directory | The plugin project to build and watch                             |
| `--release`     | A flag                                            | Off                   | Builds with cargo's release profile, into `target/release`        |
| `--once`        | A flag                                            | Off                   | Builds once and exits: 0 when the build succeeds, 1 when it fails |
| `--debounce MS` | A whole number of milliseconds                    | `100`                 | Quiet time after a save before the build, so a burst is one build |
| `-- ARGS`       | Any `cargo build` arguments                       | None                  | Passed to `cargo build`, such as `-- --features x`                |

A folder that does not exist exits 1. A session loads the new library only when its plugin block points at the file the
build writes: `target/debug/lib<name>.so`, or `target/release/lib<name>.so` with `--release`.

## Logs

`gnoblinctl log` prints the records in `gnoblin.jsonl`, oldest first. Each option narrows what it prints:

| Option                | Accepted values                                                                                | Default                       |
| --------------------- | ---------------------------------------------------------------------------------------------- | ----------------------------- |
| `--dir DIR`           | The log folder to read                                                                         | `$XDG_STATE_HOME/gnoblin/log` |
| `--level LEVEL`       | `TRACE`, `DEBUG`, `INFO`, `WARN` or `ERROR`, in any case; keeps that level and above           | Every level                   |
| `--role ROLE`         | A process role, as the records' `role` shows it, such as `compositor`                          | Every role                    |
| `--target TARGET`     | An event target, matched exactly                                                               | Every target                  |
| `--plugin NAME`       | A plugin name as `plugin list` shows it; keeps records whose `plugin` field is it              | Every record                  |
| `--since TIME`        | An RFC 3339 time such as `2026-11-06T09:00:00Z`, or an age: a number with `s`, `m`, `h` or `d` | No bound                      |
| `--until TIME`        | The same forms as `--since`                                                                    | No bound                      |
| `--limit N`           | A whole number from 1; prints the last N records that match                                    | `100`                         |
| `--follow`            | A flag; keeps printing new records until interrupted. Not with `--until`                       | Off                           |
| `--interval DURATION` | A whole number with `ms` or `s`, above zero, such as `2s`. Needs `--follow`                    | `500ms`                       |

A `TIME`, `N` or `DURATION` in another form exits 2.

```sh
gnoblinctl log --level WARN --since 10m --limit 50
gnoblinctl log --follow --interval 2s
gnoblinctl log --plugin window-menu --since 1h
```

With `--json`, each record is one JSON object with the keys `component`,
`fields`, `level`, `message`, `role`, `target` and `time_ms`:

```sh
gnoblinctl --json log --limit 1
```

If the log file does not exist, the command exits 1 and names the file it
looked for:

```sh
gnoblinctl log --dir /nonexistent
```

```text
gnoblinctl: log: no log file at /nonexistent/gnoblin.jsonl
```

## Output for scripts

Add `--json` before or after any command for machine-readable output. Object
commands return an `objects` array, or a `value` for a single property:

```sh
gnoblinctl --json output get 6 width
```

```text
{"id":6,"property":"width","value":1024}
```

Read exit codes, not the text, to decide whether a command succeeded.

## IPC dump

`gnoblinctl ipc dump` decodes recorded IPC frames into readable lines. Secret
payloads are dropped. It reads standard input when no file is given, or when
the file is `-`:

```sh
gnoblinctl ipc dump FILE
gnoblinctl ipc dump -
```

## Shell completion

`gnoblinctl completions SHELL` writes a completion script for `bash`, `zsh` or
`fish` to standard output. `--output PATH` writes it to a file instead:

```sh
gnoblinctl completions bash --output PATH
gnoblinctl completions zsh --output PATH
```

Source the file from your shell's startup file, or copy it into the directory
your shell reads completions from.

## Help

`gnoblinctl --help` lists the commands. `gnoblinctl COMMAND --help` describes one
command and its arguments.

## Next: write a plugin

To change what the desktop does beyond `config.kdl`, [write a plugin](/write-a-plugin) in Rust.
