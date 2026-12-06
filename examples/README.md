# Examples

One directory per example plugin of the modular framework, numbered as the table below numbers them. Each is a Cargo
project (`Cargo.toml`, `src/lib.rs`), and its `src/lib.rs` starts with a comment that says what the plugin shows and how to run
it.

Plugins run from `config.kdl` only. The dev loop is a symlink in your plugins folder and a block that enables the plugin with
`watch true`, so each build reloads it:

```sh
cargo build -p gnoblin-example-minimal-core-plugin
mkdir -p ~/.config/gnoblin/plugins
ln -sf "$PWD/target/debug/libminimal_core_plugin.so" ~/.config/gnoblin/plugins/
```

```kdl
// ~/.config/gnoblin/config.kdl
minimal-core-plugin {
    watch true
}
```

A plugin in the folder with no block does not load. The block's name is the file's without `lib` and `.so`, and `-` and `_`
are the same. `watch` follows the symlink to the file the build writes. Saving `config.kdl` loads the plugin into a running
session; `gnoblinctl plugin list` shows it. To keep your own `config.kdl` as it is, put the block in a `dev.kdl` that starts with
`include "~/.config/gnoblin/config.kdl"`, and start a nested session with `gnoblin --config dev.kdl`.

A plugin whose Layers column below says "Core, std" links `libgnoblin-std.so.1`, and one that says "Core, services" links
`libgnoblin-services.so.1`. In a source tree run `cargo xtask stage` first, and put `target/debug` on `LD_LIBRARY_PATH` for the
plugin; an installed Gnoblin has the libraries where the loader looks. The Enable column is the block each example needs.

