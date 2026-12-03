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

- `gnoblinctl config validate [FILE]` and `gnoblinctl config init`.
- `gnoblinctl check FILE` and `gnoblinctl types init`.

`gnoblinctl console` does not use the compositor's socket either: it connects to the JavaScript shell's console (see
[Console](#console)).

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
  files itself and the shell is not reloaded. Without one, the runtime evaluates its shell file again (see
  [Start Gnoblin](/starting-gnoblin)) and the request reloads that shell file as well.
- `gnoblinctl config validate [FILE]` checks a `config.kdl`, and every file it includes, with the runtime's own reader. With
  no `FILE` it checks the `config.kdl` in your config directory. It needs no session.
- `gnoblinctl config init [DIR] [--language typescript|python|rust] [--force] [--sdk PATH]` writes a starter shell in the
  language you choose: TypeScript, Python or Rust (see [Write your first shell](/write-your-first-shell)). It needs
  no session.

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

Other files `config validate` is given:

- A `.ts`, `.mts`, `.js`, `.mjs` or `.py` file is checked as `gnoblinctl check` checks it. A syntax error exits 1 with the `error:` block
  shown under [What a module check finds](#what-a-module-check-finds).
- A Rust library is not checked: a `.so` is read as a configuration file and refused.

With no `config.kdl`, `config reload` with a shell file reloads the shell first and then the configuration document, and the
reply is one answer for both:

```sh
gnoblinctl config reload
```

```text
reloaded: revision 3
```

A shell file that fails to load refuses the whole request before the document is touched. The running shell keeps
its config, the command exits 1, and the message names the file, line and column in the source:

```text
gnoblinctl: config-rejected: the shell's configuration was not reloaded, and the running one stays: shell.ts:3:22: Unexpected token
```

A document that is refused after the shell reloaded leaves the new shell config running: the two are separate files
and the shell cannot take its swap back. A session with no shell file has nothing to reload on the shell side, and the
request reloads the document alone.

A session that has a `config.kdl` answers `config reload` itself and leaves the shell alone. It reads `config.kdl` and its
includes again, applies what changed and replies with the revision:

- An error that leaves no document keeps the running configuration, and the command exits 1 with the error: a syntax error,
  an unreadable include, a value that cannot be read into the document (a quoted `"true"` where a boolean belongs, `#null`,
  a chord that does not parse), a structural mistake (a property on a block, an entry written twice in one stretch of a
  file), or a plugin section with a bad name or a bad `enabled`, `path`, `command`, `isolate` or `watch`. The full list is
  in [Reload config.kdl](/guides/configuration-files#reload-config-kdl).
- A section that reads but does not validate keeps the value it had and is reported as a note, and the command exits 0.

See [Reload config.kdl](/guides/configuration-files#reload-config-kdl).

## Shell

- `gnoblinctl shell list` prints every shell `gnoblin` can run, in the order it looks, and marks the one that would run. It needs
  no session, and it is the table `gnoblin --list-shells` prints.
- `gnoblinctl shell status` prints the running shell's generation, how many reloads committed and failed, the last outcome and
  the last failed build.
    - A shell that failed its start begins with `state: failed` and the error, with the file and line of a script, until a
      reload loads it.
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

The shell members are the session owner's, as `config reload` is. A session whose shell is not in the compositor's process (none
runs, or `--isolate`) answers `no-shell`.

### Write a starter config

```sh
gnoblinctl config init [DIR] [--language typescript|python|rust] [--force] [--sdk PATH]
```

`gnoblinctl config init` writes a short, commented starter shell into the config directory, in the language you choose with
`--language`. The config directory is `$XDG_CONFIG_HOME/gnoblin` or `~/.config/gnoblin`, and `DIR` names another.

The three starters are the stock desktop written as statements against the shell's objects. Each has four floating
workspaces, the titlebar, window menu and alert, the workspace keys, the drag bindings, the media keys and the launcher key.
It is what the shell does when there is no shell file, so deleting a statement removes that part of the desktop.

| `--language`           | Writes                                                          | Editor support                                            |
| ---------------------- | --------------------------------------------------------------- | --------------------------------------------------------- |
| `typescript` (default) | `shell.ts`                                                      | `.gnoblin/`, `gnoblin.d.ts` and `tsconfig.json`           |
| `python` (or `py`)     | `shell.py`                                                      | `pyrightconfig.json`, when the Python stubs are installed |
| `rust` (or `rs`)       | A Cargo project in `rust-shell/`: `Cargo.toml` and `src/lib.rs` | None; Cargo and rust-analyzer read the project            |

With no `--language` it writes the TypeScript starter, as it always has. Each run prints three or four steps to do next.

#### TypeScript

It also runs `gnoblinctl types init`, so an editor completes the names.

```sh
gnoblinctl config init
```

```text
ok  shell.ts written: /home/me/.config/gnoblin/shell.ts
ok  library refreshed: /home/me/.config/gnoblin/.gnoblin/lib (232 files: the real sources of `gnoblin` and `gnoblin/std`, and the declarations of `gnoblin/services`)
ok  gnoblin.d.ts refreshed: /home/me/.config/gnoblin/.gnoblin/gnoblin.d.ts
ok  tsconfig.json created: /home/me/.config/gnoblin/tsconfig.json

Next:
  1. Open /home/me/.config/gnoblin/shell.ts in your editor.
  2. Check it with `gnoblinctl check --types /home/me/.config/gnoblin/shell.ts`.
  3. Save it: a running shell reloads the file on save, and `gnoblinctl shell reload` does it on request.
```

#### Python

It writes `pyrightconfig.json` beside `shell.py`, with the installed stub package in `extraPaths`, so Pyright and Pylance see
the types. The stubs are `share/gnoblin/types/python` of the Gnoblin install. When
they are not installed the command says so on a `warn` line, writes no `pyrightconfig.json`, and still writes `shell.py`. A
`pyrightconfig.json` that is already there is kept.

```sh
gnoblinctl config init --language python
```

```text
ok  shell.py written: /home/me/.config/gnoblin/shell.py
ok  pyrightconfig.json created: /home/me/.config/gnoblin/pyrightconfig.json (finds the stubs in /usr/share/gnoblin/types/python)

Next:
  1. Open /home/me/.config/gnoblin/shell.py in your editor.
  2. Check it with `gnoblinctl check /home/me/.config/gnoblin/shell.py`.
  3. Save it: a running shell reloads the file on save, and `gnoblinctl shell reload` does it on request.
```

#### Rust

It writes a Cargo project in `rust-shell/` of the config directory, a `cdylib` crate called `myshell`, and prints the commands
that build it and make `gnoblin` find the library. The project is its own Cargo workspace, so a workspace around the config
directory does not adopt it.

The project depends on the `gnoblin` crate of the Gnoblin repository, which is not on crates.io:

- By default the manifest names the repository on GitHub.
- With `--sdk PATH` it names the checkout of the Gnoblin source at `PATH`, which must hold `crates/gnoblin`. `--sdk` is for
  `--language rust` only.

```sh
gnoblinctl config init --language rust
```

```text
ok  Rust shell project written: /home/me/.config/gnoblin/rust-shell
ok  written: /home/me/.config/gnoblin/rust-shell/Cargo.toml
ok  written: /home/me/.config/gnoblin/rust-shell/src/lib.rs

Next:
  1. Open /home/me/.config/gnoblin/rust-shell/src/lib.rs in your editor.
  2. Build it with `cargo build --manifest-path /home/me/.config/gnoblin/rust-shell/Cargo.toml`.
  3. Run it once, from a terminal, with `gnoblin /home/me/.config/gnoblin/rust-shell/target/debug/libmyshell.so`.
  4. To run it at every start, copy the library into the config directory with `cp /home/me/.config/gnoblin/rust-shell/target/debug/libmyshell.so /home/me/.config/gnoblin/shell.so`.
```

A shell that loads `shell.so` from the config directory is the [shell discovery](/starting-gnoblin) of tier 3. Rebuild with
the same `cargo build` line and run `gnoblinctl shell reload`, or keep `gnoblinctl shell watch` running to reload the shell each
time its library is rebuilt.

#### Refusals and `--force`

A directory that already has a `shell.ts`, a `shell.py`, a `shell.so` or any other `shell.*` file is left as it is. The
command exits 1 with an error block that names the file. A second shell file would leave two equally preferred shells, and
Gnoblin does not choose between them.

For Rust the check is on the project: a `Cargo.toml` or a `src/lib.rs` in `rust-shell/` stops it.

Add `--force` to write the starter over `shell.ts`, `shell.py`, or the Rust project's `Cargo.toml` and `src/lib.rs`. The first
line of the output says `replaced` when it did.

- `--force` does not replace a `pyrightconfig.json` or a `.gitignore`.
- It skips the check for another shell file, so `--force` beside a `shell.ts` can leave a `shell.ts` and a `shell.py`
  together. The session will not start until one is removed.

With `--json` it prints `language` and the fields below, and `next`, the steps as text:

| `--language` | Fields                                                                                                                                                      |
| ------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `typescript` | `init` (the `shell.ts`), `replaced`, and the fields of [`types init`](#editor-files)                                                                        |
| `python`     | `init` (the `shell.py`), `replaced`, `stubs`, `pyrightconfig` and `pyrightconfig_created`; the last two are `null`/`false` when the stubs are not installed |
| `rust`       | `init` (`src/lib.rs`), `manifest`, `project`, `replaced`, `build` (the command), `library` (the path it builds to)                                          |

## Check and types

`gnoblinctl check FILE` checks a configuration file without a session. The
extension decides what it does:

- A `.ts`, `.mts`, `.js`, `.mjs` or `.py` file is run in the [dry-run shell](#the-dry-run-shell): a TypeScript or JavaScript
  file through the shell runtime's own module loader, a Python file through the Python runtime. `--types` is for the
  TypeScript and JavaScript files only.
- Any other file is checked as `gnoblinctl config validate FILE` checks it.

The exit code is 0 when the file is fine, 1 when it found a problem and 2 for a
wrong command line.

```sh
gnoblinctl check shell.ts
```

```text
ok  shell.ts  loads in the dry-run shell
```

### What a module check finds

The module runs in a throwaway shell with a one second budget. It reports:

- a syntax error
- an import that does not resolve, or a name the `gnoblin` or `gnoblin/std` module does not export
- an import cycle that fails
- a value, trigger or object the shell refuses
- a throw at the top level

Each is `file:line:column` in the `.ts` text you wrote, in an error block on
standard error:

```text
error: shell.ts:2:16: Unexpected token
hint:  fix the syntax at that position; types are stripped here, not checked
       (see `--types`)
```

A missing import names the specifier and the file that wrote it:

```text
error: lib/helper.ts:1:22: `./gone.ts` not found under the config root
       (tried /home/me/.config/gnoblin/lib/gone.ts)
hint:  import `./` or `../` paths under the config directory, or `gnoblin`
       modules
```

An import that nothing in the file uses is dropped when types are stripped, as
TypeScript drops it, so the check never loads it. `--types` does check it.

A name the `gnoblin` or `gnoblin/std` module does not export, and a value or
a trigger the shell refuses, are reported the way a session reports them:

```text
error: data/js/gnoblin-core/bindings/binding.ts:316:110: binding "bind-2:Super+k" conflicts with
       "bind-1:Super+k": both match Super+k at priority 0; give one a different
       priority or trigger
hint:  the module threw while loading, before any handler could run
```

### The dry-run shell

`check` runs the file in the dry-run shell: the `gnoblin` launcher's `check` role, which loads the file the way a session does, in a core of its own, and prints its verdict.

It is the shell's own library and objects over a tree with a root and one seat, and no windows, outputs or devices. A file that imports `gnoblin/std` runs it over the installed `libgnoblin-std.so.1`, so what the library refuses in a session it refuses here.

The launcher is the `gnoblin` that is installed beside `gnoblinctl` (set
`GNOBLIN_LAUNCHER` to name another). `check` without it says so and exits 1.

A file that builds workspaces, binds keys and attaches listeners loads as
written. Nothing starts: no program is spawned and no key is claimed.

A file that reads live state sees that empty world. Counting windows, walking
`gnoblin.clients` and asking for the focused window all work, and answer that
there is none.

A file that assumes a window or an output is there, and reads a property of it,
throws, as it does in a session with none. The `gnoblin` and `gnoblin/std`
modules are the real ones and not stand-ins, so the names you import from them
must exist.

### Type checking

`--types` also runs an external TypeScript compiler over the file. Gnoblin does
not ship one. The first of these that exists is used:

- `$GNOBLIN_TSC`
- `node_modules/.bin/tsc` beside the file
- `tsc`, `tsc6` or `tsgo` on `PATH`

The compiler gets the real library and the generated `gnoblin.d.ts`, written into a temporary directory with a
`tsconfig.json` made for the run, so nothing is written next to your configuration. Its output is passed through
unchanged, and a compiler that reports errors makes the command exit 1.

```sh
gnoblinctl check shell.ts --types
```

When no compiler is found, the step prints one line and exits 0:

```text
type check skipped: no TypeScript compiler found; install one with `npm i -g typescript` or set GNOBLIN_TSC
```

`--types` on a file that is not a module is refused with exit 2.

With `--json`, `check` prints one document:

- `ok` and `problems`, each with `kind`, `file`, `line`, `column` and `message`
- with `--types`, a `types` object that carries the compiler's output as text

### Editor files

`gnoblinctl types init [DIR]` writes the files an editor needs, so completion, hover and go-to-definition work with no
build step. `DIR` defaults to the config directory, `$XDG_CONFIG_HOME/gnoblin` or `~/.config/gnoblin`.

The types of `import ... from "gnoblin"` and `"gnoblin/std"` are the library's own TypeScript source, not a description of it. The command
writes that source as files and points the compiler at them, so go-to-definition opens the file the shell runs, hover
shows the comment written above the class, and a class extends the class it really extends (`Camera3D` is a `Node`).

```text
~/.config/gnoblin/
  shell.ts
  tsconfig.json              yours: extends .gnoblin/tsconfig.json
  .gnoblin/                  generated, rewritten on every run
    tsconfig.json            the compiler options and the `paths` that find the library
    gnoblin.d.ts             the `gnoblin` and `console` globals
    lib/                     the library, one directory a package: `gnoblin` is gnoblin-core/index.ts,
                             `gnoblin/std/scene` is gnoblin-std/scene.ts, `gnoblin/std/scene/node` is
                             gnoblin-std/scene/node.ts, `gnoblin/services/power` is gnoblin-services/power.d.ts,
                             and so on
    VERSION                  the release that wrote the directory
    .gitignore               so a repository that holds your config skips the directory
```

- `.gnoblin/` is rewritten each time, so an upgrade reaches the editor. A file whose bytes are already right is left
  alone, and a module the library does not have is removed, so that its import does not resolve. Do not edit it, and do
  not commit it.
- `tsconfig.json` is written only when it is absent. Once it exists it is yours, and a second run leaves it alone.
  It extends `.gnoblin/tsconfig.json`, so the options and the paths follow the release; add your own `include`,
  `exclude` or options beside the `extends`. If you keep a `tsconfig.json` that does not extend it, the command says
  so, because the editor cannot find the library without it.

```sh
gnoblinctl types init
```

```text
ok  library refreshed: /home/me/.config/gnoblin/.gnoblin/lib (200 files, the real sources of `gnoblin` and `gnoblin/std`)
ok  gnoblin.d.ts refreshed: /home/me/.config/gnoblin/.gnoblin/gnoblin.d.ts
ok  tsconfig.json created: /home/me/.config/gnoblin/tsconfig.json
```

When `tsconfig.json` is already there, the last line is an `info` line that says it was kept, with its path, or a `warn`
line when it does not extend the generated one. A directory that cannot be written exits 1 with an error block.

A release before this layout wrote `gnoblin.d.ts` and a `tsconfig.json` that mapped `gnoblin` to it. The command removes
that `gnoblin.d.ts` and replaces that `tsconfig.json`, when they are still the files it wrote. A file you changed is
left alone.

With `--json` it prints `types`, `library`, `library_files`, `tsconfig`, `tsconfig_created`, `tsconfig_replaced` and
`tsconfig_linked`.

## Console

`gnoblinctl console` opens a live prompt into the running TypeScript or JavaScript shell. Each line is one expression,
evaluated in the shell's own runtime between frames, with the same `gnoblin` global as `shell.ts`. Its value is printed.
It sees the clients and workspaces as they are now. A Python or Rust shell has no console; use the object commands above.

```sh
gnoblinctl console
gnoblinctl console --eval 'gnoblin.clients.length'
```

```text
gnoblin> gnoblin.clients.length
2
gnoblin> gnoblin.clients.focused?.title
"Terminal"
gnoblin> gnoblin.workspaces.list.map((ws) => [ws.id, ws.clients.length])
[ [ "1", 2 ], [ "2", 0 ], [ "3", 0 ], [ "4", 0 ] ]
```

- `--eval EXPR` evaluates one expression and prints its value as JSON. It exits 0 when the expression gave a value and 1 when
  it failed. `undefined` prints as `null`.
- `--json` prints each reply as the shell sent it: `ok`, then `type`, `value`, `text` and `truncated`, or `error` with
  `kind`, `message`, `location` and `stack`; both carry `output`, the lines the expression printed through `console`.

At the prompt, a line that ends inside an unfinished expression continues on the next line. These lines are commands:

- `.exit` (or Ctrl-D) leaves, and `.help` lists the commands.
- `.history` lists the session; `!!` runs the last expression again and `!N` runs expression N of `.history`.

`rlwrap gnoblinctl console` adds arrow-key history. An error prints as a block with the message, where it happened and a
hint, and the prompt goes on. When standard input is not a terminal there are no prompts, and a failing line makes the exit
code 1:

```sh
echo 'gnoblin.clients.length' | gnoblinctl console
```

### What an expression can do

- **Read and write live state.** `gnoblin.clients.at(0).x = 10` moves the window, in the transaction of the next frame.
- **Define variables.** A `var`, `let` or `const` at the prompt, or an assignment to an undeclared name, is a global of the
  running generation and stays for the next expression. Redefine a `let` or `const` with `var` or an assignment. Nothing the
  console defines is kept across a reload, and nothing is written to disk.
- **Return objects.** A value whose first character is `{` is read as an object literal. A settled promise shows its result.
- **Read plain data.** `gnoblin.clients.toList()` and `gnoblin.workspaces.list` are arrays, so `map`, `filter` and `find` work.
  A native collection has no array methods; on the TypeScript library a collection also takes `map` and `for ... of`.
- **Run under a budget.** An expression has the shell's call budget of 1 second of CPU time. One that runs past it, such as
  `while (true) {}`, is interrupted with a `budget` error, and the shell goes on.

An object a library made prints as its class and id, then every member: `Client#3 { alive: true, appId: "foot", ... }`.
A member that cannot be read shows `[Error: message]`. How other values print:

- A nested object is a summary (class, id and first two text members); in JSON it is `{"$class": "Client", "id": "3", ...}`.
- A function is `[Function name]`, a cycle is `[Circular]`, and anything deeper than six levels is `[Object]`.
- A value over 64 KiB of text is cut and the reply says `"truncated": true`. Ask for less with `.map` or `.slice`.

Lines an expression prints through `console` come out before its value:

- `log`, `info` and `debug` go to standard output; `warn` and `error` go to standard error.
- With `--eval` all of them go to standard error, so standard output stays the value alone.

The prompt shows only what the expression you just ran printed; the log has the rest.

### Read state

| Expression                                      | Returns                                                                         |
| ----------------------------------------------- | ------------------------------------------------------------------------------- |
| `gnoblin.clients.toList()`                      | Every window: `id`, `appId`, `title`, `focused`, `fullscreen`, `x`, `y`.        |
| `gnoblin.workspaces.list`                       | Every workspace: `id`, `name`, `index`, `active` and `clients.length`.          |
| `gnoblin.input.primary.describeBindings()`      | Every binding registered on the seat.                                           |
| `inspect.clients()`                             | Every window as plain data, with `floating`, `width`, `height` and `workspace`. |
| `inspect.workspaces()`                          | Every workspace, with the `layout` class name and the `clients` ids on it.      |
| `inspect.bindings()`                            | Every binding on every input context, sorted by context, trigger and rank.      |
| `inspect.render(value)`, `inspect.plain(value)` | What the prompt prints for a value; the value as plain data.                    |

`gnoblin.clients.focused` is the window that holds the keyboard focus, or `undefined`. `inspect` exists at the prompt, and a
TypeScript shell can import it with `import { inspect } from "gnoblin"`.

Each entry of `describeBindings()` says who owns the binding (`owner`: `context`, the seat's own bindings, `layout` or
`device`) and where it ranks. `rank` orders the bindings of one trigger the way a press does:

1. A device's binding, then a layout's, then the context's.
2. The higher `priority` first.
3. The one registered first.

Rank 1 runs first; a binding that declines hands the press to rank 2.

### Who can connect

The shell listens on `js.sock`, in the directory of the compositor's socket (`$XDG_RUNTIME_DIR/gnoblin/js.sock`, or beside
`GNOBLIN_IPC_SOCKET`), mode 0600. Only the user the shell runs as is served, because anyone who can use the console can run code
as that user in the shell. Set `GNOBLIN_JS_CONSOLE=0` in the session's environment to run the shell without a console.

With no shell listening, `console` exits 1 with an error block that names the socket it tried and a hint:

```text
error: no JavaScript shell is running
why:   cannot connect to /run/user/1000/gnoblin/js.sock: No such file or directory
hint:  the session must be running, with the JavaScript shell: check that the
       session is up and that `GNOBLIN_JS_CONSOLE` is not `0`
```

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
