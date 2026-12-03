# Write your first shell

A shell is a program that sets up your desktop: it binds keys, arranges windows and starts other programs. Write it in
TypeScript, Python or Rust. All three reach the same objects, so pick the language you like.

| Language   | You write                                 | Needs                                                                                             |
| ---------- | ----------------------------------------- | ------------------------------------------------------------------------------------------------- |
| TypeScript | `shell.ts`, run as it is, no build step   | Nothing.                                                                                          |
| Python     | `shell.py`, run as it is, no build step   | A system Python 3.10 or newer with its shared library (`libpython3.N`, `python3-libs` on Fedora). |
| Rust       | A library crate that you build with Cargo | A Rust toolchain at the `rust-version` of the `gnoblin` crate and a C compiler.                   |

Your shell is the whole configuration. What it does not say, the session does not do: a file with one key binding has no
workspaces, no volume keys and no launcher.

## Create the shell

### TypeScript and Python

There is nothing to create but the file. Save it as `~/.config/gnoblin/shell.ts` or `~/.config/gnoblin/shell.py`
(`$XDG_CONFIG_HOME/gnoblin` when that is set). Keep only one of them: two shell files in one directory stop the start with a
list of both.

### Rust

Make a library crate outside the Gnoblin source tree:

```sh
cargo new --lib myshell
cd myshell
```

Replace `Cargo.toml` with:

```toml
[package]
name = "myshell"
version = "0.1.0"
edition = "2024"

[lib]
crate-type = ["cdylib"]

[dependencies]
gnoblin = { path = "/path/to/gnoblin/crates/gnoblin" }
```

What this manifest gives you:

- The std library (workspaces, layouts and window styles) comes with the `gnoblin` crate as `gnoblin::std`. A shell that uses only
  the core sets `default-features = false` and never loads it.
- The services library (the battery) comes as `gnoblin::services`, behind the `services` feature, which is off by default. Add
  `features = ["services"]` beside `path` to use it.
- The finished library loads the installed `libgnoblin-core.so.1` at run time, so it carries no copy of Gnoblin.
- Keep the default `panic = "unwind"`. A panic in a callback is then logged and the next event still arrives; a build with
  `panic = "abort"` is refused.
- The shell needs no `unsafe` code.

## Bind a key

This shell starts a terminal on `Super+Return` and writes a line to the log. In Rust, put it in `src/lib.rs`. Change `foot`
to your terminal.

::: tabs

```typescript
gnoblin.input.primary.bind("Super+Return", () => {
    gnoblin.spawn(["foot"]);
});
console.log("myshell is running");
```

```python
from gnoblin import gnoblin


@gnoblin.bind("Super+Return")
def terminal():
    gnoblin.spawn(["foot"])


gnoblin.log("myshell is running")
```

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    g.bind("Super+Return", |g| g.spawn(["foot"]))?;
    g.log("myshell is running");
    Ok(())
}
```

:::

A key is a chord: `Super+Return`, `Super+Shift+q`, `Alt+Tab`. The `<Super>Return` spelling works too. A trigger can be bound
once at one priority; a second binding is refused. See [Shortcuts](/guides/shortcuts).

### Core, std and services

Gnoblin has three libraries, and a shell chooses which it uses:

| Library               | Required | What it provides                                                                     |
| --------------------- | -------- | ------------------------------------------------------------------------------------ |
| `libgnoblin-core`     | Yes      | Windows, outputs, input claims, programs, timers and the lock card.                  |
| `libgnoblin-std`      | No       | Workspaces, layouts, move and resize bindings, snapping and stock window management. |
| `libgnoblin-services` | No       | Desktop services your shell reads from the system, such as the battery.              |

With only the core, windows open at the top-left corner and nothing arranges them until your shell places them. Use core
alone for a window manager with its own rules, such as a tiler. Add std for workspaces and ready-made layouts.

Add services for what a bar shows about the machine. The services library needs only the core, so a tiler can read the
battery without std. [Battery](/services/battery) has a complete example, and the [services library](/services/overview) covers what every service shares.

Each language names the libraries in its own way:

| Language   | Core      | Std            | Services                                                      |
| ---------- | --------- | -------------- | ------------------------------------------------------------- |
| TypeScript | `gnoblin` | `gnoblin/std`  | `gnoblin/services/power`, one module for each service         |
| Python     | `gnoblin` | `gnoblin.std`  | `gnoblin.services.power`, one module for each service         |
| Rust       | `gnoblin` | `gnoblin::std` | `gnoblin::services::power`, with the `services` crate feature |

An install without `libgnoblin-std` or `libgnoblin-services` runs the shells that use neither. A shell that uses a library
that is missing fails to load and names it.

[Complete starter config](/recipes/complete-starter-config) is a shell that uses the core and std.

## Start from the full default

To begin with the whole stock desktop as code you can read and cut down, run this once:

```sh
gnoblinctl config init                    # shell.ts
gnoblinctl config init --language python  # shell.py
gnoblinctl config init --language rust    # a Cargo project in ~/.config/gnoblin/rust-shell
```

TypeScript and Python write a commented file to `~/.config/gnoblin` and the editor files described under
[Editor setup](#editor-setup). Rust writes the project with the default desktop as `src/lib.rs`, and prints the commands
to build it and to make `gnoblin` find the library. Its `Cargo.toml` depends on the `gnoblin` crate on GitHub; add
`--sdk /path/to/gnoblin` to depend on a checkout instead.

`config init` never replaces a shell. A `shell.*` file in the directory, or a `Cargo.toml` or `src/lib.rs` in the Rust
project, stops it, and `--force` writes the starter over `shell.ts`, `shell.py`, or both Rust files.

Lines that start with `// ` or `# ` in the starter are examples. Remove the marker to switch one on.

