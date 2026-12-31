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
- A C compiler, such as `gcc` or `clang`.
- The Gnoblin source. Your plugin builds against the `gnoblin` crate in it:

```sh
git clone https://github.com/kierandrewett/gnoblin.git ~/src/gnoblin
```

## Make the crate

Make a library crate outside the Gnoblin source, and add the `gnoblin` crate from the source to it:

```sh
cargo new --lib ~/dev/myplugin
cd ~/dev/myplugin
cargo add gnoblin --path ~/src/gnoblin/crates/gnoblin
```

Add this to `Cargo.toml`, so that Cargo builds a shared library that Gnoblin can load:

```toml
[lib]
crate-type = ["cdylib"]
```

The `gnoblin` crate is the only dependency a plugin needs. The built library uses the Gnoblin libraries installed on the
machine, so updating Gnoblin does not need a rebuild of your plugin.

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

The first argument of `bind` is a chord: modifiers and one key joined by `+`, as [Chord syntax](/guides/shortcuts#chord-syntax)
writes it. Pick a chord that nothing else binds. [Shortcuts](/guides/shortcuts#keys-the-bundled-plugins-bind) lists the keys
the bundled plugins take.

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

Saving `config.kdl` loads the plugin. `myplugin true` is the short form of `myplugin { enabled true }`, and
[Configure a plugin](/plugins#configure-a-plugin) lists the keys Gnoblin reads in a plugin's block.

Press `Super+T` to start a terminal. Check that the plugin runs:

```sh
gnoblinctl plugin list
# --since takes an age, such as 5m or 2h, or an RFC 3339 time.
gnoblinctl log --plugin myplugin --since 5m
```

`plugin list` shows `myplugin` as `running`, and the log has the line `myplugin is running`. When the plugin is not
running, `gnoblinctl plugin check ~/.config/gnoblin/plugins/libmyplugin.so` loads it in a dry run and prints why.
[Plugins](/plugins#add-a-plugin) has the folders Gnoblin searches and the load order.

## Reload while you edit

Change the text of `g.log` and run `cargo build` again. The running session loads the new library at once, and the log
has the new line. Windows stay open, and the new build replaces the old one only if it started cleanly. A build that does
not compile leaves the running plugin as it was.

To rebuild on every save of a source file, run this in the plugin's folder:

```sh
cd ~/dev/myplugin
gnoblinctl plugin watch
```

Gnoblin never runs `cargo` itself. A failed build prints its errors in the terminal that runs `plugin watch`.

### Try it in a nested session

To keep your own session out of it, run a second Gnoblin in a window with a file that includes your configuration and adds
the plugin:

```kdl
// ~/dev/myplugin/dev.kdl
// Your own configuration, then this plugin's build.
include "~/.config/gnoblin/config.kdl"
myplugin {
    // Load this file instead of searching the plugins folder.
    path "~/dev/myplugin/target/debug/libmyplugin.so"
}
```

```sh
GNOBLIN_BACKEND=nested gnoblin --config ~/dev/myplugin/dev.kdl
```

`GNOBLIN_BACKEND=nested` opens the session as a window of the desktop you are in.
[Run in a window or on hardware](/starting-gnoblin#run-in-a-window-or-on-hardware) lists every value of
`GNOBLIN_BACKEND` and the window's size settings.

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
posts and `g.host().after(0, ...)` timers they make. A place you write in one of those is the place of the window's first
frame.

A place you write later, such as from `after` with a delay above `0` ms, moves a window that is already on screen.

No clock ends the wait: the window is drawn when the plugins are done with it, however long that takes. A plugin that keeps
the host from ever idling (a timer due at once that arms itself again, a post that posts itself again) keeps every new
window from being drawn.

With no plugin running, or when the last one stops, nothing waits.

## Use workspaces, layouts and styles

The desktop model is in `gnoblin::stdlib`: workspaces, layouts, window styles, transitions and the window policies. Bring it
into scope with the prelude. It also adds members to the core's classes, such as `client.workspace()`:

```rust
use gnoblin::Gnoblin;
use gnoblin::stdlib::prelude::*;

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

Every plugin sees the same model: the workspaces the bundled `workspace-switcher` made are the ones your plugin reads. A
plugin with rules of its own, such as a tiler, can use the core alone and turn the `stdlib` feature off (see
[Use services](#use-services)).

The guides show one task each:

- [Workspaces](/guides/workspaces#workspaces-in-a-plugin) and [Window rules](/guides/window-rules)
- [Window effects](/guides/window-effects) and [Animations](/guides/animations#animate-a-window)
- [Shortcuts in a plugin](/guides/shortcuts-in-plugins)

## Use services

The services library reads the battery, sound, media players and notifications from the system. The `gnoblin` crate
has a Cargo feature for each library above the core, and a plugin never loads a library whose feature is off:

| Feature    | Default | Adds                                                                              |
| ---------- | ------- | --------------------------------------------------------------------------------- |
| `stdlib`   | on      | `gnoblin::stdlib`: workspaces, layouts, styles, the scene and the window policies |
| `services` | off     | `gnoblin::services`: the battery, sound, media players and notifications          |

Change them from the plugin's folder:

```sh
# Turn the services library on.
cargo add gnoblin --path ~/src/gnoblin/crates/gnoblin --features services
# Turn the std library off.
cargo add gnoblin --path ~/src/gnoblin/crates/gnoblin --no-default-features
```

[Services library](/services/overview) shows how every service works, and each service has a page of its own.

## Read your settings

Your plugin's settings are the keys of its own block in `config.kdl`, written the way the user writes any section. This
plugin reads two:

```kdl
myplugin {
    greeting "hello"
    count 3
}
```

| Setting    | Accepted values            | Default   | Effect                          |
| ---------- | -------------------------- | --------- | ------------------------------- |
| `greeting` | a string                   | `"hello"` | The line the plugin logs        |
| `count`    | a whole number, `1` to `5` | `1`       | How many times it logs the line |

`g.config()` gives the block as the user wrote it: each key with its arguments, properties, children and the line it is on.
The host's keys `enabled` and `path` are not in it, so do not use those names for settings of your own. [Configure a
plugin](/plugins#configure-a-plugin) lists them.

```rust
use gnoblin::Gnoblin;
use gnoblin::config::{Block, Node, Problem};

/// The setting `name`, or `default` when it is missing or wrong.
fn setting<T>(g: &Gnoblin, block: &Block, name: &str, default: T, read: impl Fn(&Node) -> Result<T, Problem>) -> T {
    match block.get(name).and_then(|key| key.map(&read).transpose()) {
        Ok(value) => value.unwrap_or(default),
        Err(problem) => {
            g.report_config(&problem);
            default
        }
    }
}

fn apply(g: &Gnoblin, block: &Block) {
    for problem in block.unknown(&["greeting", "count"]) {
        g.report_config(&problem);
    }
    let greeting = setting(g, block, "greeting", "hello".to_owned(), |key| key.string().map(str::to_owned));
    // A count out of range is brought into it.
    let count = setting(g, block, "count", 1, |key| key.int()).clamp(1, 5);
    for _ in 0..count {
        g.log(&greeting);
    }
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    apply(g, &g.config()?);
    g.on_config(apply)?;
    Ok(())
}
```

Find a key with these:

| Call                 | Returns                          | Finds                                                  |
| -------------------- | -------------------------------- | ------------------------------------------------------ |
| `block.get("name")`  | `Result<Option<&Node>, Problem>` | the one key `name`; `None` when it is not written      |
| `block.all("name")`  | an iterator of `&Node`           | every key `name`, in the order written: a list         |
| `node.child("name")` | `Result<Option<&Node>, Problem>` | the one key `name` inside a key's block, as `get` does |

`get` and `child` return a problem that names both lines when one file writes the key twice in one place. A later file
that writes it again replaces it instead (see
[How plugin sections merge](/guides/configuration-files#how-plugin-sections-merge)).

Each key has typed readers:

| Reader    | Returns       | Reads                                             |
| --------- | ------------- | ------------------------------------------------- |
| `bool`    | `bool`        | `true` or `false`                                 |
| `int`     | `i64`         | one whole number, such as `3`                     |
| `float`   | `f64`         | one number, such as `0.5` or `3`                  |
| `string`  | `&str`        | one string, such as `"hello"`                     |
| `strings` | `Vec<String>` | one or more strings, such as `"foot" "-e" "htop"` |

A reader returns a problem when the key has another kind of value. `report_config` logs a problem as a warning, with the
file and line in front:

```text
config.kdl:3: `count` takes a whole number, not a string
config.kdl:5: `count` of this plugin's section is written twice, at config.kdl:4 and config.kdl:5; write it once
```

An entry of a list, such as one shortcut, can take its settings as properties (`terminal binding="Super+Return"`) or as
children (`terminal { binding "Super+Return" }`), mixed in one entry:

| Call                         | Returns                        | Reads                                                          |
| ---------------------------- | ------------------------------ | -------------------------------------------------------------- |
| `entry.key("binding")`       | `Result<Option<Key>, Problem>` | one setting in either form; a problem when it is written twice |
| `key.words()`                | `Result<Vec<String>, Problem>` | a program and its arguments, split as below                    |
| `entry.unknown_keys(&[...])` | `Vec<Problem>`                 | a problem for each property and child not in the list          |

A `Key` also has the readers `bool`, `int`, `float` and `string`.

`words()` takes each string of a child as one word, and splits a property's string the way a shell does:

- Spaces separate words, and quotes keep spaces in a word.
- A backslash takes the next character as it is.
- No shell runs, so `$HOME`, `~` and pipes stay as written.

Check your settings when you read them, and keep going with the ones that are right. `gnoblinctl config validate` checks
the host's keys of a block, and not yours. It cannot load your plugin to ask it.

When the user saves `config.kdl` with different settings for your plugin, the `on_config` callback runs with the new block.
Your plugin keeps running. A plugin with no `on_config` callback is reloaded instead, and its `main` reads the new block.
A line that only moves your block, such as a comment added above it, changes nothing.

The `native-config` example in the Gnoblin source's `examples` folder reads its settings this way and calls another
plugin's export with `g.call_export`.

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

What the function returns is the answer the caller prints, and an `Err` is the reason the call failed.

An export's name is any text that is not empty. Name exports `area::verb`, such as `myplugin::greet`, so that names do
not clash. When two plugins export one name, the plugin earlier in [load order](/plugins#load-order) runs it.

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

An event's name is any text that is not empty; `area::what` is the convention, as for exports. Its arguments are `Val`s,
the kinds an export takes: `Bool`, `Int`, `Double` and `Text`.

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

`g.keep_state(key, bytes, version)` stores bytes for the next generation:

- `key` is a name of your choosing, such as `"layout"`. Keep several keys for several pieces of state.
- `bytes` is any byte slice your code can read back, up to 16 MiB for all keys together.
- `version` is a `u32` of your choosing. Raise it when the format of the bytes changes.

`g.kept_state(key)` gives the bytes and the version, or `None` when nothing is kept. When the new code finds a version it
does not understand, it starts from nothing. The store is empty after Gnoblin restarts.

## What stopping a plugin removes

A plugin stops when `config.kdl` switches it off or removes its block, when it asks to exit, and when it is degraded or
fails. Nothing takes over from it, so Gnoblin takes back everything it held. A plugin does not undo any of this in a
shutdown hook, and a shell that hosts plugins keeps no second teardown of its own:

- Every node it made goes, with the nodes beneath it: from `adopt_node`, `adopt_ephemeral_node` or `create_node`. A window,
  or a node of another plugin, that sits inside one of its nodes is put under the root first, so it stays.
- The keyboard: when the seat's focus was on one of its nodes, the keyboard goes back to the window that had it before the
  node took it.
- Every claim: chords, gestures, regions, devices, and the input grab on its node, so clients and other bindings hear the
  keys and the pointer again.
- The cursor it chose on the seat (`cursor_shape`, `cursor_image`, its hotspot and `cursor_hidden`), unless another plugin chose
  one after it. The cursor of the client under the pointer shows again.
- The room its bars reserved along the edges of the outputs (`desks.reserve`), and the room its frames took round windows.

Start the plugin again and it makes and claims what it needs again. A reload is not a stop: the nodes, the cursor and the
claims of the old generation stay for the new one to adopt.

## Run code in the compositor's path

Callbacks run on the plugin thread, a turn after the compositor decided. A hook runs inside the compositor, on its thread,
before it decides. Register hooks on `g.host()` in `main`. Each takes a function `f`:

- **`input_filter(priority, f)`** runs for each input event and each device joining or leaving the seat, before the lock
  screen, shortcuts and windows see it.
    - `f(event, inject)` gets the event as `&mut InputEvent`, which it may change, and an `Injector` that routes more
      events after this one.
    - `Verdict::Pass` routes the event as `f` left it.
    - `Verdict::Drop` ends it: no later filter, shortcut or window sees it.
- **`hit_test(priority, f)`** runs each time the compositor asks what takes the pointer at a point.
    - `f(x, y)` gets the point in logical pixels of the layout, as `f64`.
    - `Hit::Default` leaves the choice to the next test, then to the compositor.
    - `Hit::Node(node)` gives the pointer to a window's node or a node of the scene tree.
    - `Hit::Nothing` gives the pointer to nothing.
- **`frame_hook(output, f)`** runs before each frame of an output is composed, and after it is shown.
    - `f(frame)` gets a `FrameInfo`: the output's connector `name`, the `phase` and the frame's timing.
    - In the phase `FramePhase::BeforeCompose`, `true` draws the next frame even when nothing changed, which keeps an
      animation running. `false` draws it only when something changes.
    - In the phase `FramePhase::Presented`, the frame is on screen, and the answer is ignored.
- **`serve_protocol(xml, global, version, f)`** runs for each bind, request and destroyed object of your protocol.
    - `f(sender, message)` gets a `ProtocolSender` to answer with and a `ProtocolMessage`.
    - The message's `kind` is `Bind`, `Request` or `Destroyed`. `f` returns nothing.

The arguments before `f` choose which calls a hook gets:

| Argument   | Type           | Accepted values                                 | Effect                                                                              |
| ---------- | -------------- | ----------------------------------------------- | ----------------------------------------------------------------------------------- |
| `priority` | `i32`          | any whole number; the examples use `0`          | Lower runs first. Equal priorities run in load order, then in the order registered. |
| `output`   | `Option<&str>` | a connector name, such as `DP-2`, or `None`     | A name runs for that connector's frames only. `None` runs for every output.         |
| `xml`      | `&str`         | a protocol's XML, as `wayland-scanner` reads it | The interfaces, requests and events your plugin serves.                             |
| `global`   | `&str`         | the name of an interface in `xml`               | The global that clients bind.                                                       |
| `version`  | `u32`          | `1` or more                                     | The version advertised, capped at the interface's own version.                      |

`gnoblinctl output list` prints the connector names. A hook for a connector with no monitor runs once a monitor appears
on it. A `global` that `xml` does not declare, or a `version` of `0`, makes the registration fail with the reason.

Every argument is required, and a hook keeps the values it was registered with. To change one, call `unsubscribe` on
the `Subscription` the registration returned, and register the hook again.

A hook runs from the moment your plugin's generation takes over. Reloading the plugin or turning it off removes it, after
a call that is running returns.

A hook blocks the compositor while it runs, so a slow hook delays every frame and every key, and a hook that hangs or
crashes hangs or crashes the session. A call longer than 1 ms (input, hit tests) or 2 ms (frames, protocols) is logged
with your plugin's name. Post longer work to the plugin thread with `g.host().poster()`.

This input filter turns Caps Lock into Escape for the lock screen, shortcuts and every window:

```rust
use gnoblin::Gnoblin;
use gnoblin::hooks::{InputKind, Verdict};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    // Evdev codes: Caps Lock is 58, Escape is 1.
    g.host().input_filter(0, |event, _inject| {
        if event.kind == InputKind::Key && event.code == 58 {
            event.code = 1;
        }
        Verdict::Pass
    })?;
    Ok(())
}
```

[Hooks and plugin protocols](/reference/hooks) lists the fields of each input event, what a hit test may name, a frame's
timing and mesh writer, and each protocol message. The examples `native-key-remap`, `native-hot-corner`,
`native-frame-time` and `native-protocol` show one hook each: a key remapper, a hot corner, a frame-time logger and a
protocol with its client.

## Draw a picture

Gnoblin draws no interface. A plugin that shows something renders it with a UI library and hands the pixels to a
`buffer` node, which the compositor stretches over the node's rectangle. Draw the picture at the monitor's
`effective_scale`, so that each pixel of the picture is one pixel the compositor composes.

This plugin shows a checkerboard of squares one logical pixel wide. It stays sharp at any scale, supersampling included,
and draws again when the monitor's scale changes:

```rust
use gnoblin::Gnoblin;
use gnoblin::tree::{Node, Pixels};

// The picture's side, in logical pixels.
const SIDE: f64 = 32.0;

// Draws the squares at `scale` pixels per logical pixel.
fn draw(panel: &Node, scale: f64) -> gnoblin::Result<()> {
    let side = (SIDE * scale).ceil() as u32;
    let mut rows = Vec::with_capacity(side as usize * side as usize * 4);
    for y in 0..side {
        for x in 0..side {
            // The logical pixel this pixel belongs to.
            let (column, row) = ((f64::from(x) / scale) as u32, (f64::from(y) / scale) as u32);
            let shade = if (column + row) % 2 == 0 { 255 } else { 0 };
            rows.extend_from_slice(&[shade, shade, shade, 255]);
        }
    }
    panel.set_pixels(&Pixels {
        width: side,
        height: side,
        rows: &rows,
        damage: &[],
    })?;
    Ok(())
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let host = g.host();
    let panel = host.create_node("buffer")?;
    panel.set("x", 40.0)?;
    panel.set("y", 40.0)?;
    panel.set("width", SIDE)?;
    panel.set("height", SIDE)?;
    panel.insert_into(&host.root()?, None)?;
    // Draw at the first monitor's scale now...
    if let Some(screen) = host.outputs()?.first() {
        draw(&panel, screen.effective_scale()?)?;
    }
    // ...and again whenever a monitor's scale or supersample changes.
    host.on_class_property_changed("screen", "effective_scale", move |_, screen, _| {
        draw(&panel, screen.get_f64("effective_scale")?)
    })?;
    Ok(())
}
```

A picture is `ceil(width * scale)` by `ceil(height * scale)` pixels for a node of `width` by `height` logical pixels. A
node's `buffer_scale` is the same number for a node that is already on a monitor, so a plugin that redraws a shown
picture can read that instead.

Do not size pixels from `output_scale`. It is the scale the user set, without the supersample factor, so a picture drawn
at it is stretched by the factor and shows soft. [Monitors in plugins](/guides/monitors-in-plugins#read-a-monitor-s-scales)
compares the three numbers.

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

## What keeps a retired library mapped

Each generation runs from a copy of your library. When a generation stops or a reload replaces it, Gnoblin unmaps that copy
once nothing can reach it, so switching a plugin off and on again does not grow the session. A copy goes when:

- The generation holds nothing. Its listeners, keys, timers, hooks and posted calls are removed when it retires.
- No thread is inside the library. Each thread you started has ended or is parked outside your code.

Gnoblin looks again at a copy that cannot go yet, after waits that double from 0.1 s to 12.8 s, and whenever any plugin
stops, reloads or loads. The log says which thread is inside it. These keep a copy until the session ends:

- A thread you started that never ends. End it in a shutdown hook (`g.on_shutdown`), or when `Poster::post` fails, which it
  does once the generation retires.
- A thread started with `std::thread::spawn` on the plugin thread. Rust's standard library leaves a thread-local destructor on
  the thread that spawns, so the copy stays mapped even after the new thread has ended.
- A `thread_local!` of a type with a destructor (`RefCell<Vec<_>>`, `Rc<_>`) that the plugin thread used. Keep the value in
  a `Cell` that holds a leaked `&'static` reference, so the slot has nothing to drop.

`gnoblinctl plugin list` shows `N of LIMIT retired plugin libraries retained`, with the size they hold and how many stay for
the reason above. At the limit, a plugin that loads again is refused with that reason, and the running generation keeps
serving. Log out and back in to unmap them.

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
- `gnoblinctl log --plugin myplugin --level WARN` shows why a plugin was degraded or failed. `--level` takes `ERROR`,
  `WARN`, `INFO`, `DEBUG` or `TRACE`, in any case, and keeps that level and the more severe ones.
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
