# Architecture

This file is a map of the source tree: what each part does, where to find it, and the rules between the parts. It
describes things that rarely change. How a part works is in that crate's own documentation (`//!` at the top of its
`lib.rs` and modules); what the user sees is in `docs/`.

## The problem

Gnoblin is a Wayland compositor that does not decide what the desktop looks like. The shell does. A shell is a module
written in Rust, Python, JavaScript or TypeScript that the compositor loads into its own process, and it may use as much
or as little of Gnoblin's desktop library as it wants.

Three layers, the dependency arrow always pointing down; the services library sits beside std, on the core alone:

```text
myshell.so / shell.py / shell.ts      the user's shell
        |
libgnoblin-std.so.1                   optional: clients, workspaces, layouts, bindings, animation, style
libgnoblin-services.so.1              optional, beside std: desktop services (battery, audio, privacy indicator, media players, notifications)
        |
libgnoblin-core.so.1                  required: Wayland server, backends, renderers, the tree, the shell host
        |
gnoblin                               a thin launcher that links the core
```

A shell that uses only the core never maps the std library, and one that reads no service never maps the services library.

## Codemap

### The launcher and the libraries

- `crates/gnoblin-bin` (package `gnoblin-bin`): the `gnoblin` executable. It runs shell discovery and dispatches the roles
  (guardian, compositor, shell, services). It links `libgnoblin-core.so.1` and does not contain the compositor.
- `crates/gnoblin-core-impl`: `libgnoblin-core.so.1`. It implements the C ABI, the in-process shell link and
  `gnoblin_main`, and owns the SONAME and the link flags.
- `crates/gnoblin-std-impl`: `libgnoblin-std.so.1`, the desktop object model above the core. It registers the stock
  providers (window manager, portal dialogs, motion defaults) when a shell first uses it, and keeps everything it holds
  for one generation in that generation's record (`generation/`), which ends it in one retire order.
- `crates/gnoblin-services-impl`: `libgnoblin-services.so.1`, the desktop services a shell reads: the battery from UPower,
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
- `crates/gnoblin-shell-host`: the language-neutral shell host: generation contexts and the registrations they own, the
  dispatch loop, the native module loader and its retire list, reload staging and strikes.
- `crates/gnoblin-shell-discovery`: which shell to run. The seven tiers, installed shell entries, `--list-shells` and
  the error text when nothing or too much is found.

### The SDKs and language runtimes

- `crates/gnoblin`: the Rust SDK a shell depends on: `gnoblin-core` re-exported at its root, `gnoblin-std` as `gnoblin::std`
  (feature `std`), `gnoblin-services` as `gnoblin::services` (feature `services`) and `#[gnoblin::main]`. `crates/gnoblin-core`,
  `crates/gnoblin-std`, `crates/gnoblin-services`, `crates/gnoblin-macros` are its parts: safe wrappers that link the installed
  libraries through a stub and never contain a copy of them.
- `crates/gnoblin-runtime-js`, `crates/gnoblin-runtime-python`: `libgnoblin-runtime-js.so` and
  `libgnoblin-runtime-python.so`. Each is a native module on the same ABI that runs script shells.
- `crates/gnoblin-js`: the QuickJS engine behind the JavaScript runtime: TypeScript stripping (oxc), the module loader,
  the bytecode cache, budgets, the console and hot reload of a generation.
- `crates/gnoblin-object`, `crates/gnoblin-std-dyn`, `crates/gnoblin-provider-wire`: the object protocol, the dynamic
  call layer over the std table (and the opening of the services library for the script runtimes), and the provider
  vtables, each written once for every language.
- `crates/gnoblin-sdkgen`: generates every language binding and its editor files from the schema catalog at build time.
  Nothing it writes is committed.
- `crates/gnoblin-schema`: the classes, properties, methods, signals and error codes of the tree, with the version that
  added each member. The ABI is addressed by these names.
- `data/js`: the hand-written TypeScript library (`gnoblin-core/`, imported as `gnoblin`, and `gnoblin-std/`, imported as `gnoblin/std`) installed as `share/gnoblin/js`; `gnoblin-services/` holds only the entry of `gnoblin/services`, whose modules are generated.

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
- `crates/gnoblin-wm-api`, `crates/gnoblin-std-wm`: the window-manager provider contract and the stock window manager.

### Around the compositor

- `crates/gnoblin-session`: the guardian: supervision, systemd and logind, environment and recovery.
- `crates/gnoblin-services-role`, `crates/gnoblin-service-*`: the services role: polkit, keyring, location, privacy,
  ScreenSaver, idle and notification agents on D-Bus. `gnoblin-service-notifications` owns `org.freedesktop.Notifications`
  (when a shell serves, or `notifications.server` says so) and the private `org.gnoblin.Notifications1`; one loop keeps the
  open notifications and expires them, so a reload of the shell loses none.
- `crates/xdg-desktop-portal-gnoblin`, `crates/gnoblin-portal*`, `crates/gnoblin-std-portal`: the portal backend and
  its dialogs.