## Run it

| To run the shell          | Do this                                                                                          |
| ------------------------- | ------------------------------------------------------------------------------------------------ |
| Once, from a terminal     | `gnoblin ./shell.ts`, `gnoblin ./shell.py` or `gnoblin ./target/debug/libmyshell.so`             |
| At every start            | Save it as `~/.config/gnoblin/shell.ts` or `shell.py`; copy the Rust library to `shell.so`       |
| By name                   | Save it as `~/.local/share/gnoblin/shells/tiler.ts` (`.py`, `.so`), then `gnoblin --shell tiler` |
| Chosen by the environment | `GNOBLIN_SHELL=~/dev/tiler/shell.ts gnoblin`                                                     |

The Rust library is named `lib` plus the crate name, with dashes turned to underscores, plus `.so`. Build it with
`cargo build`. `gnoblin --list-shells` shows which shell would run and why. [Start Gnoblin](/starting-gnoblin) lists every
place Gnoblin looks for a shell and the errors it gives.

A program the file starts with `gnoblin.spawn` at its top level starts when the file loads, once. A reload keeps the one that
runs and stops one you took out of the file. A program that a key binding or a listener started is left alone by a reload.
To start something once per session, use [Autostart](/guides/autostart).

By default the shell runs in the compositor's process, on a thread of its own. A shell that hangs costs only the shell its own
events, but a crash in native Rust code ends the compositor. `gnoblin --isolate` runs the shell in a child process instead: a
crash there restarts the shell and leaves your windows alone.

## Reload while it runs

Saving `shell.ts` or `shell.py`, or any module it imports from its own directory, reloads the shell after a short pause.
Your windows stay where they are, and the new code is told about each of them. A Rust shell reloads when its library is rebuilt
and `gnoblin --watch` is running:

```sh
gnoblin --watch ./target/debug/libmyshell.so
cargo build                      # in another terminal
```

Gnoblin never runs `cargo`. Two commands reload on request:

- `gnoblinctl shell reload` reloads the shell and waits for the outcome: exit 0 and `reloaded: generation N`, or exit 1
  and the reason.
- `gnoblinctl config reload` reloads the document only. With a `config.kdl` it reads that file and leaves the shell alone.
  Without one it asks the shell to evaluate its config again and prints `reloaded: revision N`.

`gnoblinctl shell status` shows the running generation and how its reloads went. A shell started with `--isolate` reloads
only with `--watch`.

The new generation starts beside the old one and takes over in one step, only if it started cleanly. A reload keeps and
drops these:

