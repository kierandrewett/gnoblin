# Logging

Gnoblin logs through the `gnoblin-log` facade. A process that logs through it writes structured lines, which keep their own format.

Anything else a child prints, such as a panic, a script's output, or output from a C library or Xwayland, is read by the guardian and logged as component `raw`. Each such line is tagged with the child's role and the stream it came from.

## Which children are captured

Raw capture is an allowlist by role. A role that is not listed is read and discarded, so its output never reaches the log.

| Role                                                                   | Captured                                                        |
| ---------------------------------------------------------------------- | --------------------------------------------------------------- |
| `compositor`, `shell`, `portal`                                        | yes                                                             |
| `services`                                                             | only when the guardian starts with `GNOBLIN_LOG_RAW_SERVICES=1` |
| `front`, autostart commands, and any other child without a listed role | no                                                              |

## Scrubbing is best effort

Each captured line goes through heuristics that replace secret-looking text with `[redacted]`. They recognise `password=...`, `"token": "..."`, `Authorization: Bearer ...`, PEM private key blocks, and long opaque tokens. Key names such as password, secret, token, passphrase, answer, key and credential are matched.

This scrubbing is best effort. It cannot recognise every secret, for example a password written as prose or a token that matches none of the rules. It never guarantees that a logged line is free of secrets.

The real protection is the allowlist above:

- Do not capture the output of a process that may print secrets.
- Setting `GNOBLIN_LOG_RAW_SERVICES=1` opts the services role in. Do that only when its output is known to be safe.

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

A bad entry is refused with a named error and the default applies. The `[logging]` section of `config.toml` sets the same levels,
and `GNOBLIN_LOG` overrides it.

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

The `log.sqlite3` file under `$XDG_STATE_HOME/gnoblin/store` is not read or written by any command. You can delete it by hand.
