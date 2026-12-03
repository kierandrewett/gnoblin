# gnoblinctl

`gnoblinctl` is the command-line client for a running Gnoblin session.

It speaks IPC 0.2.0. A compositor at another IPC version is refused with exit 4, and the error names both versions.

`gnoblinctl --help` lists the object types this build knows. `gnoblinctl OBJECT --help` lists the verbs and signals of one
type, and `gnoblinctl OBJECT call --help` its methods and their possible values.

This page covers how the client connects, what its exit codes mean, how to read logs, and how to script its output.

## Version

`gnoblinctl --version` prints the client's own version and needs no session:

```sh
gnoblinctl --version
```

```text
gnoblinctl 0.2.0-alpha.0
```

`gnoblinctl version` asks the running compositor for the Gnoblin version and the
IPC version this connection speaks:

```sh
gnoblinctl version
```

```text
gnoblin 0.2.0
ipc 0.2.0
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
- `gnoblinctl shell list`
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
  [possible values: name, make, model, modes, mode, scale, supersample, transform, primary, enabled, x, y, width, height]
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
gnoblinctl output get 6 width
```

```text
1024
```

`gnoblinctl OBJECT call --help` lists the methods that one type declares, with
their possible values, and `gnoblinctl OBJECT --help` names its signals. The
methods that exist are:

- `output`: `apply`
- `window`: `focus`, `present`, `kill`, `close`, `set_minimized`,
  `set_maximized`, `set_fullscreen`, `move`, `resize`, `set_opacity`,
  `set_scale`, `set_offset`, `reset_visuals`, `set_workspace`, `set_output`,
  `request_menu`
- `session`: `logout`, `poweroff`, `reboot`, `suspend`, `hibernate`

`workspace` declares no methods, so it has no `call` verb. The `session` signals
are `ready`, `bell`, `reload_requested` and `lock_state_changed`. The `window`
signal `menu_requested` is declared in the same way.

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
- `gnoblinctl config reload` asks the session to re-read its configuration. With a `config.kdl` the compositor reads the
  files itself and the shell module is not reloaded. Without one, the request goes to the session's runtime, which commits
  its document again.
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
- An `output` section the compositor will refuse, such as a `transform` other than `normal`.

A `config.kdl` that is not there is valid when you did not name it. It prints a `note:` that the session starts from the
built-in configuration. A file you name must exist.

Any file `config validate` is given is read as `config.kdl`. A file that is not UTF-8, such as a shell module, is refused
with `cannot read it: it is not valid UTF-8`.

A session that has a `config.kdl` answers `config reload` itself and leaves the shell module alone. It reads `config.kdl` and
its includes again, applies what changed and replies with the revision:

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

## Shell

- `gnoblinctl shell list` prints every shell module `gnoblin` can run, in the order it looks, and marks the one that would run.
  With none, it says that the built-in desktop runs. It needs no session, and it is the table `gnoblin --list-shells` prints.
- `gnoblinctl shell status` prints the running shell's generation, how many reloads committed and failed, the last outcome and
  the last failed build.
    - A shell module that failed its start begins with `state: failed` and the error until a reload loads it.
    - `--json` adds `state` (`running`, `failed` or `stopped`) and `error`.
- `gnoblinctl shell reload` asks the shell to reload and waits until it has: a reload runs on the shell's own thread between its
  callbacks, so the command reads the status until one has finished.
- `gnoblinctl shell watch [PATH] [--once]` reloads the shell each time its module (default: the one `gnoblin` finds) is rebuilt,
  until interrupted; `--once` exits after the first reload, with that reload's exit code.

```sh
gnoblinctl shell reload
```

```text
reloaded: generation 3
```

A reload that cannot take over leaves the running shell serving, exits 1 and prints the shell host's own text:

```text
gnoblinctl: reload-failed: reload of /home/me/dev/tiler/target/debug/libtiler.so failed, still running generation 2: /home/me/dev/tiler/target/debug/libtiler.so: cannot load the shell library: file too short
```

The shell members are the session owner's, as `config reload` is. A session whose shell module is not in the compositor's
process (the built-in desktop runs, or `--isolate`) answers `no-shell`.

## Logs

`gnoblinctl log` prints the records in `gnoblin.jsonl`, oldest first. The file
is read from `--dir`, which defaults to `$XDG_STATE_HOME/gnoblin/log`.

- `--level LEVEL` keeps records at this level or above: `TRACE`, `DEBUG`,
  `INFO`, `WARN` or `ERROR`.
- `--role ROLE` keeps records written by one process role, such as `compositor`.
- `--target TARGET` keeps records whose event target matches exactly.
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
