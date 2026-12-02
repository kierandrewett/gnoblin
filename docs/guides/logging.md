# Logging

Gnoblin writes its log to the journal and, by default, to a file. The compositor, the portals and the other background
services all write to it.

## Console format

`GNOBLIN_LOG_FORMAT` chooses what a process prints. The log file records every event whatever the format. An unknown value is ignored, the configured format applies, and a warning names the valid values.

| Value            | What it prints                                                              |
| ---------------- | --------------------------------------------------------------------------- |
| `auto` (default) | Journal, `<N>` lines, pretty or plain, chosen as described below            |
| `journal`        | Native journal entries; `<N>` lines on stderr if the journal is unreachable |
| `journal-stream` | `<N>component: message` lines, with the priority read by systemd            |
| `pretty`         | Coloured `LEVEL  role/component  message  key=value` lines                  |
| `plain`          | `LEVEL  role/component  message  key=value` lines, without colour           |
| `json`           | One JSON object per line                                                    |
| `off`            | Nothing; only the log file records                                          |

`auto` looks at the environment. It uses the native journal when systemd connects stderr to the journal and the journal socket exists. It uses `journal-stream` when only stderr reaches the journal. Otherwise it uses `pretty` on a terminal and `plain` elsewhere.

## Choose what is logged

`GNOBLIN_LOG` sets the level for each component: a comma-separated list of `component:level` pairs, where `*` names every
component that has no entry of its own.

```sh
GNOBLIN_LOG=wayland:debug,compositor:info,*:warn
```

A bad entry is refused with a named error and the default applies. The `[logging]` section of `config.toml` sets the same
levels, and `GNOBLIN_LOG` overrides it.

```toml
# ~/.config/gnoblin/config.toml

[logging]
# Record events whose target is gnoblin at debug level, and everything else at warn.
level = "gnoblin=debug,warn"
# Keep the log file, rotate it at 50 MB and keep three older copies.
file = true
max-size-mb = 50
```

| Setting       | Accepts                               | Default | Effect                                                                    |
| ------------- | ------------------------------------- | ------- | ------------------------------------------------------------------------- |
| `console`     | `auto`, `pretty` or `off`             | `auto`  | What is printed on standard error. `auto` uses the journal under systemd. |
| `level`       | A filter such as `gnoblin=debug,warn` | `info`  | Which events are recorded, by level and by target.                        |
| `file`        | `true` or `false`                     | `true`  | Whether events are appended to `gnoblin.jsonl`.                           |
| `dir`         | A directory path                      | empty   | The log directory. Empty means the state directory's `gnoblin/log`.       |
| `max-size-mb` | A whole number from 0 to 1048576      | `0`     | Rotate the file past this size. 0 never rotates.                          |

Each process reads the `[logging]` section once, when it starts, so a change takes effect in the next session.

Libraries such as Smithay log through `tracing`, not through a component, so they follow the default level. `GNOBLIN_LOG=debug`
turns their debug lines on as well. A value in `tracing`'s own syntax, such as `smithay=debug,warn`, is accepted too: it filters
the console and the log file the same way and sets no component level.

## Reading the journal

Under systemd each record goes to the journal with `SYSLOG_IDENTIFIER=gnoblin-<role>`, a `PRIORITY` from its level, and the fields `GNOBLIN_ROLE`, `GNOBLIN_COMPONENT` and `GNOBLIN_TARGET`. For a user session service, read it with `--user`:

```sh
journalctl --user -t gnoblin-compositor GNOBLIN_COMPONENT=wayland -p warning -f
```

This follows warnings and errors from the compositor's `wayland` component. The journal keeps only what the console sends. The log file keeps every event that passes `GNOBLIN_LOG`, so it is the place to look after a crash or when the journal has rotated.

## Reading the log file

Every record goes to `gnoblin.jsonl` in the log directory, one JSON object per line. The directory is `$XDG_STATE_HOME/gnoblin/log` by default. Three settings in the `[logging]` section change the file:

- `file = false` stops writing it. The console still prints.
- `dir` names another directory.
- `max-size-mb` rotates the file when a batch would take it past that size. The default, 0, never rotates. A rotated file is kept as `gnoblin.jsonl.1` (the most recent rotation) to `gnoblin.jsonl.3`, and the older copies are deleted.

Each line has these keys. `time_ms` is a number; the rest are strings.

- `time_ms`
- `level`
- `role`
- `component`
- `target`
- `message`
- `fields`

Every process of the session appends to the same file under an advisory lock, so a record is never split across lines.

`gnoblinctl log` prints its records, oldest first, without the compositor running:

```sh
gnoblinctl log --role compositor --level warn --limit 50
```

`--dir DIR` reads another log directory, and `--json` prints one JSON object per line. The command reads the file directly, so it works while the session is down.

`--since` and `--until` bound the records by time, as an RFC 3339 timestamp or an age such as `2h`.

`--follow` keeps printing records as they are written, polling every `--interval` (default `500ms`) until interrupted. Run `gnoblinctl log --help` for every flag.
