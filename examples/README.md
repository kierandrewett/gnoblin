# Examples

Each directory is a small plugin that shows one part of the plugin API. Read them after
[Write a plugin](../docs/write-a-plugin.md), in the order below: the core first, then the std library, then the services
library. Each `src/lib.rs` starts with a comment that says what the plugin does and what to look for.

## Run an example

Example `NN-name` is the Cargo package `gnoblin-example-name`. It builds `target/debug/libname.so`, with `_` for `-`, and
`config.kdl` turns it on with a block called `name`.

Try an example in a nested session, so its keys and rules stay out of your own session. From the root of the Gnoblin
source:

1. Build the example:

    ```sh
    cargo build -p gnoblin-example-minimal-core-plugin
    ```

2. Write `example.kdl` in the root of the source. It includes your configuration and adds the example:

    ```kdl
    // example.kdl
    include "~/.config/gnoblin/config.kdl"
    minimal-core-plugin {
        // A relative path is read from the directory the session starts in.
        path "target/debug/libminimal_core_plugin.so"
    }
    ```

3. Start a session in a window with it:

    ```sh
    GNOBLIN_BACKEND=nested gnoblin --config example.kdl
    ```

Gnoblin watches the file of every plugin that is on, so each `cargo build` of the example reloads it in the running
session. `gnoblinctl plugin list` shows it, and `gnoblinctl log --plugin minimal-core-plugin` shows its log lines.

Some examples do the job of a bundled plugin, such as switching workspaces or serving notifications. The tables below
name that plugin: turn it off in `example.kdl` while you try the example, for instance with `workspace-switcher false`.

### Run against a source build

An example that uses std or services links `libgnoblin-std.so.1` or `libgnoblin-services.so.1`. With Gnoblin installed,
the session finds them. To run the `gnoblin` you built from source instead, run `cargo xtask stage` and put
`target/debug` on `LD_LIBRARY_PATH`:

```sh
cargo xtask stage
LD_LIBRARY_PATH="$PWD/target/debug" GNOBLIN_BACKEND=nested target/debug/gnoblin --config example.kdl
```

## The core

These use only `libgnoblin-core`: windows, input, programs and the session. Their `Cargo.toml` sets
`default-features = false`.

| Example                                                       | What it shows                                                                               | Try it                                                                                                |
| ------------------------------------------------------------- | ------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------- |
| [`01-minimal-core-plugin`](01-minimal-core-plugin/src/lib.rs) | A whole plugin in thirty lines: place, focus, bind keys                                     | `Super+Return` starts foot; `Super+q` closes a window                                                 |
| [`21-native-model`](21-native-model/src/lib.rs)               | The windows as a live collection, selections and listeners                                  | Open and close windows; read the `model:` lines                                                       |
| [`28-native-input`](28-native-input/src/lib.rs)               | Key bindings with priority, and a binding that declines a press                             | `Super+a` runs two bindings; `Super+b` across a reload                                                |
| [`30-native-pointer`](30-native-pointer/src/lib.rs)           | A pointer drag, a click and a touchpad swipe                                                | Drag with `Super` and the left button; turn off `pointer-drags`                                       |
| [`35-native-root`](35-native-root/src/lib.rs)                 | The root object: timers, `find`, the build identity, settings                               | Open a window; read the `root:` lines                                                                 |
| [`23-native-services`](23-native-services/src/lib.rs)         | Programs, idle watches, launches and the session lock                                       | `Super+e` asks for the lock; read the `services:` lines                                               |
| [`39-native-errors`](39-native-errors/src/lib.rs)             | The code and target of a refused call                                                       | Close a window; read the `errors:` lines                                                              |
| [`08-no-workspaces`](08-no-workspaces/src/lib.rs)             | A tiler with no workspaces: it writes each window's rectangle                               | Open windows; `Super+m` makes one the master                                                          |
| [`10-hot-reload`](10-hot-reload/src/lib.rs)                   | What survives a reload: kept state, nodes found by name, timers                             | Edit `STEP` and rebuild while it runs                                                                 |
| [`44-native-config`](44-native-config/src/lib.rs)             | A plugin's own block: settings with their places, heard live                                | A `native-config { greeting "hi" }` block; read `config:` lines                                       |
| [`45-native-key-remap`](45-native-key-remap/src/lib.rs)       | An input filter on the compositor thread remaps keys                                        | Press `CapsLock`: it is `Escape`; read the `remap:` lines                                             |
| [`46-native-hot-corner`](46-native-hot-corner/src/lib.rs)     | A hit test on the compositor thread: a hot corner                                           | Move the pointer to the top-left corner; read `hot-corner:` lines                                     |
| [`47-native-frame-time`](47-native-frame-time/src/lib.rs)     | A per-frame hook that measures presented frames                                             | Read the `frame-time:` lines                                                                          |
| [`48-native-protocol`](48-native-protocol/src/lib.rs)         | A Wayland protocol a plugin serves from its XML; events that make objects, windows as nodes | `cargo run -p gnoblin-example-native-protocol-client -- 10 2 3` (or `split 11`, `identify`, `hold 4`) |
| [`49-program-rust`](49-program-rust/src/main.rs)              | A plugin that is a program of its own: started, served and reloaded by the compositor       | `Super+p` lines the windows up; replace the program while it runs                                     |

