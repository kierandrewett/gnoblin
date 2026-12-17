# Write a plugin

A plugin is a Rust library that Gnoblin loads into your session. It runs beside the
[bundled plugins](/plugins#bundled-plugins), so each plugin does one job: bind a few keys, place windows, draw a bar.

This page takes you from an empty folder to a plugin that runs in your session and reloads each time you rebuild it.
Then it shows how to react to windows, use workspaces and services, and find out what went wrong.

A plugin can also be a Python, JavaScript or TypeScript program: see
[Write a plugin in Python, JavaScript or TypeScript](/write-a-plugin-in-python-or-javascript).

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

3. Turn the plugin on in `config.kdl` with its name. Gnoblin watches the file of every plugin that is on, and follows the
   symlink to the file Cargo writes, so each build reloads it:

    ```kdl
    // ~/.config/gnoblin/config.kdl
    myplugin true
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

A new window is not drawn until the plugins have run what its arrival started: the listeners that hear of it, and the
`after(0)` timers and posts they make. A place you write in one of those is the place of the window's first frame.

A place you write later, from a timer with a delay, moves a window that is already on screen. A window waits for 300 ms
at most, then appears where the tree has it.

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

## Read your settings

Your plugin's settings are the keys of its own block in `config.kdl`, written the way the user writes any section:

```kdl
myplugin {
    greeting "hello"
    count 3
}
```

`g.config()` gives the block as the user wrote it: each key with its arguments, properties, children and the line it is on.
The host's keys `enabled` and `path` are not in it, so do not use those names for settings of your own.

```rust
use gnoblin::Gnoblin;
use gnoblin::config::Block;

fn apply(g: &Gnoblin, block: &Block) {
    for problem in block.unknown(&["greeting", "count"]) {
        g.report_config(&problem);
    }
    match block.get("greeting") {
        Ok(Some(key)) => match key.string() {
            Ok(greeting) => g.log(greeting),
            Err(problem) => g.report_config(&problem),
        },
        Ok(None) => {}
        Err(problem) => g.report_config(&problem),
    }
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    apply(g, &g.config()?);
    g.on_config(apply)?;
    Ok(())
}
```

`block.get("greeting")` reads a single setting. It returns a problem that names both lines when one file writes the
setting twice in one place. A later file that writes it again replaces it instead (see
[How plugin sections merge](/guides/configuration-files#how-plugin-sections-merge)).

`block.all("workspace")` reads a list: every key of that name, in the order written. `node.child("name")` reads a single
setting inside a block, as `get` does.

Each key has typed readers:

- `bool`, `int`, `float` and `string` take one value.
- `strings` takes a list of strings, such as a command and its arguments.

A reader returns a problem when the key has another kind of value. `report_config` logs a problem as a warning, with the
file and line in front:

```text
config.kdl:3: `count` takes a whole number, not a string
config.kdl:5: `count` of this plugin's section is written twice, at config.kdl:4 and config.kdl:5; write it once
```

An entry of a list, such as one shortcut, can take its settings as properties (`terminal binding="Super+Return"`) or as
children, mixed in one entry. Read them with these:

- `entry.key("binding")` reads one setting from either form, and returns a problem when it is written twice.
- `words()` reads a command: a property string is split into words the way a shell splits them, without running one, and
  the strings of a child are taken as written.
- `entry.unknown_keys(&[...])` reports properties and children with a name you do not read.

Check your settings when you read them, and keep going with the ones that are right. `gnoblinctl config validate` checks
the host's keys of a block, and not yours. It cannot load your plugin to ask it.

When the user saves `config.kdl` with different settings for your plugin, the `on_config` callback runs with the new block.
Your plugin keeps running. A plugin with no `on_config` callback is reloaded instead, and its `main` reads the new block.
A line that only moves your block, such as a comment added above it, changes nothing.

Example 44 (`examples/44-native-config`) reads its settings this way and calls another plugin's export with
`g.call_export`.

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

## Send events to other plugins

An event tells every plugin that listens that something happened. Unlike an export, an event can have any number of
listeners, and nothing answers it. Emit one with `g.emit_event`, and listen with `g.on_event`:

```rust
use gnoblin::{Gnoblin, Val};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    g.on_event("osd::shown", |g, args| {
        let what = match args.first() {
            Some(arg) => arg.text()?,
            None => "something",
        };
        g.log(&format!("the OSD showed {what}"));
        Ok(())
    })?;
    g.emit_event("osd::shown", &[Val::Text("volume".to_owned())])?;
    Ok(())
}
```

The arguments are the same kinds an export takes. Name events `area::what`, as you name exports.

- `emit_event` returns at once. The listeners run later, between callbacks, in the order the events were emitted, so an
  event never runs another plugin's code inside your callback.
- Every listener of the name hears the event, your own plugin's included.
- An event that nobody listens to is dropped, and a listener added later does not hear it.
- A listener ends with its plugin's generation, so after a reload only the new generation hears events.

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

## Run code in the compositor's path

Callbacks run on the plugin thread, a turn after the compositor decided. A hook runs inside the compositor, on its thread,
before it decides:

| Hook                      | Runs                                                                                  | Answers                                                                    |
| ------------------------- | ------------------------------------------------------------------------------------- | -------------------------------------------------------------------------- |
| `g.host().input_filter`   | for each input event and each device joining or leaving the seat, before it is routed | `Verdict::Pass` or `Verdict::Drop`; may change the event and inject others |
| `g.host().hit_test`       | each time the compositor asks what is under the pointer                               | `Hit::Default`, `Hit::Node(node)` or `Hit::Nothing`                        |
| `g.host().frame_hook`     | before each frame of an output and after it is presented                              | `true` to draw the next frame too; may set a node's `mesh` for the frame   |
| `g.host().serve_protocol` | for each bind, request and destroyed object of your protocol                          | events and errors through the `ProtocolSender`                             |

A hook blocks the compositor while it runs. A slow hook delays every frame and every key, and a hook that hangs or
crashes hangs or crashes the session.

Each call is timed, and one longer than 1 ms (input, hit tests) or 2 ms (frames, protocols) is logged with your plugin's
name. Keep a hook to arithmetic and table lookups, and post longer work to the plugin thread with `g.host().poster()`.

Before a compose, a frame hook's `frame.writer` reads where a node is in that frame and sets its `mesh` for it, with
no frame of lag: [bend a window with a mesh](/guides/window-effects#animate-a-mesh-each-frame) shows it.

A hook ends with your plugin's generation: turning the plugin off or reloading it removes it, after a call that is
running returns.

### Filter input

An input filter sees every event before the lock screen, grabs, shortcuts and clients do, so it sees the keys of the
lock screen's password too. Filters run in ascending priority, then in load order, and each sees the event as the ones
before it left it.

```rust
use gnoblin::hooks::{InputKind, Verdict};

