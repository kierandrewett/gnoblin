# Write a plugin

A plugin is a Rust library that Gnoblin loads into your session. It runs beside the
[bundled plugins](/plugins#bundled-plugins), so each plugin does one job: bind a few keys, place windows, draw a bar.

This page takes you from an empty folder to a plugin that runs in your session and reloads each time you rebuild it.
Then it shows how to react to windows, use workspaces and services, and find out what went wrong.

## Before you start

You need:

- Gnoblin installed and running, or a [nested session](/starting-gnoblin#in-a-window) to try plugins in.
- Rust from [rustup](https://rustup.rs/), at least the `rust-version` in the Gnoblin source's `Cargo.toml`.
- A C compiler, such as `gcc` or `clang`. The build compiles a small link stub for each Gnoblin library.
- The Gnoblin source. Your plugin builds against the `gnoblin` crate in it:

```sh
git clone https://github.com/kierandrewett/gnoblin.git ~/src/gnoblin
```

## Make the crate

Make a library crate outside the Gnoblin source:

```sh
cargo new --lib ~/dev/myplugin
cd ~/dev/myplugin
```

Replace `Cargo.toml` with:

```toml
[package]
name = "myplugin"
version = "0.1.0"
edition = "2024"

[lib]
# A plugin is a shared library that Gnoblin loads.
crate-type = ["cdylib"]

[dependencies]
gnoblin = { path = "../../src/gnoblin/crates/gnoblin" }
```

The `gnoblin` crate is the only dependency a plugin needs. It holds no copy of Gnoblin: the finished library uses the
Gnoblin libraries installed on the machine, so an update of Gnoblin does not need a rebuild of your plugin.

## Write the plugin

Put this in `src/lib.rs`:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    // Super+T starts a terminal. Change `foot` to the terminal you use.
    g.bind("Super+t", |g| g.spawn(["foot"]))?;
    g.log("myplugin is running");
    Ok(())
}
```

`#[gnoblin::main]` marks the function Gnoblin runs when it loads the plugin. `g` is the root of everything the plugin
can reach: the windows, the outputs, the input and the session.

Pick a key that nothing else binds. [Shortcuts](/guides/shortcuts#keys-the-bundled-plugins-bind) lists the keys the
bundled plugins take.

## Build and run it

1. Build the plugin:

    ```sh
    cargo build
    ```

    Cargo writes `target/debug/libmyplugin.so`: `lib`, the crate name with `-` turned to `_`, and `.so`.

2. Link the library into your plugins folder:

    ```sh
    mkdir -p ~/.config/gnoblin/plugins
    ln -s ~/dev/myplugin/target/debug/libmyplugin.so ~/.config/gnoblin/plugins/
    ```

3. Turn the plugin on in `config.kdl`. `watch true` reloads it each time the library changes:

    ```kdl
    // ~/.config/gnoblin/config.kdl
    myplugin {
        watch true
    }
    ```

Saving `config.kdl` loads the plugin. Press `Super+T` to start a terminal. Check that it runs:

```sh
gnoblinctl plugin list
gnoblinctl log --plugin myplugin --since 5m
```

`plugin list` shows `myplugin` as `running`, and the log has the line `myplugin is running`. When the plugin is not
running, `gnoblinctl plugin check ~/.config/gnoblin/plugins/libmyplugin.so` loads it in a dry run and prints why.
[Plugins](/plugins#add-a-plugin) has the folders Gnoblin searches and the load order.

## Reload while you edit

Change the text of `g.log` and run `cargo build` again. The running session loads the new library at once, and the log
has the new line. Windows stay open, and the new build replaces the old one only if it started cleanly. A build that does
not compile leaves the running plugin as it was.

To rebuild on every save of a source file, run this from the Gnoblin source:

```sh
cargo xtask watch-plugin ~/dev/myplugin
```

Gnoblin never runs `cargo` itself. A failed build prints its errors in the terminal that runs `watch-plugin`.

### Try it in a nested session

To keep your own session out of it, run a second Gnoblin in a window with a file that includes your configuration and adds
the plugin:

```kdl
// ~/dev/myplugin/dev.kdl
include "~/.config/gnoblin/config.kdl"
myplugin {
    path "~/dev/myplugin/target/debug/libmyplugin.so"
    watch true
}
```

```sh
GNOBLIN_BACKEND=nested gnoblin --config ~/dev/myplugin/dev.kdl
```

`println!` from the plugin prints in this terminal.

## React to events

A listener runs your code when something happens. This one logs each window that opens:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    g.on_client_created(|g, client, _clients| {
        let app_id = client.app_id().unwrap_or_default();
        let title = client.title().unwrap_or_default();
        g.log(&format!("opened {app_id}: {title}"));
    })?
    // Keep the listener for as long as the plugin runs.
    .keep();
    Ok(())
}
```

Open a window, and read the line with `gnoblinctl log --plugin myplugin`. The listener also hears the windows that were
open before the plugin started.

A listener stops when the value `on_client_created` returns is dropped. Call `keep()` on it, or store it, to keep it. A key
from `g.bind` stays bound for as long as the plugin runs.

Every plugin's code runs on one thread, between frames. Use the plugin's objects only from that thread, and keep
callbacks short: a slow callback delays every plugin. See [Slow callbacks](#slow-callbacks).

## Use workspaces, layouts and styles

The desktop model is in `gnoblin::std`: workspaces, layouts, window styles, transitions and the window policies. Bring it
into scope with the prelude. It also adds members to the core's classes, such as `client.workspace()`:

```rust
use gnoblin::Gnoblin;
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    g.clients()?
        .on_added(|g, client, _clients| {
            // The workspace a window joined, from the std library.
            let workspace = client
                .workspace()
                .ok()
                .flatten()
                .and_then(|workspace| workspace.id().ok())
                .unwrap_or_else(|| "none".to_owned());
            g.log(&format!("window joined workspace {workspace}"));
        })?
        .keep();
    Ok(())
}
```

Write `use gnoblin::std::prelude::*;`, never `use gnoblin::std;`, which hides Rust's own `std`.

Every plugin sees the same model: the workspaces the bundled `workspace-switcher` made are the ones your plugin reads. A
plugin with rules of its own, such as a tiler, can use the core alone: set `default-features = false` on the `gnoblin`
dependency, and the plugin never loads the std library.

The guides show one task each:

- [Workspaces](/guides/workspaces#workspaces-in-a-plugin) and [Window rules](/guides/window-rules)
- [Window effects](/guides/window-effects) and [Animations](/guides/animations#animate-a-window)
- [Bind a key in a plugin](/guides/shortcuts#bind-a-key-in-a-plugin)

## Use services

The services library reads the battery, sound, media players and notifications from the system. Turn on the `services`
feature:

```toml
[dependencies]
gnoblin = { path = "../../src/gnoblin/crates/gnoblin", features = ["services"] }
```

[Services library](/services/overview) shows how every service works, and each service has a page of its own.

## Export a function

An export is a function that other programs call by name, with `gnoblinctl plugin call` or a `call` shortcut in
`config.kdl`. Mark the function with `#[gnoblin::export("name")]`, and register it with `g.export`:

```rust
use gnoblin::{Gnoblin, Val};

/// Logs a greeting and answers it.
#[gnoblin::export("myplugin::greet")]
fn greet(g: &Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    let name = match args.first() {
        Some(arg) => arg.text()?,
        None => "world",
    };
    let line = format!("hello, {name}");
    g.log(&line);
    Ok(Val::Text(line))
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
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

The function receives each argument as a `Val`:

| Caller writes            | `Val`         |
| ------------------------ | ------------- |
| `true` or `false`        | `Val::Bool`   |
| A whole number           | `Val::Int`    |
| A number with a fraction | `Val::Double` |
| Anything else            | `Val::Text`   |

What the function returns is the answer the caller prints, and an `Err` is the reason the call failed. Name exports
`area::verb`. When two plugins export one name, the plugin earlier in [load order](/plugins#load-order) runs it.

## What a reload keeps

A reload starts a new generation of the plugin beside the old one. The new one takes over in one step, only if its
`main` returned `Ok`:

| Kept across a reload                                  | Lost with the old generation                        |
| ----------------------------------------------------- | --------------------------------------------------- |
| Windows, with their Wayland connections and surfaces  | Variables and statics in your code                  |
| State stored with `g.keep_state(key, bytes, version)` | Listeners, keys, exports and timers you registered  |
| Programs you start again with the same arguments      | Objects from the old generation: calls on them fail |

Register everything in `main`, every time it runs. The old registrations are removed, so nothing runs twice. A key that
the new build does not bind reaches the focused app again.

`g.kept_state(key)` gives the bytes and the version an earlier generation kept. The version is yours: when the new code
finds a version it does not understand, it starts from nothing. The store is empty after Gnoblin restarts.

## Slow callbacks

Every plugin's callbacks run on one thread, so a slow callback delays every plugin. Gnoblin times each callback:

1. A callback that runs longer than 2 seconds is a strike against its plugin, and the log names the plugin.
2. Three strikes within 30 seconds make the plugin `degraded`. Gnoblin stops it, and the other plugins keep running.
3. A degraded plugin starts again after 1 second, then 2 seconds, then at most 4 seconds. Saving `config.kdl` starts it
   at once.
4. A plugin degraded three times within 30 seconds is `failed`. It stays stopped until you edit its block in `config.kdl`
   or rebuild it with `watch true`.

A `main` that runs longer than 5 seconds does not take over a reload, and the running generation keeps serving.

A callback that never returns cannot be stopped, because native code cannot be interrupted. No plugin receives events
until it returns, and a locked session cannot be unlocked. Keep callbacks short, and move long work to a thread of your
own.

## When a call fails

A call that Gnoblin refuses returns `Err(Fail)`. Pass it on with `?`, or read it:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    g.on_client_closed(|g, client| {
        // A window that has closed refuses every call.
        if let Err(fail) = client.close() {
            g.log(&format!("{}: {}", fail.code(), fail.target().unwrap_or("none")));
        }
    })?
    .keep();
    Ok(())
}
```

- `fail.code()` says why, such as `not_found` or `already_exists`. [Errors](/reference/errors) lists every code.
- `fail.target()` names the object and member, such as `Client#7.close`.
- `fail.reason()` is `None` for a bad argument, whose code is `invalid_argument`.

An `Err` from a callback or a key binding is written to the log, and the plugin keeps running. An `Err` from `main` stops
the load, and `gnoblinctl plugin list` shows its text.

A panic in a callback is caught and logged, and the next event still arrives. This needs Cargo's default
`panic = "unwind"`: a plugin built with `panic = "abort"` does not compile.

## Read your plugin's log

`g.log` writes a line to Gnoblin's log, tagged with your plugin's name. Read it in one of these ways:

- `gnoblinctl log --plugin myplugin --follow` shows the plugin's lines as they come, and Gnoblin's lines about the plugin:
  loaded, reloaded, degraded, failed.
- `gnoblinctl log --plugin myplugin --level WARN` shows why a plugin was degraded or failed.
- In a [nested session](#try-it-in-a-nested-session), `println!` prints in the terminal.

[Logging](/guides/logging#read-one-plugin-s-records) has every filter.

## Next steps

- The [API reference](/reference) lists every class, member and event. Start with [Concepts](/reference/concepts).
  `rust-analyzer` shows the same documentation as you type.
- The [examples](https://github.com/kierandrewett/gnoblin/tree/main/examples) are small plugins, grouped by what they
  teach. Each one says how to run it.
- The [bundled plugins](https://github.com/kierandrewett/gnoblin/tree/main/plugins) are complete plugins: the workspaces,
  the window frames, the launcher and the rest.
- [Draw your own window frames](/recipes/window-frame) replaces a bundled plugin with your own.