`49-program-rust` is a binary in a workspace of its own. Build it with
`cargo build --manifest-path examples/49-program-rust/Cargo.toml` and give its block the `path` of
`examples/49-program-rust/target/debug/program-rust`.

## Python, JavaScript and TypeScript

These are program plugins too, run from their file or directory with `python3` or `node`. They import `gnoblin` from the
SDK Gnoblin installs (`just python-sdk` and `just node-sdk` in a source tree), with no pip or npm step. Give the block
the `path` of the directory (or of the file, for `53`); saving any file of it reloads the plugin.

| Example                                                          | What it shows                                                                 | Try it                                                               |
| ---------------------------------------------------------------- | ----------------------------------------------------------------------------- | -------------------------------------------------------------------- |
| [`50-python-std`](50-python-std/__main__.py)                     | Python on std: a workspace, a layout written in Python, std layouts, a style | Open windows; `Super+1` to `Super+4` change the layout               |
| [`51-javascript`](51-javascript/main.js)                         | JavaScript as ES modules: a grid, and a chord bound in an imported module    | Open windows; `Super+m` switches between the grid and a monocle      |
| [`52-typescript`](52-typescript/main.ts)                         | TypeScript in two modules, run with no build step: columns, then rows        | Open four windows; `Super+t` puts the focused one first              |
| [`53-python-binding`](53-python-binding/resize_keys.py)          | A key binding whose whole logic is Python: resize with keys                  | `Super+r`, then the arrows; `Return` keeps the size, `Escape` undoes |

## The std library

These use `gnoblin::std`: workspaces, layouts, styles, the scene and the window policy.