#[gnoblin::main]
fn main(g: &gnoblin::Gnoblin) -> gnoblin::Res<()> {
    // CapsLock (58) is Escape (1) for every reader of the key.
    g.host().input_filter(0, |event, _inject| {
        if event.kind == InputKind::Key && event.code == 58 {
            event.code = 1;
        }
        Verdict::Pass
    })?;
    Ok(())
}
```

The `kind` of an event says which fields mean something:

| Kind                                          | Fields                                                                                 |
| --------------------------------------------- | -------------------------------------------------------------------------------------- |
| `Key`                                         | `code` (evdev), `state` 1 pressed or 0 released, `keysym` what the keymap makes it     |
| `PointerButton`                               | `code` (evdev), `state` 1 pressed or 0 released                                        |
| `PointerMotion`, `PointerMotionRelative`      | `x`, `y`, and `output` for a position                                                  |
| `PointerAxis`                                 | `x`, `y` in 1/120 of a wheel step                                                      |
| `PointerScroll`                               | a virtual pointer's frame: `x`, `y` in pixels, `source`, `flags`, `steps_x`, `steps_y` |
| `Touch`                                       | `code` the slot, `state` a `TouchState`, `x`, `y` on `output`                          |
| `GestureSwipe`, `GesturePinch`, `GestureHold` | `code` the fingers, `state` a `GestureState`, `x`, `y`, a pinch's `scale` and `angle`  |
| `TabletToolIn` to `TabletPad`                 | a drawing tablet's tool or pad                                                         |
| `DeviceAdded`, `DeviceRemoved`                | `device`, and for an arrival `name` and `code` the `device_caps` bits                  |

To find Super or Alt, read a key's `keysym`, not its `code`. The keysym is the key's symbol on the first level of the
active layout, such as `0xffeb` for Super_L. It follows the keymap, and these put a modifier on another key:

- an XKB option such as `caps:super` or `altwin:swap_alt_win`;
- a virtual keyboard's own keymap.

A key's `flags` has `key_flags::SHORTCUTS_INHIBITED` while the window with the keyboard grabs the session's shortcuts,
as a remote desktop or a virtual machine viewer does. A filter that reads a shortcut of its own, such as a tap of Super,
should let that key pass:

```rust
use gnoblin::hooks::{InputKind, Verdict, key_flags};

