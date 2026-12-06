# Architecture

This file is a map of the source tree: what each part does, where to find it, and the rules between the parts. It
describes things that rarely change. How a part works is in that crate's own documentation (`//!` at the top of its
`lib.rs` and modules); what the user sees is in `docs/`.

## The problem

Gnoblin is a Wayland compositor that does not decide what the desktop looks like. Plugins do. A plugin is a native
module written in Rust that the compositor loads into its own process, and it may use as much or as little of Gnoblin's
desktop library as it wants. Many plugins run at once on one plugin host, each from its own block of `config.kdl`. The
desktop a user sees is the bundled plugins (`workspace-switcher`, `window-frames`, `window-menu`, `window-state`,
`alerts`, `pointer-drags`, `workspace-slide`, `launcher`, `notification-toasts` and `media-keys`, in that load order), each
on by default and off with `NAME false`, plus any plugin the user adds.

Three layers, the dependency arrow always pointing down; the services library sits beside std, on the core alone:

```text
myplugin.so                           a plugin, one of many
        |
libgnoblin-std.so.1                   optional: clients, workspaces, layouts, bindings, animation, style
libgnoblin-services.so.1              optional, beside std: desktop services (battery, audio, privacy indicator, media players, notifications)
        |
libgnoblin-core.so.1                  required: Wayland server, backends, renderers, the tree, the plugin host
        |
gnoblin                               a thin launcher that links the core
```

A plugin that uses only the core never maps the std library, and one that reads no service never maps the services library. Std's
object model (windows, outputs, workspaces) is one for the whole session: every plugin that links std shares it, and it
outlives each of them.

## Codemap

### The launcher and the libraries

- `crates/gnoblin-bin` (package `gnoblin-bin`): the `gnoblin` executable. It parses the command line (`--plugin PATH` and `--watch`) and dispatches the roles
  (guardian, compositor, services, check). It links `libgnoblin-core.so.1` and does not contain the compositor.
- `crates/gnoblin-core-impl`: `libgnoblin-core.so.1`. It implements the C ABI, the in-process plugin link, the plugin host's thread and
  `gnoblin_main`, and owns the SONAME and the link flags.
- `crates/gnoblin-std-impl`: `libgnoblin-std.so.1`, the desktop object model above the core. It registers the stock
  providers (window manager, configuration observer, motion defaults) when a plugin first uses it, and keeps everything it holds
  for one generation in that generation's record (`generation/`), which ends it in one retire order.
- `crates/gnoblin-services-impl`: `libgnoblin-services.so.1`, the desktop services a plugin reads: the battery from UPower,
  audio from PipeWire's graph (`audio/`: a pure fold in `graph.rs`, the client thread in `pipewire.rs`), the privacy
  indicator from the session's `org.gnoblin.Privacy`, the media players from MPRIS (`media/`: the fold and the position
  clock in `mod.rs`, the client in `mpris.rs`) and the notifications from the services role's `org.gnoblin.Notifications1`
  (`notifications/`: the event log in `mod.rs`, the client in `client.rs`), served as the classes of `gnoblin.services`. It
  registers nothing with the core; each client runs on a thread of its own for the whole process (`backend.rs`, `dbus.rs`),
  and each generation is posted one turn per change. A call that changes something returns the core's `operation`, made and
  settled through the core's guest functions (`operation_begin`, `operation_finish`).
- `crates/gnoblin-core-abi`, `crates/gnoblin-std-abi`, `crates/gnoblin-services-abi`: the C ABI of each library: `repr(C)`
  types, error codes, the versioned function table, the export list and the `abi.lock` that CI checks. The services table has
  one function, `object_api`.
