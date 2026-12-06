# Logging

Gnoblin writes its log to the journal and, by default, to a file. Every plugin's `g.log` lines go there too, along with
anything the compositor and the portals print.

## The logging section

The `logging` section of [config.kdl](/guides/configuration-files) holds every logging setting. It is read when the session
starts, so a change applies at the next login:

```kdl
// ~/.config/gnoblin/config.kdl
logging {
    console "auto"
    level "info"
    file true
    dir ""
    max-size-mb 50
}
```

| Setting       | Accepted values                                                    | Default |
| ------------- | ------------------------------------------------------------------ | ------- |
| `console`     | `auto`, `pretty`, `off`                                            | `auto`  |
| `level`       | A filter, as under [Choose what is logged](#choose-what-is-logged) | `info`  |
| `file`        | `true` writes `gnoblin.jsonl`, `false` does not                    | `true`  |
| `dir`         | A directory path, or `""` for the default                          | `""`    |
| `max-size-mb` | `0` to `1048576` megabytes; `0` never rotates                      | `0`     |

`console` chooses what a process prints on standard error:

- `auto`: the journal under systemd, coloured lines on a terminal, and plain lines elsewhere.
- `pretty`: one human-readable line per event.
- `off`: nothing; the log file still records every event.

`GNOBLIN_LOG_FORMAT`, below, wins over `console` and has more formats. [Reading the log file](#reading-the-log-file) covers
`file`, `dir` and `max-size-mb`.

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

A bad entry is refused with a named error and the default applies. The `level` setting of the `logging` section sets the
same levels, and `GNOBLIN_LOG` overrides it:

```kdl
// ~/.config/gnoblin/config.kdl
logging {
    // Which events are recorded, by component: debug for the wayland component, info for the compositor, warnings for the rest.
    level "wayland:debug,compositor:info,*:warn"
}
```

Libraries such as Smithay log through `tracing`, not through a component, so they follow the default level. `GNOBLIN_LOG=debug`
turns their debug lines on as well. A value in `tracing`'s own syntax, such as `smithay=debug,warn`, is accepted too: it filters
the console and the log file the same way and sets no component level.

A level applies to a component, the name after the role in a record (`compositor/wayland`). Many records also carry an
`area` field, such as `area="presentation"`, but an area is not a component. An entry that names an area, such as
`presentation:debug`, changes nothing.

To see an area's debug records, give its component the level. The protocol crates log under `wayland`, so `wayland:debug`
shows the `a frame was presented` record that `wp_presentation` writes for each presentation feedback a client asked for:

```sh
GNOBLIN_LOG=wayland:debug,*:info
```

## Reading the journal

Under systemd each record goes to the journal with `SYSLOG_IDENTIFIER=gnoblin-<role>`, a `PRIORITY` from its level, and the fields `GNOBLIN_ROLE`, `GNOBLIN_COMPONENT` and `GNOBLIN_TARGET`. For a user session service, read it with `--user`:

```sh
journalctl --user -t gnoblin-compositor GNOBLIN_COMPONENT=wayland -p warning -f
```

This follows warnings and errors from the compositor's `wayland` component. The journal keeps only what the console sends. The log file keeps every event that passes `GNOBLIN_LOG`, so it is the place to look after a crash or when the journal has rotated.

## Reading the log file

Every record goes to `gnoblin.jsonl` in the log directory, one JSON object per line. The directory is `$XDG_STATE_HOME/gnoblin/log` by default. Three settings in the `logging` section of `config.kdl` change the file:

```kdl
// ~/.config/gnoblin/config.kdl
logging {
    // Stop writing the file. The console still prints.
    file false
    // Keep the log somewhere else.
    dir "/var/tmp/gnoblin-log"
    // Rotate gnoblin.jsonl when it would pass 50 megabytes.
    max-size-mb 50
}
```

- `file false` stops writing it. The console still prints.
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

## Read one plugin's records

Every record about a plugin carries a `plugin` field with the plugin's name, as `config.kdl` names it. That covers the
plugin host's lines about it (loaded, reloaded, degraded, failed) and the lines the plugin writes with `g.log`.

In the file, the field is in `fields`, as `plugin="window-menu"`.

`--plugin NAME` keeps only the records whose `plugin` field is exactly `NAME`:

```sh
gnoblinctl log --plugin window-menu --since 1h
gnoblinctl log --plugin myplugin --follow
```

It combines with the other filters, such as `--level WARN`. A callback that runs past its budget is logged at `ERROR` with
its plugin, so `gnoblinctl log --plugin NAME --level WARN` shows why a plugin was degraded.

## Next: gnoblinctl

[gnoblinctl](/gnoblinctl) reads and controls the running session from a terminal.
