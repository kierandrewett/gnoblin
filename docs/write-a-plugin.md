# Write a plugin

A plugin is a Rust library built with the `gnoblin` crate. It runs beside the [bundled plugins](/plugins#bundled-plugins)
and every other plugin you add, so a plugin does one job: bind a few keys, place windows, draw a bar. This page builds one,
runs it, and shows what a reload keeps.

## Make the crate

You need a Rust toolchain at the `rust-version` of the `gnoblin` crate, a C compiler, and a Gnoblin source checkout for the
crate. Make a library crate outside the source tree:

```sh
cargo new --lib myplugin
cd myplugin
```

Replace `Cargo.toml` with:

```toml
[package]
name = "myplugin"
version = "0.1.0"
edition = "2024"

[lib]
crate-type = ["cdylib"]

[dependencies]
gnoblin = { path = "/path/to/gnoblin/crates/gnoblin" }
```

What this manifest gives you:

- The std library (workspaces, layouts and window styles) comes with the `gnoblin` crate as `gnoblin::std`. A plugin that
  uses only the core sets `default-features = false` and never loads it.
- The services library (the battery, audio, media players, notifications) comes as `gnoblin::services`, behind the
  `services` feature, which is off by default. Add `features = ["services"]` beside `path` to use it.
- The finished library loads the installed `libgnoblin-core.so.1` at run time, so it carries no copy of Gnoblin.
- Keep the default `panic = "unwind"`. A panic in a callback is then logged and the next event still arrives; a build with
  `panic = "abort"` is refused.

## A first plugin

Put this in `src/lib.rs`. It starts a terminal on `Super+Return` and writes a line to the log; change `foot` to your
terminal:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    g.bind("Super+Return", |g| g.spawn(["foot"]))?;
    g.log("myplugin is running");
    Ok(())
}
```

Build it with `cargo build`. The library is named `lib` plus the crate name, with dashes turned to underscores, plus `.so`:
`target/debug/libmyplugin.so`.

`cargo check` finds a name that does not exist, and `rust-analyzer` completes the members and shows their documentation.
The [API reference](/reference) lists every class, member and event, and the guides show one task each.

## Run it

Link the build into the plugins folder once, and turn the plugin on with its name:

```sh
mkdir -p ~/.config/gnoblin/plugins
ln -s ~/dev/myplugin/target/debug/libmyplugin.so ~/.config/gnoblin/plugins/
```

```kdl
// ~/.config/gnoblin/config.kdl
myplugin true
```

Saving `config.kdl` loads the plugin, and each `cargo build` after that reloads it in the running session: Gnoblin watches the
file of every plugin that is on, and follows the symlink to the file Cargo writes. Check that it runs:

```sh
gnoblinctl plugin check ~/.config/gnoblin/plugins/libmyplugin.so
gnoblinctl plugin list
gnoblinctl log --plugin myplugin --since 5m
```

The log has the line `myplugin is running`. To try it in a session of its own, write a file that includes your
configuration and adds the plugin, and start a nested session with it:

```kdl
// ~/dev/myplugin/dev.kdl
include "~/.config/gnoblin/config.kdl"
myplugin {
    path "~/dev/myplugin/target/debug/libmyplugin.so"
}
```

```sh
GNOBLIN_BACKEND=nested gnoblin --config ~/dev/myplugin/dev.kdl
```

[Plugins](/plugins#add-a-plugin) has the directories Gnoblin searches and the load order.

## Core, std and services

Gnoblin has three libraries, and a plugin chooses which it uses:

| Library               | Rust path                  | Required | What it provides                                                        |
| --------------------- | -------------------------- | -------- | ----------------------------------------------------------------------- |
| `libgnoblin-core`     | `gnoblin`                  | Yes      | Windows, outputs, input claims, programs, timers and the session lock   |
| `libgnoblin-std`      | `gnoblin::std`             | No       | Workspaces, layouts, move and resize bindings, snapping and decorations |
| `libgnoblin-services` | `gnoblin::services::power` | No       | Desktop services read from the system, such as the battery              |

Every plugin shares one std object model: the windows, outputs and workspaces a bundled plugin made are the ones your
plugin sees. Use the core alone for a plugin with its own rules, such as a tiler. A plugin that uses a library that is not
installed fails to load and names it.

## React to events

A listener runs your code when something happens, such as a window opening. This one logs each new window to the
journal:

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

Open a window, and read the line with `journalctl --user -t windows -n 1`. A listener on the clients, the workspaces or the
outputs receives the objects themselves.

Every plugin's callbacks run on one thread, the plugin host. A `Gnoblin` is neither `Send` nor `Sync`: hand work from
another thread back to the plugin host with a `Poster`. A callback that runs longer than 2 seconds counts against the
plugin; [Plugins](/plugins#slow-plugins) says what happens next.

## Read your settings

Your plugin's settings are the keys of its own block in `config.kdl`, written the way the user writes any section:

```kdl
myplugin {
    greeting "hello"
    count 3
}
```

`g.config()` gives the block as the user wrote it: each key with its arguments, properties, children and the line it is on.
The host's keys `enabled`, `path`, `command` and `isolate` are not in it, so do not use those names for settings of your own.

```rust
use gnoblin::Gnoblin;
use gnoblin::config::Block;