- `crates/gnoblin-plugin-host`: the plugin host: generation contexts and the registrations they own, the dispatch loop,
  the native module loader and its retire list, reload staging, the strike policy, the file watcher and the programs a
  plugin starts. `gnoblin-core-impl` runs it on one thread for every plugin of the session, each with a generation chain of
  its own, a callback budget of its own (`budget.rs`) and its rows for `gnoblinctl plugin list` (`native_plugin.rs`), and
  keeps the session's one table of exported functions (`plugin_exports.rs`).
- `crates/gnoblin-plugin-lookup`: where each plugin's file is. The `path` of its block, the user plugin directory, the XDG
  data directories and the core's library directory, and the error text when nothing or too much is found.
- `crates/gnoblin-kdl`: reads `config.kdl`, including the plugin set: the bundled plugins without a block first, then the blocks in
  the order written.

### The SDK

- `crates/gnoblin`: the Rust SDK a plugin depends on: `gnoblin-core` re-exported at its root, `gnoblin-std` as `gnoblin::std`
  (feature `std`), `gnoblin-services` as `gnoblin::services` (feature `services`) and `#[gnoblin::main]`. `crates/gnoblin-core`,
  `crates/gnoblin-std`, `crates/gnoblin-services`, `crates/gnoblin-macros` are its parts: safe wrappers that link the installed
  libraries through a stub and never contain a copy of them.
- `crates/gnoblin-object`, `crates/gnoblin-provider-wire`: the object protocol and the provider vtables.
- `crates/gnoblin-sdkgen`: generates the Rust binding, the API reference data and the ABI files from the schema catalog at
  build time. Nothing it writes is committed.
- `crates/gnoblin-schema`: the classes, properties, methods, signals and error codes of the tree, with the version that
  added each member. The ABI is addressed by these names.

### The compositor

- `crates/gnoblin-compositor`: the composition root and event loop; the only crate that knows every subsystem.
- `crates/gnoblin-wayland`: the compositor's side of each protocol (placing layer surfaces, sending configures,
  publishing window lists). It runs on Smithay.
- `crates/protocols/*`: one crate per Wayland protocol the server advertises: the global, request decoding and the
  protocol's own rules. `xtask/protocols.toml` lists them and `cargo xtask protocol-crates` writes their manifests.
- `crates/gnoblin-backend`, `crates/gnoblin-backend-drm`: display backends (nested, headless, DRM/KMS). A backend hands
  the host its renderer's answers in one value (`Backend::capabilities`).
- `crates/gnoblin-render*`: the scene graph and effects (`gnoblin-render`), the renderer-neutral frame
  (`gnoblin-render-frame`: the frame, what a layer's effects mean in pixels, the shared shaders, and what a renderer
  draws) and the GLES, Vulkan and software renderers, each stating what it draws on its device. All live inside the core
  library and are chosen at run time. `gnoblin-render` also holds the tree's rules with no I/O: the transaction
  validator, the revision rule, the schema's tree classes and the wire codec of ops, changes and effects, which the
  compositor's tree host and the test kit's fake compositor share.
- `crates/gnoblin-input`, `crates/gnoblin-input-eis`, `crates/gnoblin-output`, `crates/gnoblin-cursor`,
  `crates/gnoblin-capture`, `crates/gnoblin-pipewire-export`, `crates/gnoblin-xwayland`: input, outputs, cursors, screen
  capture and Xwayland.
- `crates/gnoblin-lock`, `crates/gnoblin-lock-auth`: the session lock state machine and its PAM check.
- `crates/gnoblin-wm-api`, `crates/gnoblin-std-wm`: the window-manager provider contract, and a window manager the tests register in place of a plugin (no session registers it).

### Around the compositor

- `crates/gnoblin-session`: the guardian: supervision, systemd and logind, environment and recovery.
- `crates/gnoblin-services-role`, `crates/gnoblin-service-*`: the services role: polkit, keyring, location, privacy,
  ScreenSaver, idle and notification agents on D-Bus. `gnoblin-service-notifications` owns `org.freedesktop.Notifications`
  (when a plugin serves, or `notifications.server` says so) and the private `org.gnoblin.Notifications1`; one loop keeps the
  open notifications and expires them, so a reload of a plugin loses none.