| Kept across a reload                                   | Lost with the old generation                             |
| ------------------------------------------------------ | -------------------------------------------------------- |
| Windows, with their Wayland connections and surfaces   | Variables and globals in your code                       |
| Nodes you adopt again by class and name (`adopt_node`) | Callbacks, keys, gestures and timers you registered      |
| State stored with `keep_state(key, bytes, version)`    | Threads your code started (their calls return `Retired`) |
| Programs you start again with the same arguments       |                                                          |

Write the shell so it registers everything every time it loads; the old registrations are removed, so no listener runs twice.
A key you took out of the file stops working at the reload and reaches the focused app again. `keep_state` takes a version of
your own: a new generation that finds a version it does not understand starts from nothing.

A shell that fails to load changes nothing: the running generation keeps serving, the error is logged once as
`file:line:column: message`, and `gnoblinctl shell reload` exits 1 with the same text. Fix the file and save again.
[Troubleshooting](/troubleshooting#the-shell-failed-to-start-or-to-reload) covers the other failures.

Set `GNOBLIN_JS_WATCH=0` to stop watching imported files for TypeScript and JavaScript, on a file system that cannot be
watched; the shell then reloads only when asked. A TypeScript start loads cached bytecode from `~/.cache/gnoblin/js/`
(`$XDG_CACHE_HOME/gnoblin/js/`); delete the directory or set `GNOBLIN_JS_CACHE=0` to turn the cache off.

## Check the file

```sh
gnoblinctl check ~/.config/gnoblin/shell.py
gnoblinctl check --types ~/.config/gnoblin/shell.ts
```

`check` loads a `.ts`, `.py` or `.js` file in a dry-run shell, with no session, and reports at the line you wrote:

- a syntax error or an import that does not resolve
- a refused value or trigger
- a top-level throw

It does not check a Rust library. Build the library and run it with `gnoblin ./target/debug/libmyshell.so`.

`--types` is for `.ts` files: it also runs a TypeScript compiler when one is installed, which finds a member that does not
exist or a value of the wrong type. `gnoblinctl config validate FILE` runs the same check. See [`gnoblinctl`](/gnoblinctl).

## Editor setup

### TypeScript

Run `gnoblinctl types init`. It writes a `.gnoblin` directory and a `tsconfig.json` next to `shell.ts`; `config init` runs it
for you.

Any editor with the TypeScript language service (VS Code, Neovim, Helix, Zed) then completes every member of `gnoblin`,
underlines a wrong one, and opens the library file when you go to the definition of an import.

```text
~/.config/gnoblin/
  shell.ts
  tsconfig.json         yours: it extends .gnoblin/tsconfig.json
  .gnoblin/             generated: do not edit it, do not commit it
    tsconfig.json
    gnoblin.d.ts
    lib/                the library: gnoblin-core/, gnoblin-std/ and gnoblin-services/
```

Run `gnoblinctl types init` again after you update Gnoblin: it rewrites `.gnoblin` for the release you run. It never replaces
a `tsconfig.json` you have, and says so when yours does not extend `.gnoblin/tsconfig.json`; without that the editor cannot
find the library.

Add your own `include`, `exclude` or options next to the `extends`. A `files` list of your own replaces the generated one, so
keep `./.gnoblin/gnoblin.d.ts` in it. An installed prefix also carries the declarations, so a shell can extend them instead of
keeping a copy:

```json
{ "extends": "/usr/share/gnoblin/types/tsconfig.json", "include": ["./*.ts"] }
```

### Python

The Python package is built into the runtime, so a checker needs the stubs, installed at `<prefix>/share/gnoblin/types/python/`.
`gnoblinctl config init --language python` writes a `pyrightconfig.json` that points Pyright and Pylance at them.

For another checker or editor, add that directory to `extraPaths` (`python.analysis.extraPaths`), then run `pyright` or `mypy`
on `shell.py`.

A property that holds an object reads as `Client | None`. Check it before use (`client = seat.focused_client`, then
`if client is not None`), and give the object a name of its own in a function that a callback defines, because a type checker
does not keep the narrowing inside it. The members of the root object, such as `gnoblin.clients` and `gnoblin.input.primary`,
read as the object itself.

### Rust

The compiler is the type check: `cargo check` finds a name that does not exist. `rust-analyzer` completes the members and shows
their documentation. No declaration files are needed, because Cargo finds the SDK through the `gnoblin` dependency.

## Try things live

In a TypeScript or JavaScript shell, `gnoblinctl console` opens a prompt in the running shell. Type an expression to read
`gnoblin.clients.focused?.title` or call a method before you write it into a file:

```sh
gnoblinctl console
gnoblinctl console --eval 'gnoblin.clients.length'
```

`--eval` prints one value as JSON and exits. At the prompt, `.exit` or Ctrl-D leaves, `.history` lists the session, and `!!` and
`!N` run an expression again. With no JavaScript shell running, both exit 1 and say so.

A Python or Rust shell has no console. Use `gnoblinctl OBJECT list`, `get`, `watch` and `call` to read and change the same
objects from a terminal in any language.

## React to events

A listener runs your code when something happens, such as a window opening. Put it in the shell file or in a module the file
imports: `import "./scripts/window-log.ts";` in TypeScript, `import scripts.window_log` in Python, or a module the crate calls
from `main` in Rust. This one logs each new window to the journal:

::: tabs

```typescript
import { ClientCollectionListener, gnoblin } from "gnoblin";
import type { Client } from "gnoblin";

class WindowLog extends ClientCollectionListener {
    onAdded(client: Client) {
        gnoblin.spawn(["logger", "-t", "windows", `${client.appId}: ${client.title}`]);
    }
}

gnoblin.clients.addListener(new WindowLog());
```

```python
from gnoblin import ClientCollectionListener, Gnoblin


class WindowLog(ClientCollectionListener):
    def on_added(self, client, collection):
        Gnoblin.get().process.spawn(
            ["logger", "-t", "windows", f"{client.app_id}: {client.title}"]
        )


Gnoblin.get().clients.add_listener(WindowLog())
```

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    let process = g.process()?;
    let listener = g.clients()?.on_added(move |_, client, _collection| {
        let (Ok(app_id), Ok(title)) = (client.app_id(), client.title()) else {
            return;
        };
        let line = format!("{app_id}: {title}");
        let _ = process.spawn(["logger", "-t", "windows", line.as_str()]);
    })?;
    let _listener = listener;
    Ok(())
}
```

:::

Save the file, open a window, and read the line with `journalctl --user -t windows -n 1`. A listener on `gnoblin.clients`,
`gnoblin.workspaces` or `gnoblin.outputs` receives the objects themselves. Session and runtime listeners hear the bell or a
reload, and `timers.after(ms, fn)` runs a function later. The [Reference](/reference) lists every event.

## What your code can reach

- **TypeScript** runs in the shell's own JavaScript engine, not in a browser or Node. It has the ECMAScript objects (`Date`,
  `JSON`, `RegExp`, `Map`, `Promise`, typed arrays) and `console`, which writes to the log. It has no files, no network, no
  `setTimeout` and no packages.
- **Python** runs in your system CPython, with its standard library and any package installed for it. Everything you register
  runs on the shell thread, one callback at a time. A thread you start may log and call `gnoblin.post(fn)`; any other call
  from it raises `GnoblinError`.
- **Rust** is native code, so it has the whole language and its crates. A `Gnoblin` is neither `Send` nor `Sync`: hand work
  to the shell thread with a `Poster`.

In every language, start a program with `gnoblin.spawn`, wait with `gnoblin.timers.after`, and show a message with
`Toast.show(text)`. A TypeScript or JavaScript shell has time limits; see
[Troubleshooting](/troubleshooting#a-handler-is-stopped-and-reported).

## Next steps

- [Guides](/guides/shortcuts) cover one task each: shortcuts, window rules, effects, monitors, workspaces and more.
- [Recipes](/recipes/) are complete shells and rules you can copy. The `examples/` directory of the Gnoblin source holds small
  runnable shells in each language, such as a core-only tiler (`01-minimal-core-shell`, `08-no-workspaces`), a custom layout
  (`06-rust-layout`) and a shell built for hot reload (`10-hot-reload`).
- The [Reference](/reference) lists every class, member and event in each language.
- [`gnoblinctl`](/gnoblinctl) is the command-line client for a running session.
- [Choose a shell](/choose-a-shell) lists complete shells and the programs that can fill in a bar, dock and launcher.