- `crates/compat/*`: adapters for GNOME, GTK, Qt and X11 interfaces that applications expect.
- `crates/gnoblinctl`, `crates/gnoblin-client`, `crates/gnoblin-proto`: the command-line client and the IPC it speaks.
- `extensions/gnoblin-xr`: the XR program, its own Cargo workspace, run out of process.

### Everything else

- `examples/`: one directory per example shell; an example in several languages keeps them side by side.
- `packaging/`: the files a distribution installs (session entry, PAM service, portal default) and the target list.
- `docs/`: the user documentation, published as the documentation site from `infra/site`.
- `contributing/`: guides for people who change Gnoblin: source development, testing, hardware verification, the SDK generator, ABI rules and install layout. They are not published.
- `xtask/`: the repository's checks and tools (`cargo xtask`): dependency rules, duplicate types, ABI checks, staging and
  install, docs parity.
- `tests/`: tests that span crates: the modular examples, parity recordings, wlcs and the script tests.
- `scripts/`: CI and developer scripts.

## Invariants

These hold everywhere. Most are checked by `cargo xtask deps` or a test; breaking one is a design change, not a patch.

- **The arrow points down.** Std depends on the core; nothing in the core names a std crate. A shell may use the core
  alone, and then std is never loaded. The services library sits beside std: it depends on the core only, names nothing of
  std, and nothing of the core or std names it (`services-beside-std`).
- **One copy of the core per process.** Shells, std and the language runtimes link `libgnoblin-core.so.1` dynamically;
  the SDK links a stub that records the SONAME, so no shell carries the compositor.
- **The ABI only grows within a major.** Function tables are appended, never reordered or retyped; structs start with a
  `size` field; `abi.lock` fails CI on any other change. A shell built for 1.0 runs on 1.x, and a shell built for a newer
  minor degrades function by function on an older core.
- **No Rust type crosses the ABI.** Inputs are borrowed for the call, each side frees what it allocated, and a panic is
  caught at every boundary and returned as an error code.
- **The compositor thread never runs shell code.** Shell callbacks run on the shell thread; a slow or hung shell cannot
  stall a frame.
- **A retired generation cannot call back in.** After a reload the old generation's registrations are removed and its
  calls return `E_RETIRED`. A native module is never `dlclose`d; each reload loads a unique copy.
- **Policy is std's, mechanism is the core's.** The test: can a complete tiling shell be written without it? If yes, it
  belongs in std. The lock card is the exception: it stays in the core so a locked session with no shell still unlocks.
- **No custom Wayland protocols.** The server speaks standard protocols only; Gnoblin's own surface is the tree over the
  shell ABI and the IPC.
- **Secrets stay secret.** Values the schema marks secret are copied into wiped buffers and never appear in logs, errors
  or traces.
- **Generated code is not committed.** Bindings, declarations and protocol manifests are rendered from their sources at
  build time or by `cargo xtask`.

## Cross-cutting concerns

- **Discovery and startup.** `gnoblin`, `gnoblin ./shell.so` and `gnoblin --shell NAME` all reach the same loader; only the
  tier that answered differs. The loader picks native or a language runtime by file content, then extension.
- **Hot reload.** Every language uses one protocol: stage a new generation, run its `init`, commit or abandon. A failed
  reload keeps the running shell. Compositor-owned state (clients, surfaces, outputs) never lived in the shell and is
  untouched. Std's transition stage belongs to the generation (`animation/transaction.rs`): the two generations open
  during a reload never stage each other's writes, and one that retires while staging has its stage closed.
- **The tree's write rules.** One validator in `gnoblin-render` judges every transaction a shell sends, in the compositor and
  in the test kit's fake compositor alike. It refuses the whole transaction when a node's `width` or `height` is not a whole,
  non-negative number of pixels (`bad-value`) or when it holds more than 4096 ops (`too-large`). The tree client splits a
  larger update into transactions of at most 4096 ops, and a View with a camera takes its `size` in metres and writes whole
  scene units. The same validator keeps the window node the compositor's: a shell's `new window` or `new surface` is
  refused `not-owner`, as is its move or destruction of a window's toplevel surface node, and an `insert` that would put a
  window node in another window node's subtree, or a node that holds one under it, is refused `window-nested`
  (`crates/gnoblin-render/DESIGN.md`, section 3.2).
- **Window sizes are whole pixels.** A shell works in doubles (`1000 / 3`), so the core rounds every `width` or `height`
  write to the nearest whole number, and a negative one to 0, where it builds the write of the tree
  (`TxBuilder::set_animated` in `gnoblin-tree-client`); no language and no setter rounds for itself. A position is not
  rounded. `gnoblin-std` still rounds each edge of a layout rectangle (`floating::whole_pixels`), because rounding edges and
  not sizes keeps two windows that meet meeting.
- **Logging.** Every crate logs through `gnoblin-log`; `cargo xtask logging` rejects other logging.
- **Testing.** Unit tests sit beside the code. Real-session tests start the compositor headless (`crates/gnoblin-bin/tests`,
  the `modular` target runs every example). `CONTRIBUTING.md` lists the gates.