- `crates/xdg-desktop-portal-gnoblin`, `crates/gnoblin-portal-core`, `crates/gnoblin-dialog-api`: the portal backend, the
  dialog models and the seam to whatever draws the dialogs. The bundled `plugins/system-dialogs` draws them.
- `crates/compat/*`: adapters for GNOME, GTK, Qt and X11 interfaces that applications expect.
- `crates/gnoblinctl`, `crates/gnoblin-client`, `crates/gnoblin-proto`: the command-line client and the IPC it speaks.
- `extensions/gnoblin-xr`: the XR program, its own Cargo workspace, run out of process.

### Everything else

- `plugins/`: the bundled plugins, one crate each, installed under `<libdir>/gnoblin/plugins`.
- `examples/`: one directory per example plugin.
- `packaging/`: the files a distribution installs (session entry, PAM service, portal default) and the target list.
- `docs/`: the user documentation, published as the documentation site from `infra/site`.
- `contributing/`: guides for people who change Gnoblin: source development, testing, hardware verification, the SDK generator, ABI rules and install layout. They are not published.
- `xtask/`: the repository's checks and tools (`cargo xtask`): dependency rules, duplicate types, ABI checks, staging and
  install, docs parity.
- `tests/`: tests that span crates: the modular examples, parity recordings and wlcs.
- `scripts/`: CI and developer scripts.

## Invariants

These hold everywhere. Most are checked by `cargo xtask deps` or a test; breaking one is a design change, not a patch.

- **The arrow points down.** Std depends on the core; nothing in the core names a std crate. A plugin may use the core
  alone, and then std is never loaded. The services library sits beside std: it depends on the core only, names nothing of
  std, and nothing of the core or std names it (`services-beside-std`).
- **One copy of the core per process.** Plugins and std link `libgnoblin-core.so.1` dynamically;
  the SDK links a stub that records the SONAME, so no plugin carries the compositor.
- **The ABI only grows within a major.** Function tables are appended, never reordered or retyped; structs start with a
  `size` field; `abi.lock` fails CI on any other change. A plugin built for 1.0 runs on 1.x, and a plugin built for a newer
  minor degrades function by function on an older core.
- **No Rust type crosses the ABI.** Inputs are borrowed for the call, each side frees what it allocated, and a panic is
  caught at every boundary and returned as an error code.
- **The compositor thread runs plugin hooks; everything else stays on the plugin host thread.** A plugin's input filters,
  hit tests, per-frame hooks and protocol handlers (`hook_input`, `hook_hit_test`, `hook_frame`, `protocol_serve`) run
  synchronously on the compositor thread (`gnoblin-wayland`'s `plugin_hooks.rs`, `plugin_protocols.rs` and
  `plugin_frames.rs`); nothing can stop one that hangs or crashes, which hangs or crashes the compositor. Each call is timed
  and one over its budget (1 ms for input and hit tests, 2 ms for frames and protocols) is logged with the plugin's name. A
  hook's removal waits for its running call, so its generation's retirement removes it cleanly. Every other callback runs
  on the one plugin host thread, where a slow or hung plugin cannot stall a frame. A callback there that overruns its
  budget (2 s) counts a strike against its own plugin: three strikes within 30 s degrade it, and it is retired and
  restarted after 1 s, 2 s and then 4 s, or at the next config save, while a third degradation within 30 s marks it failed.
  The other plugins keep their own counts. A callback that never returns still stops every plugin, because they share the
  thread.
- **A retired generation cannot call back in.** After a reload the old generation's registrations are removed and its
  calls return `E_RETIRED`. A native module is never `dlclose`d; each reload loads a unique copy. One plugin's reload or failure never touches
  another plugin's generation chain.
