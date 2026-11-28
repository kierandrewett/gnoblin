# Formatting and lint

Run checks from the repository root. Tools are pinned in
`.pre-commit-config.yaml`; `scripts/quality.sh` manages pre-commit.

## Check or format

```sh
./scripts/quality.sh lint
./scripts/quality.sh format --files docs/guides/configuration-files.md
```

`lint` is read-only. `format` rewrites files.
With no file arguments, they select all tracked files; use `--files` for new
files or when unrelated edits are in progress.

## Prerequisites

Install Python 3 and [uv](https://docs.astral.sh/uv/getting-started/installation/).
The first run downloads tools; later runs reuse the cache.

| Files | Additional requirement |
| ----- | ---------------------- |
| Rust  | `rustfmt`              |

Missing tools fail the check. They are not silently skipped.

## Common wrapper

```sh
./scripts/quality.sh lint --files path/to/file.py
./scripts/quality.sh format --files path/to/file.py
./scripts/quality.sh lint --from-ref origin/main --to-ref HEAD
```

The same wrapper works in Bingux. Its Make targets are `make lint` and
`make format ARGS="--files path/to/file"`.

## What is checked?

| Language                        | Tools             |
| ------------------------------- | ----------------- |
| Python                          | Ruff              |
| Shell                           | ShellCheck, shfmt |
| JavaScript and TypeScript       | ESLint, Prettier  |
| Rust                            | rustfmt           |
| Markdown, YAML, JSON, CSS, HTML | Prettier          |

Patches, locks and generated output are excluded.
Builds and runtime tests remain separate.

EditorConfig records layout conventions. Keep shared tooling identical in
Gnoblin and Bingux. Test tooling changes with `python3 tests/quality-tools.py`.

## Optional commit hook

```sh
uv tool run --from pre-commit==4.6.2 pre-commit install
```

This checks staged files without formatting. Use `uninstall` to remove it.
Tool setup does not install hooks automatically.

## Adding logging to a crate

Every crate logs through `gnoblin-log`, and never through `tracing` directly. A crate defines its component once, at module or crate root:

```text
gnoblin_log::logger!(log = "wayland");

log::info!("surface {id} mapped", id = 3);
```

The name `log` is the convention, so call sites read `log::warn!` and `log::debug!` everywhere in the crate. A subsystem with its own name gets a second logger beside it, such as `logger!(wire = "wayland-wire")`. Use `pub(crate)` before the name to share the module across the crate.

Fields follow the message as `key = value`, and `%` or `?` select `Display` or `Debug`. Secrets are redacted before any sink sees the event, so a field needs no special handling.

Guard expensive argument building with `log::enabled!(Level::DEBUG)`. It returns whether that level is on for the component, and costs one relaxed atomic load.

Levels are filtered per component with `GNOBLIN_LOG`, a comma-separated list of `component:level` pairs. A `*` names every component that has no entry of its own:

```sh
GNOBLIN_LOG=wayland:debug,compositor:info,*:warn
```

A bad entry is refused with a named error and the default applies. The `logging` configuration table sets the same levels, and `GNOBLIN_LOG` overrides it.

Smithay and other libraries log through `tracing`, not through a component, so they follow the default level: `GNOBLIN_LOG=debug` turns their debug lines on as well. A value in `tracing`'s own syntax, such as `smithay=debug,warn`, is also accepted. It filters the console and the log file the same way and sets no component level.

Component ids are 1 to 24 bytes of `a-z`, `0-9` and `-`, with no leading or trailing dash. The build fails on a bad id. A disabled call formats nothing, and the first call to a component registers it, so `gnoblin_log::components()` lists every component that has logged.
