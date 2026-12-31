# Architecture

This file is the map of the source tree: what each part does, where a change goes, and the rules between the parts. It
describes things that rarely change. How a part works is in that crate's own documentation (`//!` at the top of its
`lib.rs`, and a `DESIGN.md` beside some crates); what the user sees is in `docs/`. The product rules every change keeps
are in [AGENTS.md](AGENTS.md#hard-product-rules), and [CONTRIBUTING.md](CONTRIBUTING.md) says how to build and test.

## The problem

Gnoblin is a Wayland compositor that does not decide what the desktop looks like. Plugins do. A plugin is a native
module written in Rust that the compositor loads into its own process, and it may use as much or as little of Gnoblin's
desktop library as it wants. Many plugins run at once on one plugin host, each enabled by its own block of
`config.kdl`. The desktop a user sees is the bundled plugins (`gnoblin_kdl::BUNDLED` lists them in load order), each on
by default and off with `NAME false`, plus any plugin the user adds.

Three libraries, the dependency arrow always pointing down. The services library sits beside std, on the core alone:

```text
myplugin.so                 a plugin, one of many
        |
libgnoblin-std.so.1         optional: clients, workspaces, layouts, bindings, animation, style
libgnoblin-services.so.1    optional, beside std: battery, audio, privacy indicator, media players, notifications
        |
libgnoblin-core.so.1        required: Wayland server, backends, renderers, the tree, the plugin host
        |
gnoblin                     a thin launcher that links the core
```

A plugin that uses only the core never maps the std library, and one that reads no service never maps the services
library. Std's object model (windows, outputs, workspaces) is one for the whole session: every plugin that links std
shares it, and it outlives each of them.

## The tree at a glance

```text
crates/      every library and program of the session, one Cargo crate each
plugins/     the bundled plugins, the default desktop
examples/    small example plugins, also run as tests
docs/        the user and plugin-author documentation, published at gnoblin.org
xtask/       repository checks and tools: cargo xtask
tests/       fixtures and scripts that span crates: golden plugins, wlcs expectations, X11 end-to-end
scripts/     CI, conformance, lint and issue-sync scripts (scripts/README.md)
packaging/   the system files an install adds: session entry, PAM service, portal routing
infra/       the website, the package repository index and their Terraform (infra/README.md)
.github/     the CI workflows
.beads/      the shared configuration of the Beads issue queue
```

The root files: `justfile` (every recipe CI runs), `Cargo.toml` (the workspace), `rust-toolchain.toml` (the pinned
compiler), `deny.toml` (dependency policy) and `.pre-commit-config.yaml` (the lint and format tools).

## Where a change goes

| You want to change                                    | Start in                                                                 |
| ----------------------------------------------------- | ------------------------------------------------------------------------ |
| What the default desktop does or draws                | `plugins/<name>`                                                         |
| A configuration key, its default or its validation    | `crates/gnoblin-config/schema/config.toml`, then the crate that reads it |
| How `config.kdl` is parsed, included or merged        | `crates/gnoblin-kdl`                                                     |
| A class, property, method or signal plugins use       | the schema of `crates/gnoblin-{core,std,services}-abi`, then its `-impl` |
| The Rust API a plugin author writes against           | `crates/gnoblin` (`src/stdlib`, `src/services`, `src/__private`)         |
| How plugins load, reload, fail or call each other     | `crates/gnoblin-plugin-host`, `crates/gnoblin-core-impl`                 |
| A Wayland protocol                                    | `crates/protocols/<protocol>` and `crates/gnoblin-wayland`               |
| Drawing, effects or a renderer                        | `crates/gnoblin-render*`                                                 |
| Monitors, input devices, cursors                      | `crates/gnoblin-output`, `crates/gnoblin-input`, `crates/gnoblin-cursor` |
| The nested, headless or DRM backend                   | `crates/gnoblin-backend`, `crates/gnoblin-backend-drm`                   |
| Login, supervision, environment, autostart            | `crates/gnoblin-session`                                                 |
| A D-Bus service (polkit, keyring, notifications, ...) | `crates/gnoblin-service-*`, wired in `crates/gnoblin-services-role`      |
| Screenshots, screen casts, remote input consent       | `crates/xdg-desktop-portal-gnoblin`, `crates/gnoblin-capture`            |
| `gnoblinctl` or the IPC it speaks                     | `crates/gnoblinctl`, `crates/gnoblin-proto`, `crates/gnoblin-client`     |
| What an install puts where                            | `xtask/src/dist.rs`, `packaging/`                                        |
| A user-facing page                                    | `docs/`; the site itself is `infra/site`                                 |

## Codemap

### The launcher and the libraries

- `crates/gnoblin-bin` (package `gnoblin-bin`): the `gnoblin` executable. Its command line is `gnoblin [--config FILE]`.
  It dispatches the roles (guardian, compositor, services, check), which the guardian passes to its children with a
  hidden `--role`. It links `libgnoblin-core.so.1` and does not contain the compositor.
- `crates/gnoblin-core-impl`: `libgnoblin-core.so.1`. It implements the C ABI, the in-process plugin link, the plugin
  host's thread and `gnoblin_main`, and owns the SONAME and the link flags. It keeps each plugin's callback budget
  (`budget.rs`), its rows for `gnoblinctl plugin list` (`native_plugin.rs`) and the session's one table of exported
  functions (`plugin_exports.rs`).
- `crates/gnoblin-std-impl`: `libgnoblin-std.so.1`, the desktop object model above the core. It registers std's
  providers (the configuration observer and the motion defaults) when a plugin first uses it, and keeps everything it
  holds for one generation in that generation's record (`generation/`), which ends it in one retire order.
- `crates/gnoblin-services-impl`: `libgnoblin-services.so.1`, the desktop services a plugin reads, served as the classes
  of `gnoblin.services`:
    - the battery, from UPower;
    - audio, from PipeWire's graph (`audio/`: a pure fold in `graph.rs`, the client thread in `pipewire.rs`);
    - the privacy indicator, from the session's `org.gnoblin.Privacy`;
    - the media players, from MPRIS (`media/`: the fold and the position clock in `mod.rs`, the client in `mpris.rs`);
    - the notifications, from the services role's `org.gnoblin.Notifications1` (`notifications/`).

    It registers nothing with the core. Each client runs on a thread of its own for the whole process (`backend.rs`,
    `dbus.rs`), and each generation is posted one turn per change. A call that changes something returns the core's
    `operation`.

- `crates/gnoblin-core-abi`, `crates/gnoblin-std-abi`, `crates/gnoblin-services-abi`: the C ABI of each library:
  `repr(C)` types, error codes, the versioned function table, the export list, the schema of its classes and the
  `abi.lock` that CI checks.
- `crates/gnoblin-plugin-host`: generation contexts and the registrations they own, the dispatch loop, the native module
  loader and its retire list, reload staging, the strike policy, the file watcher and the programs a plugin starts.
  `gnoblin-core-impl` runs it on one thread for every plugin of the session, each with a generation chain of its own.
- `crates/gnoblin-plugin-lookup`: where each plugin's file is: the `path` of its block, the user plugin directory, the
  XDG data directories and the core's library directory, and the error text when nothing or too much is found.
- `crates/gnoblin-kdl`: reads `config.kdl`, including the plugin set: the bundled plugins without a block first, then
  the blocks in the order written. `crates/gnoblin-config` validates the document against
  `schema/config.toml` (code generated by `gnoblin-config-codegen`), merges it and keeps the last good one.

### The SDK

- `crates/gnoblin`: the Rust SDK a plugin depends on, one of the two crates published to crates.io: the core API at its root,
  `gnoblin::stdlib` (feature `stdlib`), `gnoblin::services` (feature `services`) and, under the hidden `__private`, the ABI
  declarations, the client of the object protocol and the program bridge. Its build script links the installed libraries
  through a stub and the crate never contains a copy of them. `crates/gnoblin-macros` (`#[gnoblin::main]`) is the other
  published crate. `crates/gnoblin-core`, `crates/gnoblin-{core,std,services}-abi`, `crates/gnoblin-object` and
  `crates/gnoblin-bridge-client` are unpublished workspace crates that compile the same files for the libraries and
  tools, which must never depend on `gnoblin`.
- `crates/gnoblin-object` (its server half), `crates/gnoblin-provider-wire`: the object protocol and the provider vtables.
- `crates/gnoblin-sdkgen`: generates the Rust binding, the API reference data and the ABI files from the schema catalog.
  The part of `gnoblin` is rendered once and committed (`cargo xtask sdk-render`); the rest is rendered by the build that
  needs it (`crates/gnoblin-sdkgen/DESIGN.md`).
- `crates/gnoblin-schema`: the classes, properties, methods, signals and error codes of the tree, with the version that
  added each member. The ABI is addressed by these names.
- `crates/gnoblin-tree-client`: the client side of the tree: the mirror of the object graph, its transaction builder and
  the link.

### The compositor

- `crates/gnoblin-compositor`: the composition root and event loop; the only crate that knows every subsystem.
- `crates/gnoblin-wayland`: the compositor's side of each protocol (placing layer surfaces, sending configures,
  publishing window lists). It runs on Smithay. `protocols/` in this crate holds the XML of Gnoblin's one own protocol,
  `gnoblin_view_source_v1`, which reads a View's pixels.