| Example                                                   | What it shows                                               | Try it                                                        |
| --------------------------------------------------------- | ----------------------------------------------------------- | ------------------------------------------------------------- |
| [`02-std-prelude`](02-std-prelude/src/lib.rs)             | The std prelude, and one workspace per output               | `Super+Right` and `Super+Left`; turn off `workspace-switcher` |
| [`34-native-workspaces`](34-native-workspaces/src/lib.rs) | Every layout of the library, and dragging a divider         | `Super+1` to `Super+8`; turn off `workspace-switcher`         |
| [`06-rust-layout`](06-rust-layout/src/lib.rs)             | A layout of your own, written as a closure                  | Open windows; `Super+Tab` swaps one with the first            |
| [`26-native-objects`](26-native-objects/src/lib.rs)       | Switching a workspace between layouts, and moving a divider | Open four windows; read the `objects:` lines                  |
| [`32-native-policy`](32-native-policy/src/lib.rs)         | The window policy, and refusing a window's request          | Fullscreen is refused; turn off the plugins listed below      |
| [`25-native-style`](25-native-style/src/lib.rs)           | Window styles, and a transition that is aborted             | Read the `style:` lines                                       |
| [`19-shader-tint`](19-shader-tint/src/lib.rs)             | A custom shader on every window                             | `Super+w` logs why a shader is not drawn                      |
| [`24-native-scene`](24-native-scene/src/lib.rs)           | A view and a camera in the scene                            | Open a window; read the `scene:` lines                        |
| [`33-native-displays`](33-native-displays/src/lib.rs)     | Output profiles, displays and what each monitor shows       | Read the `displays:` lines                                    |
| [`20-native-object`](20-native-object/src/lib.rs)         | Making, editing and listening to an output profile          | `Super+e` takes the profile out and puts it back              |
| [`37-native-std-root`](37-native-std-root/src/lib.rs)     | What the std prelude adds to the root and the outputs       | Read the `stdroot:` lines                                     |
| [`36-native-clients`](36-native-clients/src/lib.rs)       | Passing a window from the core to the std classes           | Open a window; read the `clients:` lines                      |
| [`38-native-options`](38-native-options/src/lib.rs)       | Constructor options, and what the library refuses           | Read the `ctoropts:` lines                                    |
| [`09-native-linked`](09-native-linked/src/lib.rs)         | That a plugin links the installed libraries and copies none | Read the libraries and ABI versions it logs                   |

`32-native-policy` does the jobs of `window-state`, `pointer-drags` and `workspace-slide`: turn those three off.

`19-shader-tint` draws only on a renderer that draws shaders, while custom shaders are on; see
[Window effects](../docs/guides/window-effects.md).

## The services library

These use `gnoblin::services` with the `services` feature, and no std. See the
[services library](../docs/services/overview.md).

| Example                                                             | What it shows                                 | Try it                                                               |
| ------------------------------------------------------------------- | --------------------------------------------- | -------------------------------------------------------------------- |
| [`40-services-battery`](40-services-battery/src/lib.rs)             | The battery from UPower, and its changes      | Read the `battery` lines                                             |
| [`41-services-audio`](41-services-audio/src/lib.rs)                 | Volume keys, and the audio and privacy state  | `Super+Up`, `Super+Down`, `Super+m` mute, `Super+n` next output      |
| [`42-services-media`](42-services-media/src/lib.rs)                 | Media keys, and a now-playing line from MPRIS | `Super+p`, `Super+Right` seeks                                       |
| [`43-services-notifications`](43-services-notifications/src/lib.rs) | Serving notifications, and acting on them     | `Super+Return`, `Super+d`, `Super+r`; turn off `notification-toasts` |

## Next

The bundled plugins in [`plugins/`](../plugins) are complete plugins built the same way: the workspaces, the window
frames, the launcher and the rest. The [API reference](https://gnoblin.org/reference) lists every class and member.

## What the tests run

`just modular` runs the examples in a headless session. It also runs behaviours that have numbers and no directory of
their own, which is why the directory numbers have gaps:

| Behaviour                      | How it runs                                                                       |
| ------------------------------ | --------------------------------------------------------------------------------- |
| 12: library upgrade            | The golden plugins of `tests/modular/golden`, built for ABI 1.0, on a later minor |
| 13: a user plugin              | A block with no `path` loads the plugin from the user's plugins folder            |
| 14: an installed plugin        | A block names an installed plugin; a user plugin replaces it                      |
| 15: a plugin installed nowhere | It is `missing` in `gnoblinctl plugin list`, and the others run                   |
| 16: the bundled plugins        | `gnoblin` runs every bundled plugin; `name false` turns one off                   |
| 17: no `libgnoblin-std`        | Examples 1 and 8 run; a std plugin is told the library is missing                 |
| 18: a failed reload            | A broken build of example 10 leaves the running plugin serving                    |