fn apply(g: &Gnoblin, block: &Block) {
    for problem in block.unknown(&["greeting", "count"]) {
        g.report_config(&problem);
    }
    if let Some(key) = block.get("greeting") {
        match key.string() {
            Ok(greeting) => g.log(greeting),
            Err(problem) => g.report_config(&problem),
        }
    }
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    apply(g, &g.config()?);
    g.on_config(apply)?;
    Ok(())
}
```

Each key has typed readers that take one value (`bool`, `int`, `float`, `string`) or a list of strings (`strings`, for a
command and its arguments). A reader returns a problem when the key has another kind of value. `report_config` logs a
problem as a warning, with the file and line in front:

```text
config.kdl:3: `count` takes a whole number, not a string
```

An entry of a list, such as one shortcut, can take its settings as properties (`terminal binding="Super+Return"`) or as
children, mixed in one entry. `entry.key("binding")` reads one setting from either form, and returns a problem when it is
written twice. Its `words()` reads a command: a property string is split into words the way a shell splits them, without
running one, and the strings of a child are taken as written. `entry.unknown_keys(&[...])` reports properties and children
with a name you do not read.

Check your settings when you read them, and keep going with the ones that are right. `gnoblinctl config validate` checks
the host's keys of a block, and not yours. It cannot load your plugin to ask it.

When the user saves `config.kdl` with different settings for your plugin, the `on_config` callback runs with the new block.
Your plugin keeps running. A plugin with no `on_config` callback is reloaded instead, and its `main` reads the new block.
A line that only moves your block, such as a comment added above it, changes nothing.

Example 44 (`examples/44-native-config`) reads its settings this way and calls another plugin's export with
`g.call_export`.

## Export a function

An export is a function other programs call by name: `gnoblinctl plugin call`, and a shortcut with `call` in
`config.kdl`. Mark the function with `#[gnoblin::export("name")]` and register it with `g.export`:

```rust
use gnoblin::{Gnoblin, Res, Val};

/// Logs a greeting and answers it.
#[gnoblin::export("myplugin::greet")]
fn greet(g: &Gnoblin, args: &[Val]) -> Res<Val> {
    let name = match args.first() {
        Some(arg) => arg.text()?,
        None => "world",
    };
    let line = format!("hello, {name}");
    g.log(&line);
    Ok(Val::Text(line))
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> Res<()> {
    g.export(greet)?;
    Ok(())
}
```

```sh
gnoblinctl plugin call myplugin::greet Ada
```

```text
hello, Ada
```

The function receives the arguments as values: text, a boolean, an integer or a decimal. What it returns is the answer the
caller prints, and an `Err` is the reason the call failed. Name exports `area::verb`. When two plugins export one name, the
plugin earlier in load order runs it; see [Plugins](/plugins#call-a-plugin-s-functions).

## What a reload keeps

A reload starts a new generation of the plugin beside the old one, and the new one takes over in one step, only if it
started cleanly:

| Kept across a reload                                   | Lost with the old generation                                 |
| ------------------------------------------------------ | ------------------------------------------------------------ |
| Windows, with their Wayland connections and surfaces   | Variables and statics in your code                           |
| Nodes you adopt again by class and name (`adopt_node`) | Callbacks, keys, gestures, exports and timers you registered |
| State stored with `keep_state(key, bytes, version)`    | Threads your code started (their calls return `Retired`)     |
| Programs you start again with the same arguments       |                                                              |

Write the plugin so it registers everything every time it loads; the old registrations are removed, so no listener runs
twice. A key you took out stops working at the reload and reaches the focused app again. `keep_state` takes a version of your
own: a new generation that finds a version it does not understand starts from nothing.

Gnoblin never runs `cargo`. From a Gnoblin checkout, `cargo xtask watch-plugin PROJECT` rebuilds a Rust project on each source
change, and the session reloads the plugin when the build writes its file.

## Examples

The `examples/` directory of the Gnoblin source holds small plugins to build on:

- `01-minimal-core-plugin` and `08-no-workspaces` use the core alone.
- `06-rust-layout` arranges windows with a layout of its own and starts std's focus policy, so its windows take the
  keyboard.
- `10-hot-reload` is built for reloading while it runs.

The source of each bundled plugin is in `plugins/` of the Gnoblin source.