| #   | Directory                                                           | Layers         | Enable                                                                                                                                                                                                                                                                 |
| --- | ------------------------------------------------------------------- | -------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1   | [`01-minimal-core-plugin`](01-minimal-core-plugin/src/lib.rs)       | Core           | `minimal-core-plugin { watch true }`                                                                                                                                                                                                                                   |
| 2   | [`02-std-prelude`](02-std-prelude/src/lib.rs)                       | Core, std      | `std-prelude { watch true }`                                                                                                                                                                                                                                           |
| 6   | [`06-rust-layout`](06-rust-layout/src/lib.rs)                       | Core, std      | `rust-layout { watch true }`                                                                                                                                                                                                                                           |
| 8   | [`08-no-workspaces`](08-no-workspaces/src/lib.rs)                   | Core           | `no-workspaces { watch true }`                                                                                                                                                                                                                                         |
| 9   | [`09-native-linked`](09-native-linked/src/lib.rs)                   | Core, std      | `native-linked { watch true }`, then read the log: the libraries it maps and the ABI it was built for                                                                                                                                                                  |
| 10  | [`10-hot-reload`](10-hot-reload/src/lib.rs)                         | Core           | `hot-reload { watch true }`, then `cargo build -p gnoblin-example-hot-reload` after an edit                                                                                                                                                                            |
| 19  | [`19-shader-tint`](19-shader-tint/src/lib.rs)                       | Core, std      | `shader-tint { watch true }`; `<Super>w` logs why a shader is not drawn                                                                                                                                                                                                |
| 20  | [`20-native-object`](20-native-object/src/lib.rs)                   | Core, std      | `native-object { watch true }`, then `<Super>e` takes the profile out of the session's profiles and puts it back                                                                                                                                                       |
| 21  | [`21-native-model`](21-native-model/src/lib.rs)                     | Core           | `native-model { watch true }`, then open and close windows                                                                                                                                                                                                             |
| 23  | [`23-native-services`](23-native-services/src/lib.rs)               | Core           | `native-services { watch true }`, then `<Super>e` asks for the session lock                                                                                                                                                                                            |
| 24  | [`24-native-scene`](24-native-scene/src/lib.rs)                     | Core, std      | `native-scene { watch true }`, then read the view and camera nodes with `gnoblinctl tree`                                                                                                                                                                              |
| 25  | [`25-native-style`](25-native-style/src/lib.rs)                     | Core, std      | `native-style { watch true }`, then read the `style:` lines the plugin logs                                                                                                                                                                                            |
| 26  | [`26-native-objects`](26-native-objects/src/lib.rs)                 | Core, std      | `native-objects { watch true }`, then read the `objects:` lines it logs and the window tiles with `gnoblinctl tree`                                                                                                                                                    |
| 28  | [`28-native-input`](28-native-input/src/lib.rs)                     | Core           | `native-input { watch true }`, then `Super+a` runs the two bindings of one chord and `Super+b` is handed to the next generation of the plugin on a reload                                                                                                              |
| 30  | [`30-native-pointer`](30-native-pointer/src/lib.rs)                 | Core           | `native-pointer { watch true }`, then drag with `Super` and the left button, click with the right button, and read the `pointer:` lines it logs                                                                                                                        |
| 32  | [`32-native-policy`](32-native-policy/src/lib.rs)                   | Core, std      | `native-policy { watch true }`, then ask a window to go fullscreen (the plugin refuses it) or to maximise (the stock answer fills the work area)                                                                                                                       |
| 33  | [`33-native-displays`](33-native-displays/src/lib.rs)               | Core, std      | `native-displays { watch true }`, and read the `displays:` lines it logs: the displays listed, a profile applied, a display added and removed                                                                                                                          |
| 34  | [`34-native-workspaces`](34-native-workspaces/src/lib.rs)           | Core, std      | `native-workspaces { watch true }`, map a few windows, then `Super+1` to `Super+8` pick a layout, `Super+9` and `Super+0` show the other workspace                                                                                                                     |
| 35  | [`35-native-root`](35-native-root/src/lib.rs)                       | Core           | `native-root { watch true }`, map a window and read the `root:` lines it logs: the timers, the build identity, `find`, `motion` and the compositor's settings                                                                                                          |
| 36  | [`36-native-clients`](36-native-clients/src/lib.rs)                 | Core, std      | `native-clients { watch true }`, map a window and read the `clients:` lines: a window passed as a `Client` to std                                                                                                                                                      |
| 37  | [`37-native-std-root`](37-native-std-root/src/lib.rs)               | Core, std      | `native-std-root { watch true }`, and read the `stdroot:` lines: what std adds to the root                                                                                                                                                                             |
| 38  | [`38-native-options`](38-native-options/src/lib.rs)                 | Core, std      | `native-options { watch true }`, and read the `ctoropts:` lines: objects made with the options of their constructors                                                                                                                                                   |
| 39  | [`39-native-errors`](39-native-errors/src/lib.rs)                   | Core           | `cargo build -p gnoblin-example-native-errors` then `native-errors { watch true }`, and read the `errors:` lines: a taken name (`already_exists`), a closed window (`not_found`) and a bad argument (no code)                                                          |
| 40  | [`40-services-battery`](40-services-battery/src/lib.rs)             | Core, services | `cargo build -p gnoblin-example-services-battery` then `services-battery { watch true }`, and read the `battery` lines: the battery from UPower, again at every change                                                                                                 |
| 41  | [`41-services-audio`](41-services-audio/src/lib.rs)                 | Core, services | `cargo build -p gnoblin-example-services-audio` then `services-audio { watch true }`; `Super+Up` and `Super+Down` move the volume, `Super+m` mutes, `Super+n` switches the default output, and the `audio` and `privacy` lines log it                                  |
| 42  | [`42-services-media`](42-services-media/src/lib.rs)                 | Core, services | `cargo build -p gnoblin-example-services-media` then `services-media { watch true }`; `Super+p` plays or pauses the active player, `Super+Right` seeks it forward 10 seconds, and the `media` lines log the players                                                    |
| 43  | [`43-services-notifications`](43-services-notifications/src/lib.rs) | Core, services | `cargo build -p gnoblin-example-services-notifications` then `services-notifications { watch true }`; the plugin serves notifications, `Super+Return` chooses the first action of the newest one, `Super+d` dismisses it, `Super+r` replies and `Super+s` serves again |
| 44  | [`44-native-key-remap`](44-native-key-remap/src/lib.rs)             | Core           | `cargo build -p gnoblin-example-native-key-remap` then `native-key-remap { watch true }`; `CapsLock` types `Escape`, and `gnoblinctl plugin call key-remap::map 30 48` types `a` as `b`, before every shortcut and client                                              |
| 45  | [`45-native-hot-corner`](45-native-hot-corner/src/lib.rs)           | Core           | `cargo build -p gnoblin-example-native-hot-corner` then `native-hot-corner { watch true }`; move the pointer into the top-left corner, and the `hot-corner:` line fires once each time                                                                                 |
| 46  | [`46-native-frame-time`](46-native-frame-time/src/lib.rs)           | Core           | `cargo build -p gnoblin-example-native-frame-time` then `native-frame-time { watch true }`, and read the `frame-time:` lines: each output's frame interval, draw time and missed frames                                                                                |
| 47  | [`47-native-protocol`](47-native-protocol/src/lib.rs)               | Core           | `cargo build -p gnoblin-example-native-protocol` then `native-protocol { watch true }`; `cargo run -p gnoblin-example-native-protocol-client -- 10 2 3` (or `split 11`, `identify`, `hold 4`) speaks the protocol it serves                                            |

Example 19 sets a custom shader. A window draws it unless the compositor's `compositor.user-shaders` setting is switched off, and only on a renderer that draws shaders; see
[custom shaders](../docs/guides/window-effects.md).

The numbers 12 to 18 are behaviours, not plugins, and run on the examples above:

| #   | Behaviour                                  | What runs it                                                                                                         |
| --- | ------------------------------------------ | -------------------------------------------------------------------------------------------------------------------- |
| 12  | Library upgrade without recompiling        | the stored plugins of `tests/modular/golden` (built once against ABI 1.0) on the libraries of a later minor           |
| 13  | A user plugin named in `config.kdl`        | a block with no `path` runs the plugin of its name from `$XDG_CONFIG_HOME/gnoblin/plugins/`                           |
| 14  | An installed plugin by name                | a block names a plugin installed beside the core; a user's plugin of that name replaces it                           |
| 15  | A plugin installed nowhere                 | its block's plugin is `missing` in `gnoblinctl plugin list`, and the other plugins run                               |
| 16  | The bundled plugins                        | `gnoblin` runs every bundled plugin; `name false` in `config.kdl` turns one off                                      |
| 17  | Correct operation without `libgnoblin-std` | examples 1 and 8 on an install with no std library; a plugin that uses std is told which library is missing           |
| 18  | Recovery from a failed reload              | build a broken `10-hot-reload` while it runs: the running plugin keeps serving and the log gives the reason           |