#[gnoblin::main]
fn main(g: &gnoblin::Gnoblin) -> gnoblin::Res<()> {
    // F13 (183) is this plugin's key, except in a window that grabs the shortcuts.
    g.host().input_filter(0, |event, _inject| {
        let grabbed = event.flags & key_flags::SHORTCUTS_INHIBITED != 0;
        if event.kind == InputKind::Key && event.code == 183 && !grabbed {
            // Act on F13 here. Dropping it keeps it from the focused window.
            return Verdict::Drop;
        }
        Verdict::Pass
    })?;
    Ok(())
}
```

A filter may change the fields or the kind, drop the event, or inject events with `inject.inject(...)`: a key, a
pointer event, a scroll frame, a touch point or a gesture sample. An injected event is routed after the one being
filtered and meets no filter.

A device joining or leaving is routed as it came whatever a filter does, because the seat must know its devices. A
filter cannot inject a device or a tablet event.

### Serve a protocol

`serve_protocol` takes your protocol's XML and the interface to advertise as a global. Every client sees the global while
your plugin runs. The callback gets each bind, request and destroyed object, and answers through the `ProtocolSender`
it is given, or one from `g.host().protocol_sender()` on another thread.

- An event that makes an object takes `EventArg::NewId`. Make the object first with `sender.create(parent, interface)`,
  for the client of `parent`; it exists for the client once that event is sent.
- An argument of the compositor's own `wl_surface`, `xdg_toplevel`, `wl_output` or `wl_seat` crosses as its tree node.
  A request gives you `Arg::Node`: the window's node for its surface or toplevel, the screen node of an output, the
  seat node. An event takes `EventArg::Node`, and the compositor sends the receiving client's own object of that node.

```rust
use gnoblin::hooks::{EventArg, ProtocolEvent};

const XML: &str = r#"<protocol name="example_notes_v1">
  <interface name="example_notes_v1" version="1">
    <request name="take"/>
    <event name="note"><arg name="id" type="new_id" interface="example_note_v1"/></event>
    <event name="finished" type="destructor"/>
  </interface>
  <interface name="example_note_v1" version="1">
    <event name="finished" type="destructor"/>
  </interface>
</protocol>"#;

#[gnoblin::main]
fn main(g: &gnoblin::Gnoblin) -> gnoblin::Res<()> {
    g.host().serve_protocol(XML, "example_notes_v1", 1, |sender, message| {
        if let (ProtocolEvent::Request, "take", []) = (message.kind, message.request, message.args.as_slice()) {
            // The note is the client's once the event `note` names it.
            if let Ok(note) = sender.create(message.object, "example_note_v1") {
                let _ = sender.send(message.object, 0, &[EventArg::NewId(note)]);
            }
        }
    })?;
    Ok(())
}
```

When your plugin stops or reloads, its protocol ends. The global goes, and each object a client still holds is ended:

- An object whose interface has a destructor event without arguments, as `finished` above, is sent that event.
- A client that holds any other object of the protocol is disconnected with a protocol error that names your plugin.

Give each interface such an event to let clients outlive your plugin.

Examples `45-native-key-remap`, `46-native-hot-corner`, `47-native-frame-time` and `48-native-protocol` run hooks: a key
remapper, a hot corner, a frame-time logger and a protocol with its client.

## Slow callbacks

Every plugin's callbacks run on one thread, so a slow callback delays every plugin. The other plugins wait for it and run
on when it returns. Gnoblin times each callback:

1. A callback that runs longer than 2 seconds is a strike against its plugin, and the log names the plugin.
2. Three strikes within 30 seconds make the plugin `degraded`. Gnoblin stops it, and the other plugins keep running.
3. A degraded plugin starts again after 1 second, then 2 seconds, then at most 4 seconds. Saving `config.kdl` starts it
   at once.
4. A plugin degraded three times within 30 seconds is `failed`. It stays stopped until you edit its block in `config.kdl`
   or rebuild it.

A `main` that runs longer than 5 seconds does not take over a reload, and the running generation keeps serving.

Native code cannot be interrupted, so no plugin receives events while a callback runs. If the plugins keep the session
waiting for 30 seconds, Gnoblin lets go of them all:

- Their nodes go, so what they drew disappears, such as window frames and the lock screen. A locked session stays
  locked.
- When the callback returns, every plugin starts again in a new generation.
- A callback that never returns leaves the session without plugins, and a locked session cannot be unlocked.

Keep callbacks short, and move long work to a thread of your own.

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

- [Write a plugin in Python, JavaScript or TypeScript](/write-a-plugin-in-python-or-javascript): the same API from a
  program of its own, with no build step.
- The [API reference](/reference) lists every class, member and event. Start with [Concepts](/reference/concepts).
  `rust-analyzer` shows the same documentation as you type.
- The [examples](https://github.com/kierandrewett/gnoblin/tree/main/examples) are small plugins, grouped by what they
  teach. Each one says how to run it.
- The [bundled plugins](https://github.com/kierandrewett/gnoblin/tree/main/plugins) are complete plugins: the workspaces,
  the window frames, the launcher and the rest.
- [Draw your own window frames](/recipes/window-frame) replaces a bundled plugin with your own.
