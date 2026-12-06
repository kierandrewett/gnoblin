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

Link the build into the plugins folder once, and turn the plugin on with `watch true`:

```sh
mkdir -p ~/.config/gnoblin/plugins
ln -s ~/dev/myplugin/target/debug/libmyplugin.so ~/.config/gnoblin/plugins/
```

```kdl
// ~/.config/gnoblin/config.kdl
myplugin {
    watch true
}
```

Saving `config.kdl` loads the plugin, and each `cargo build` after that reloads it in the running session. `watch` follows
the symlink to the file Cargo writes. Check that it runs:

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
    watch true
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
change, so a block with `watch true` reloads it.

## Run code in the compositor's path

Callbacks run on the plugin thread, a turn after the compositor decided. A hook runs inside the compositor, on its thread,
before it decides:

| Hook                      | Runs                                                                                  | Answers                                                                    |
| ------------------------- | ------------------------------------------------------------------------------------- | -------------------------------------------------------------------------- |
| `g.host().input_filter`   | for each input event and each device joining or leaving the seat, before it is routed | `Verdict::Pass` or `Verdict::Drop`; may change the event and inject others |
| `g.host().hit_test`       | each time the compositor asks what is under the pointer                               | `Hit::Default`, `Hit::Node(node)` or `Hit::Nothing`                        |
| `g.host().frame_hook`     | before each frame of an output and after it is presented                              | `true` to draw the next frame too                                          |
| `g.host().serve_protocol` | for each bind, request and destroyed object of your protocol                          | events and errors through the `ProtocolSender`                             |

A hook blocks the compositor while it runs. A slow hook delays every frame and every key, and a hook that hangs or
crashes hangs or crashes the session. Each call is timed, and one longer than 1 ms (input, hit tests) or 2 ms (frames,
protocols) is logged with your plugin's name. Keep a hook to arithmetic and table lookups, and post longer work to the
plugin thread with `g.host().poster()`.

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
| `Key`, `PointerButton`                        | `code` (evdev), `state` 1 pressed or 0 released                                        |
| `PointerMotion`, `PointerMotionRelative`      | `x`, `y`, and `output` for a position                                                  |
| `PointerAxis`                                 | `x`, `y` in 1/120 of a wheel step                                                      |
| `PointerScroll`                               | a virtual pointer's frame: `x`, `y` in pixels, `source`, `flags`, `steps_x`, `steps_y` |
| `Touch`                                       | `code` the slot, `state` a `TouchState`, `x`, `y` on `output`                          |
| `GestureSwipe`, `GesturePinch`, `GestureHold` | `code` the fingers, `state` a `GestureState`, `x`, `y`, a pinch's `scale` and `angle`  |
| `TabletToolIn` to `TabletPad`                 | a drawing tablet's tool or pad                                                         |
| `DeviceAdded`, `DeviceRemoved`                | `device`, and for an arrival `name` and `code` the `device_caps` bits                  |

A filter may change the fields or the kind, drop the event, or inject events with `inject.inject(...)`: a key, a
pointer event, a scroll frame, a touch point or a gesture sample. An injected event is routed after the one being
filtered and meets no filter. A device joining or leaving is routed as it came whatever a filter does, because the seat
must know its devices, and a filter cannot inject one or a tablet event.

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
one whose interface has a destructor event without arguments, as `finished` above, is sent it; a client that holds any
other object of the protocol is disconnected with a protocol error that names your plugin. Give each interface such an
event to let clients outlive your plugin.

## Examples

The `examples/` directory of the Gnoblin source holds small plugins to build on:

- `01-minimal-core-plugin` and `08-no-workspaces` use the core alone.
- `06-rust-layout` arranges windows with a layout of its own and starts std's focus policy, so its windows take the
  keyboard.
- `44-native-key-remap`, `45-native-hot-corner`, `46-native-frame-time` and `47-native-protocol` run hooks on the
  compositor's thread: a key remapper, a hot corner, a frame-time logger and a protocol with its client.
- `10-hot-reload` is built for reloading while it runs.

The source of each bundled plugin is in `plugins/` of the Gnoblin source.