- `crates/protocols/*`: one crate per Wayland protocol the server advertises: the global, request decoding and the
  protocol's own rules. `xtask/protocols.toml` lists them and `cargo xtask protocol-crates` writes their manifests.
  `protocols/testkit` (`gnoblin-wayland-testkit`) is the real-client harness their tests share.
- `crates/gnoblin-backend`, `crates/gnoblin-backend-drm`: display backends (nested, headless, DRM/KMS). A backend hands
  the host its renderer's answers in one value (`Backend::capabilities`).
- `crates/gnoblin-render*`: the scene graph and effects (`gnoblin-render`), the renderer-neutral frame
  (`gnoblin-render-frame`: the frame, what a layer's effects mean in pixels, the shared shaders) and the GLES, Vulkan
  and software renderers. `gnoblin-blur` compiles the one blur program, the file `crates/gnoblin/src/blur.rs`, which
  a plugin's `gnoblin::blur` compiles too, so every blur runs the same passes. All of them live inside the core library
  and the host chooses at run time. `gnoblin-render` also holds the
  tree's rules with no I/O: the transaction validator, the revision rule, the schema's tree classes and the wire codec,
  which the compositor and the test kit's fake compositor share.
- `crates/gnoblin-input`, `crates/gnoblin-input-eis`, `crates/gnoblin-output`, `crates/gnoblin-cursor`,
  `crates/gnoblin-capture`, `crates/gnoblin-pipewire-export`, `crates/gnoblin-xwayland`: input, outputs, cursors, screen
  capture and Xwayland.
- `crates/gnoblin-lock`, `crates/gnoblin-lock-auth`: the session lock state machine and its PAM check.
- `crates/gnoblin-wm-api`, `crates/gnoblin-std-wm`: the window-manager provider contract with `NullWm`, and a window
  manager the tests register in place of a plugin (no session registers it).
- `crates/gnoblin-model`, `crates/gnoblin-types`, `crates/gnoblin-animation`, `crates/gnoblin-authority`,
  `crates/gnoblin-a11y`: the live object graph, shared primitives, easing and tweens, activation and grant rules, and
  the accessibility state machines.

### Around the compositor

- `crates/gnoblin-session`: the guardian: supervision, systemd and logind, environment, autostart and recovery.
- `crates/gnoblin-services-role`, `crates/gnoblin-service-*`: the services role: polkit, keyring, location, privacy,
  ScreenSaver, idle and notification agents on D-Bus. `gnoblin-service-notifications` owns
  `org.freedesktop.Notifications` (when a plugin serves, or `notifications.server` says so) and the private
  `org.gnoblin.Notifications1`; one loop keeps the open notifications, so a reload of a plugin loses none.
- `crates/gnoblin-keyring-*`, `crates/pam-gnoblin-keyring`, `crates/gnoblin-polkit-auth`, `crates/gnoblin-secret`: the
  keyring's store, the PAM module that unlocks it at login, the polkit conversation and the type that keeps secrets out
  of logs.
- `crates/xdg-desktop-portal-gnoblin`, `crates/gnoblin-portal-core`, `crates/gnoblin-dialog-api`: the portal backend,
  the dialog models and the seam to whatever draws the dialogs. The bundled `plugins/system-dialogs` draws them.
- `crates/compat/*`: adapters for GTK, Qt, X11 and the D-Bus interfaces that applications expect.
- `crates/gnoblinctl`, `crates/gnoblin-client`, `crates/gnoblin-proto`, `crates/gnoblin-cli-style`: the command-line
  client, the IPC it speaks and the look of its output.
- `crates/gnoblin-devkit`: a developer viewer that shows a headless session's outputs in windows, with a menu of session
  actions. It is a Cargo workspace of its own, so its windowing stack does not reach the session's crates.
- `crates/gnoblin-log`: the logging facade every crate uses.
- `crates/gnoblin-testkit`, `crates/gnoblin-service-testkit`, `crates/gnoblin-wlcs`: an in-process fixture with test
  clients, a private D-Bus bus per test, and the library Canonical's Wayland Conformance Suite loads.

### Everything else

- `plugins/`: the bundled plugins, one crate each, installed under `<libdir>/gnoblin/plugins`.
- `examples/`: example plugins; `just modular` runs them in real sessions.
- `xtask/`: `cargo xtask`: dependency rules, the no-UI and logging checks, ABI checks, staging and install, docs
  examples.
- `tests/`: the golden plugins of `tests/modular`, the wlcs expectations, `x11-clients-e2e.sh`, and the script tests.

## Invariants

These hold everywhere. Most are checked by `cargo xtask deps`, `cargo xtask no-ui` or a test; breaking one is a design
change, not a patch.

- **The arrow points down.** Std depends on the core; nothing in the core names a std crate. A plugin may use the core
  alone, and then std is never loaded. The services library depends on the core only, names nothing of std, and nothing
  of the core or std names it (`services-beside-std` in `xtask/src/deps.rs`).
- **One copy of the core per process.** Plugins and std link `libgnoblin-core.so.1` dynamically; the SDK links a stub
  that records the SONAME, so no plugin carries the compositor.
- **The ABI only grows within a major.** Function tables are appended, never reordered or retyped; structs start with a
  `size` field; `abi.lock` fails CI on any other change. A plugin built for 1.0 runs on 1.x, and a plugin built for a
  newer minor degrades function by function on an older core.
- **No Rust type crosses the ABI.** Inputs are borrowed for the call, each side frees what it allocated, and a panic is
  caught at every boundary and returned as an error code.
- **The compositor thread runs plugin hooks; everything else stays on the plugin host thread.** A plugin's input
  filters, hit tests, per-frame hooks and protocol handlers (`hook_input`, `hook_hit_test`, `hook_frame`,
  `protocol_serve`) run synchronously on the compositor thread (`gnoblin-wayland`'s `plugin_hooks.rs`,
  `plugin_protocols.rs` and `plugin_frames.rs`); nothing can stop one that hangs or crashes, which hangs or crashes the
  compositor. Each call is timed and one over its budget (1 ms for input and hit tests, 2 ms for frames and protocols) is
  logged with the plugin's name. A hook's removal waits for its running call, so its generation's retirement removes it
  cleanly. A frame hook may set a node's `mesh` for the frame about to be composed (`gnoblin-backend`'s
  `frame_values`): a value of the compositor's, checked as a transaction's `set`, never published to the tree, and gone
  in the first frame its hook does not set it. Every other callback runs on the one plugin host thread, where a slow or hung plugin cannot stall a frame. A
  callback there that overruns its budget (2 s) counts a strike against its own plugin: three strikes within 30 s degrade
  it, and it is retired and restarted after 1 s, 2 s and then 4 s, or at the next config save, while a third degradation
  within 30 s marks it failed. The other plugins wait for a slow callback, and the compositor only queues what it has
  for them: it lets go of the host (releases the tree and reaps the plugins' nodes) once that has waited 30 s, and the
  host starts every plugin again when the call returns. A callback that never returns stops every plugin for good,
  because they share the thread.
- **A retired generation cannot call back in.** After a reload the old generation's registrations are removed and its
  calls return `E_RETIRED`. Each reload loads a unique copy. The loader `dlclose`s a retired generation's library when its
  module is gone, the generation holds no registration or post, and no other thread has a frame in it
  (`native::quiesce` in `gnoblin-plugin-host` reads each thread's stack). A thread of the plugin that still runs keeps the
  library mapped, and the loader looks again. glibc keeps a library for the thread-local destructor of a live thread, for
  the life of the process. The retire list counts both and refuses a load at 32. One plugin's reload or failure never
  touches another plugin's generation chain.
- **Policy is std's or a plugin's, mechanism is the core's.** The test: can a complete tiling plugin be written without
  it? If yes, it belongs in std or a plugin. The core draws no UI: a locked session with no lock screen shows the blank
  cover and takes no input, and the bundled `lock-screen` plugin draws the password entry.
- **Applications see standard protocols, and the protocols plugins declare.** Gnoblin serves standard Wayland protocols.
  Its own surface is the tree over the plugin ABI and the IPC. The one Gnoblin-owned protocol, `gnoblin_view_source_v1`,
  is advertised only to the guardian's view role, never to applications. A plugin may serve a protocol from its
  XML (`protocol_serve`): its global is advertised while the plugin's generation serves and removed when it retires,
  when the objects clients hold of it are ended (a destructor event without arguments, or else a protocol error for the
  client). Its events may make objects (`protocol_create`), and the compositor's own `wl_surface`, `xdg_toplevel`,
  `wl_output` and `wl_seat` cross its messages as tree nodes, so the plugin never holds a compositor resource.
- **Secrets stay secret.** Values the schema marks secret are copied into wiped buffers and never appear in logs,
  errors or traces.
- **Generated code is not committed.** Bindings, declarations and protocol manifests are rendered from their sources
  at build time or by `cargo xtask`.

## Cross-cutting concerns

- **Discovery and startup.** The plugin host reads `config.kdl` for the plugin set and finds each enabled plugin's
  file with the lookup crate. A plugin that does not load is `failed` or `missing` and the rest run. Every plugin runs
  in the compositor process. `config.kdl` is the only control: an edit applies live, every enabled plugin's file is
  watched and a changed file reloads that plugin, and `gnoblinctl plugin list`, `plugin call` and `log --plugin` only read
  or call.
- **Providers.** A provider is a slot the compositor drives through a vtable (`gnoblin-core-abi`), registered with
  `provider_register`: the window manager, the dialog UI and the configuration observer. `gnoblin-provider-wire` knows
  both ends of each vtable. Std registers the configuration observer and motion defaults. Plugins register the rest:
  `window-state` starts std's focus policy and `system-dialogs` draws the portal, keyring and polkit dialogs. With no
  window manager, `NullWm` places windows at the origin and focuses none; with no dialog provider, a portal request is
  refused `no-ui`. `just core-only` proves the core holds no provider.
- **The services library.** `libgnoblin-services.so.1` registers no provider. The plugin host opens it beside the core
  for a plugin that links it, and `cargo xtask deps` fails any edge from the core or std to it.
- **Plugin-to-plugin calls.** A plugin exports a function with `#[gnoblin::export("name")]` and `g.export(f)`. A
  shortcut in `config.kdl` takes `command` or `call "plugin::export"`, and `gnoblinctl plugin call` reaches the same
  table. The plugin earliest in load order holds a name.
- **Hot reload.** A reload stages a new generation, runs its `init`, then commits or abandons it. A failed reload keeps
  the running plugin. Compositor-owned state (clients, surfaces, outputs) never lived in a plugin and is untouched.
  Std's transition stage belongs to the generation (`animation/transaction.rs`), so the two generations open during a
  reload never stage each other's writes.
- **The tree's write rules.** One validator in `gnoblin-render` judges every transaction a plugin sends, in the
  compositor and in the test kit's fake compositor alike (`crates/gnoblin-render/DESIGN.md`). It refuses the whole
  transaction when a node's `width` or `height` is not a whole, non-negative number of pixels (`bad-value`) or when it
  holds more than 4096 ops (`too-large`). The window node stays the compositor's: a plugin's `new window` or
  `new surface` is refused `not-owner`, as is its move or destruction of a window's toplevel surface node, and nesting
  one window node in another is refused `window-nested`.
- **Window sizes are whole pixels.** A plugin works in doubles (`1000 / 3`), so the tree client rounds every `width` or
  `height` write to the nearest whole number, and a negative one to 0 (`TxBuilder::set_animated` in
  `gnoblin-tree-client`); no setter rounds for itself. Std rounds each edge of a layout rectangle
  (`floating::whole_pixels`), so two windows that meet keep meeting.
- **Logging.** Every crate logs through `gnoblin-log`; `cargo xtask logging` rejects other logging.
- **Testing.** Unit tests sit beside the code. Real-session tests start the compositor headless
  (`crates/gnoblin-bin/tests`; `just modular` runs every example). [CONTRIBUTING.md](CONTRIBUTING.md#test) lists the
  recipes.