- **Policy is std's, mechanism is the core's.** The test: can a complete tiling plugin be written without it? If yes, it
  belongs in std. The core draws no UI: a locked session with no lock screen shows the blank cover and takes no input, and
  the bundled `lock-screen` plugin draws the password entry.
- **No custom Wayland protocols in the compositor; plugins may declare their own.** The server's built-in protocols are
  standard ones, and Gnoblin's own surface is the tree over the plugin ABI and the IPC. A plugin may serve a protocol from
  its XML (`protocol_serve`): its global is advertised while the plugin's generation serves and removed when it retires,
  when the objects clients hold of it are ended (a destructor event without arguments, or else a protocol error for the
  client). Its events may make objects (`protocol_create`), and the compositor's own `wl_surface`, `xdg_toplevel`,
  `wl_output` and `wl_seat` cross its messages as tree nodes, so the plugin never holds a compositor resource.
- **Secrets stay secret.** Values the schema marks secret are copied into wiped buffers and never appear in logs, errors
  or traces.
- **Generated code is not committed.** Bindings, declarations and protocol manifests are rendered from their sources at
  build time or by `cargo xtask`.

## Cross-cutting concerns

- **Discovery and startup.** The plugin host reads `config.kdl` for the plugin set and finds each enabled plugin's file
  with the lookup crate. `gnoblin --plugin PATH` adds one file after them for a session. A plugin that does not load is
  `failed` or `missing` and the rest run; `isolate` and `command` plugins are not supported in this build and are reported
  failed. `config.kdl` is the only control: an edit applies live, `watch true` reloads a plugin when its file changes, and
  `gnoblinctl plugin list`, `plugin call` and `log --plugin` only read.
- **Plugin-to-plugin calls.** A plugin exports a function with `#[gnoblin::export("name")]` and `g.export(f)`. A shortcut in
  `config.kdl` takes `command` or `call "plugin::export"`, and `gnoblinctl plugin call` reaches the same table. The plugin
  earliest in load order holds a name.
- **Hot reload.** A reload stages a new generation, runs its `init`, then commits or abandons it. A failed reload keeps
  the running plugin. Compositor-owned state (clients, surfaces, outputs) never lived in a plugin and is untouched. Std's
  transition stage belongs to the generation (`animation/transaction.rs`): the two generations open during a reload never
  stage each other's writes, and one that retires while staging has its stage closed.
- **The tree's write rules.** One validator in `gnoblin-render` judges every transaction a plugin sends, in the compositor and
  in the test kit's fake compositor alike. It refuses the whole transaction when a node's `width` or `height` is not a whole,
  non-negative number of pixels (`bad-value`) or when it holds more than 4096 ops (`too-large`). The tree client splits a
  larger update into transactions of at most 4096 ops, and a View with a camera takes its `size` in metres and writes whole
  scene units. The same validator keeps the window node the compositor's: a plugin's `new window` or `new surface` is
  refused `not-owner`, as is its move or destruction of a window's toplevel surface node, and an `insert` that would put a
  window node in another window node's subtree, or a node that holds one under it, is refused `window-nested`
  (`crates/gnoblin-render/DESIGN.md`, section 3.2).
- **Window sizes are whole pixels.** A plugin works in doubles (`1000 / 3`), so the core rounds every `width` or `height`
  write to the nearest whole number, and a negative one to 0, where it builds the write of the tree
  (`TxBuilder::set_animated` in `gnoblin-tree-client`); no setter rounds for itself. A position is not
  rounded. `gnoblin-std` still rounds each edge of a layout rectangle (`floating::whole_pixels`), because rounding edges and
  not sizes keeps two windows that meet meeting.
- **Logging.** Every crate logs through `gnoblin-log`; `cargo xtask logging` rejects other logging.
- **Testing.** Unit tests sit beside the code. Real-session tests start the compositor headless (`crates/gnoblin-bin/tests`,
  the `modular` target runs every example). `CONTRIBUTING.md` lists the gates.
