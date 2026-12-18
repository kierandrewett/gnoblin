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

Session commands connect to the compositor's IPC socket. The socket is
`$GNOBLIN_IPC_SOCKET` when that is set, and otherwise
`$XDG_RUNTIME_DIR/gnoblin/ipc.sock`. There are no command-line flags for the
socket path.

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

These commands do not connect to a session, and work before Gnoblin is running:

- `gnoblinctl config validate [FILE]`
- `gnoblinctl completions SHELL`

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

Each object the compositor exposes has a command named after its type, such as
`output`, `window` or `workspace`. Every object type takes these verbs, except
that a type with no methods has no `call`:

- `gnoblinctl OBJECT list` lists the live objects of that type.
- `gnoblinctl OBJECT get ID [PROPERTY]` prints one object, or one property of it.
- `gnoblinctl OBJECT watch [ID] [--count N]` prints observations as they arrive.
  `--count N` stops after N observations. An object that emits no signal prints
  nothing until it is stopped.
- `gnoblinctl OBJECT call ID METHOD [NAME=VALUE]...` calls a declared method and
  waits for its operation to finish.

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

`gnoblinctl OBJECT call --help` lists the methods that one type declares, with
their possible values, and `gnoblinctl OBJECT --help` names its signals. The
methods that exist are:

- `output`: `apply`
- `window`: `focus`, `present`, `kill`, `close`, `set_minimized`,
  `set_maximized`, `set_fullscreen`, `move`, `resize`, `set_opacity`,
  `set_scale`, `set_offset`, `reset_visuals`, `set_workspace`, `set_output`,
  `request_menu`
- `session`: `logout`, `poweroff`, `reboot`, `suspend`, `hibernate`, and the members that carry logind's sleep and lock
  requests to plugins: `relay_sleep`, `relay_lock`, `delay_sleep` and `release_sleep_delay`

`workspace` declares no methods, so it has no `call` verb. The `session` signals
are `ready`, `bell`, `reload_requested`, `lock_state_changed`, `before_sleep`,
`after_sleep`, `lock_requested` and `unlock_requested`. The `window` signal
`menu_requested` is declared in the same way.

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

```sh
gnoblinctl window call 6 set_opacity
gnoblinctl output call 6 apply supersample=2
```

## Config

- `gnoblinctl config get` prints the configuration the compositor last accepted.
- `gnoblinctl config reload` asks the session to read `config.kdl` and its includes again, and to apply what changed,
  plugin blocks included.
- `gnoblinctl config validate [FILE]` checks a `config.kdl`, and every file it includes, with the runtime's own reader. With
  no `FILE` it checks the `config.kdl` in your config directory. It needs no session.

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

A block that still has the removed key `watch` is valid, with a warning that names the line.

```text
valid
plugin launcher: off, bundled
plugin osd: on, path ~/dev/osd/target/debug/libosd.so
```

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

- `gnoblinctl plugin list` prints every plugin of the session in load order: its name, its state, where its file came from
  (`bundled`, `user`, `installed` or `path`), the file, the running generation and the last error.
- `gnoblinctl plugin call NAME [ARG...]` runs the function a plugin exports as `NAME` and prints its answer.
- `gnoblinctl plugin check FILE [--json]` loads a plugin file in a dry run, with no session, and prints `ok`, or the
  loader's reason and exits 1. Use it before you turn a new plugin on.
- `gnoblinctl plugin watch [DIR]` runs `cargo build` in a plugin's folder, then again on every save of a Rust file or a
  `Cargo.toml` under it, until you stop it with `Ctrl+C`. See [Rebuild on save](#rebuild-on-save).

```sh
gnoblinctl plugin list
```

```text
window-frames  running   bundled    /usr/lib64/gnoblin/plugins/libwindow_frames.so  generation 1
    generation 1 is running
    0 reload(s) committed, 0 failed
launcher       disabled
```

The state is one of `running`, `disabled`, `missing`, `failed`, `degraded` or `stopped`; [See what runs](/plugins#see-what-runs)
says what each means. Indented under each loaded plugin are:

- Its reloads committed and failed, a reload that is waiting, and the last reload's outcome.
- `exports:` and the names of the functions it exports, with `dormant` on a name a plugin earlier in load order holds.
- `callback budget`, once one of its callbacks has run past the budget: its strikes in the last 30 seconds and its overruns
  in all. See [Slow plugins](/plugins#slow-plugins).

With `--json`, `plugin list` prints one object per plugin with the members `name`, `state`, `source`, `path`,
`generation`, `error` and `status`, and `plugin call` prints `{"name": ..., "answer": ...}`.

```sh
gnoblinctl plugin call osd::show "Volume 40%"
```

Each `ARG` is read as a bare value in `config.kdl` is: `true`, `false`, an integer, a decimal number, or else text. Put `--`
before an argument that starts with a dash. A name no plugin exports, or an export that fails, exits 1 with the reason.

`plugin list` and `plugin call` need the session owner's connection, as `config reload` does. A session that runs no plugin
host answers `no-plugin-host`.

### Rebuild on save

`plugin watch` needs no session. The session that runs the plugin's library loads each new build, and a build that fails
prints the compiler's errors and leaves the library as it was, so the running plugin stays.

```sh
gnoblinctl plugin watch ~/dev/myplugin
```

- `DIR` is the plugin's folder, or its `Cargo.toml`. Without it, the command uses the working directory.
- `--release` builds with cargo's release profile.
- `--once` builds once and exits with the build's status.
- `--debounce MS` sets how long to wait after a save for the next one before building. The default is 100 ms.
- Arguments after `--` go to `cargo build`, such as `-- --features x`.

## Logs

`gnoblinctl log` prints the records in `gnoblin.jsonl`, oldest first. The file
is read from `--dir`, which defaults to `$XDG_STATE_HOME/gnoblin/log`.

- `--level LEVEL` keeps records at this level or above: `TRACE`, `DEBUG`,
  `INFO`, `WARN` or `ERROR`.
- `--role ROLE` keeps records written by one process role, such as `compositor`.
- `--target TARGET` keeps records whose event target matches exactly.
- `--plugin NAME` keeps records about one plugin: those whose `plugin` field is `NAME` exactly. `plugin list` shows the
  names.
- `--since TIME` and `--until TIME` bound the records by time. `TIME` is an
  RFC 3339 timestamp such as `2026-11-06T09:00:00Z`, or an age such as `10m`,
  `2h` or `1d`. Anything else exits 2.
- `--limit N` prints the last N records that match, in the order they were written. The default is 100.
- `--follow` keeps printing new records as they are written. It polls every
  `--interval`, which is `500ms` or `2s` and defaults to `500ms`, until it is
  interrupted.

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
