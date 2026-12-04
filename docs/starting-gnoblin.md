# Start Gnoblin

`gnoblin` starts the session: the compositor and the desktop. At the login screen, choose **Gnoblin** in the session menu.
From a terminal, run:

```sh
gnoblin                          # the built-in desktop, or the shell module Gnoblin finds
gnoblin ./libmyshell.so          # this shell module
gnoblin --shell tiler            # the installed shell module called tiler
gnoblin --list-shells            # every shell module Gnoblin can see, and the one that would run
```

With no shell module named anywhere, Gnoblin runs its [built-in desktop](#the-built-in-desktop). You set it up in
[config.kdl](/guides/configuration-files). A shell module is a native library (`.so`) that replaces the built-in desktop
whole; see [Run your own shell module](#run-your-own-shell-module).

## The built-in desktop

The built-in desktop is what a fresh install runs:

- **Workspaces.** The workspaces `config.kdl` declares, in order, or `1` to `4` when it declares none. They are read when the
  session starts. See [Workspaces](/guides/workspaces).
- **Workspace keys.** `Super+1` to `Super+9` show the workspace at that position on the monitor under the pointer, with a
  slide of a quarter of a second. A key with no workspace does nothing.
- **Workspaces on several monitors.** A workspace that another monitor shows stays there, and the keyboard moves to that
  monitor. Nothing swaps.
- **Hidden windows.** Switching workspace hides the other workspace's windows completely.
- **New windows.** Each new window opens a step below and to the right of the one before it, so none covers another
  exactly.
- **Moving and resizing.** `Super` and a left drag moves a window. `Super` and a right drag resizes it from the nearest
  corner. Every window also resizes from its edges and corners, which show the resize cursor.
- **Touchpad.** A three-finger swipe slides between workspaces.
- **Titlebars.** Every window gets a titlebar. Its minimise, maximise and close buttons light up under the pointer, and a
  double click maximises or restores the window. A right click opens the [window menu](/guides/window-menu), which has
  Always on top.
- **Minimised windows.** A minimised window is hidden completely. `Super+Shift+H` brings back the window minimised last, with
  the keyboard focus.
- **Window requests.** A window that asks to be maximised, minimised, made fullscreen, closed, moved or resized gets it.
- **Unresponsive windows.** A window that stops answering gets an alert with Wait and Force quit.
- **Media keys.** The volume, microphone and media keys run `wpctl` and `playerctl`.
- **Launcher.** `Super+space` opens a launcher entry that starts what you type. Closing it gives the keyboard back to the
  window that had it.
- **Focus.** The keyboard focus follows a click, the pointer or a new window, as the `window-management` settings say.

It has no wallpaper and no bar. Start the programs you want for those with [Autostart](/guides/autostart), and add
key bindings with [Shortcuts](/guides/shortcuts).

## The command line

```text
gnoblin [--shell NAME] [--watch] [--isolate] [--list-shells] [PATH]
```

- `PATH` is a shell module, always written as a path: `./myshell.so`. It may also be a directory that holds a `shell.so`, or
  a launcher file (`tiler.toml`, see [Installed shell modules](#installed-shell-modules)).
- `--shell NAME` is always a name: an installed shell module. A path and a name together are a usage error (exit 2).
- `--watch` reloads the shell module when its file changes. With no `PATH` it watches the module Gnoblin finds.
- `--isolate` runs the shell module in a process of its own. See [Isolate the shell module](#isolate-the-shell-module).
- `--list-shells` prints the table under [See what Gnoblin sees](#see-what-gnoblin-sees) and exits 0. It cannot be
  combined with `--watch` or `--isolate`.

A word with no `/` that is not a file is an error that asks whether you meant `--shell`:

```text
gnoblin: tiler: no such file (from the command line).
Did you mean --shell tiler?    (a path needs a `/`, as in ./tiler)
```

## Run in a window or on hardware

Gnoblin takes its screens and input from a backend, chosen once at start. Set `GNOBLIN_BACKEND` to one of these values; it wins
over the `compositor.backend` setting.

| Value      | What it does                                                                   | Use it for                                 |
| ---------- | ------------------------------------------------------------------------------ | ------------------------------------------ |
| `auto`     | Picks one of the three below (the default)                                     | Everything                                 |
| `nested`   | A window of another Wayland compositor, one window for each output             | Trying Gnoblin on the desktop you have now |
| `drm`      | Your GPU and monitors, with libinput for keyboard, mouse and touch             | Running Gnoblin as your desktop            |
| `headless` | Virtual outputs with no window and no hardware; what it draws can be read back | Servers, containers and tests              |

`auto` takes the first that holds:

1. A Wayland compositor is serving the display (the socket `WAYLAND_DISPLAY` names exists): `nested`. Starting `gnoblin` from a
   terminal on a GNOME, Sway or KDE desktop gives a window.
2. A login session with a seat and a GPU (`XDG_SEAT` or `SEATD_SOCK` is set, and `/dev/dri/card*` exists): `drm`. This is
   what a display manager or a login on a virtual terminal starts.
3. Otherwise: `headless`.

An X11 desktop does not count, because a nested session is a Wayland client. `auto` never changes its mind after a start
fails, and any other value stops the start and names the accepted ones. The compositor logs its choice and the reason, and
`gnoblinctl session get ID backend` prints it.

### In a window

```sh
GNOBLIN_BACKEND=nested gnoblin
```

You can move, resize and fullscreen the window. Closing the last window logs the session out; closing one of several removes
that output. If the host is not reachable, the start stops and names the socket.

The `compositor.nested-*` settings choose the host socket, the number of windows, the starting size and the frame. They are
read at start, so a change needs a new session.

| Setting              | Accepted values                                                        | Default                    |
| -------------------- | ---------------------------------------------------------------------- | -------------------------- |
| `nested-display`     | A Wayland socket name, or an absolute path                             | The `WAYLAND_DISPLAY` used |
| `nested-outputs`     | `1` to `8` windows                                                     | `1`                        |
| `nested-width`       | `64` to `16384` pixels                                                 | `1024`                     |
| `nested-height`      | `64` to `16384` pixels                                                 | `768`                      |
| `nested-decorations` | `auto` (draw a frame when the host draws none), `off` (never draw one) | `auto`                     |

The session asks the host to draw each window's frame and follows the answer. A host that draws its own frame gets none from
Gnoblin. Otherwise Gnoblin draws a small one with a title, minimise, maximise and close buttons, and a border to resize from.
Sway answers server-side; GNOME offers no `xdg-decoration`, so Gnoblin draws its own there.

```kdl
// ~/.config/gnoblin/config.kdl
compositor {
    // Two host windows, each 1280 by 800 at start.
    nested-outputs 2
    nested-width 1280
    nested-height 800
    // Never draw a frame of our own around a nested window.
    nested-decorations "off"
}
```

A nested session shares the host's input, size, scale and clipboard, and nothing more:

- **Input and shortcuts.** Pointer, keyboard, touch and tablets arrive as the session's devices. While the window has the
  keyboard, the host is asked to leave its shortcuts (such as the Super key) to the session. A client's pointer lock is passed
  to the host.
- **Input settings.** The `input` section of your configuration is not applied: the devices are the host's, and the host
  applies its own pointer and touchpad settings.
- **Keyboard layout.** The session types with the host's keyboard layout and follows it when you switch layouts on the
  host. `input-sources` does not apply.
- **Gamma and output power** are refused: they belong to the host's monitor.
- **Portals.** Apps in the session use the host's portals (file pickers, screenshots, appearance) unless you start the
  session with a D-Bus bus of its own, such as `dbus-run-session -- gnoblin`. A nested session never changes the host's
  bus.
- **Clipboard and primary selection** are shared both ways only while the window has the host's keyboard. A copy made
  elsewhere never reaches the host. Nothing crosses while the session is locked.
  - Only `text/plain`, `UTF8_STRING`, `STRING`, `TEXT`, `text/html`, `image/png` and `image/jpeg` cross, at most 16 MiB a paste.
  - File lists and application types stay where they were made.
  - A copy marked secret by a password manager (`x-kde-passwordManagerHint`) is not shared at all.
  - Any program in the focused window can read what crosses, so do not copy what you would not paste there.

### On hardware

```sh
GNOBLIN_BACKEND=drm gnoblin
```

The hardware backend needs a seat, a GPU, permission to open the GPU node and a renderer the GPU supports. When one is
missing, the start stops with the failed step:

| What you see                                       | What to do                                                                                   |
| -------------------------------------------------- | -------------------------------------------------------------------------------------------- |
| `no seat session: ...`, `there is no seat to take` | Start the session from a display manager, or log in on a virtual terminal (logind or seatd). |
| `this machine has no DRM card node`                | Load the kernel's KMS driver, or choose `nested` or `headless`.                              |
| `the seat refused the GPU node`                    | Make the session the active one on its seat, and check that you may open the device.         |
| `the GPU cannot give the renderer ...`             | Name the other renderer in `compositor.renderer`, or use `nested` or `headless`.             |

It draws with OpenGL ES, or with Vulkan when the `compositor` section of `config.kdl` sets `renderer "vulkan"`. The software
renderer is refused, because the CPU cannot scan out.

- To drive a GPU other than the default, set `GNOBLIN_DRM_DEVICE=/dev/dri/cardN`.
- Changing a monitor's mode is refused until the session starts with `GNOBLIN_DRM_MODESET=1`: a mode change blanks a real
  display and has only been tested without one. Changing only the scale needs no switch.

### The compositor section

The `compositor` section of `config.kdl` holds the settings above and the compositor's memory limits. Every setting in it
except the visual bell is read when the compositor starts, so a change applies at the next login.

| Setting                   | Accepted values                                           | Default            |
| ------------------------- | --------------------------------------------------------- | ------------------ |
| `backend`                 | `auto`, `nested`, `drm`, `headless` (see the table above) | `auto`             |
| `renderer`                | `auto`, `gles`, `vulkan`, `software`                      | `auto`             |
| `user-shaders`            | `true`, `false`                                           | `true`             |
| `gpu-memory-budget-mib`   | `0` to `16777216` mebibytes; `0` turns the budget off     | `6144`             |
| `client-memory-limit-mib` | `0` to `16777216` mebibytes; `0` turns the limit off      | `2048`             |
| `client-surface-limit`    | `0` to `1000000` surfaces; `0` turns the limit off        | `4096`             |
| `visual-bell`             | `true`, `false`                                           | `false`            |
| `visual-bell-type`        | `fullscreen-flash`, `frame-flash`                         | `fullscreen-flash` |

The renderers:

- `auto` is the renderer the backend draws with by default.
- `gles` is OpenGL ES, and `vulkan` is Vulkan. A session that cannot create the one you name stops at start.
- `software` draws on the CPU and needs no GPU. The hardware backend refuses it.

The other settings:

- `user-shaders` lets a shell module give a window its own shader; see
  [Window effects](/guides/window-effects).
- The memory limits end a client that passes them; see
  [Troubleshooting](/troubleshooting#an-app-closes-with-out-of-memory-or-protocol-error-2-on-wl-display).
- `visual-bell` flashes the screen when an application rings the bell, and applies at once. `fullscreen-flash` flashes the
  whole screen, and `frame-flash` flashes the focused window.

```kdl
// ~/.config/gnoblin/config.kdl
compositor {
    // Read at the next login.
    backend "auto"
    renderer "vulkan"
    user-shaders true
    gpu-memory-budget-mib 6144
    client-memory-limit-mib 2048
    client-surface-limit 4096
    // Applies at once.
    visual-bell true
    visual-bell-type "frame-flash"
}
```

## Where the shell module comes from

The first place in this list that gives exactly one shell module wins. When none of them has one, Gnoblin runs the
built-in desktop.

| Tier | Source                                           | What it names                                                        |
| ---- | ------------------------------------------------ | -------------------------------------------------------------------- |
| 1    | The command line: `PATH`, or `--shell NAME`      | The path as given, or the installed shell module of that name.       |
| 2    | `GNOBLIN_SHELL`                                  | A path when the value has a `/`, else a name. Empty is ignored.      |
| 3    | `shell.so` in the config directory               | That file.                                                           |
| 4    | `$XDG_DATA_HOME/gnoblin/shells/`                 | An [installed shell module](#installed-shell-modules).               |
| 5    | `gnoblin/shells/` in each `$XDG_DATA_DIRS` entry | An installed shell module. The first directory that has one decides. |

The config directory is `$XDG_CONFIG_HOME/gnoblin` when that is an absolute path, else `~/.config/gnoblin`. Without the XDG
variables, tier 4 is `~/.local/share/gnoblin/shells/`, and tier 5 is `/usr/local/share/gnoblin/shells/` then
`/usr/share/gnoblin/shells/`. A relative entry in any of the variables is ignored.

- **A request that cannot be met is an error, never a fall-through.** If tier 1 or 2 names a module that is not there,
  Gnoblin stops.
- **A tier with nothing in it is skipped.**
- **Equals are not ranked.** Two shell modules in one tier are an error that lists them. Inside a `shells/` directory
  (tiers 4 and 5) a module named `default` wins over the others.

A name is looked up in tiers 4 and 5, in that order. To pick a module, use whichever place suits you:

```sh
GNOBLIN_SHELL=$HOME/dev/tiler/target/debug/libtiler.so gnoblin   # tier 2: a path, with a /
GNOBLIN_SHELL=tiler gnoblin                                       # tier 2: a name
cp libtiler.so ~/.config/gnoblin/shell.so                         # tier 3: the config directory
cp libtiler.so ~/.local/share/gnoblin/shells/tiler.so             # tier 4: installed for your user
gnoblin --shell tiler
```

`/usr/share/gnoblin/shells/` or any other `$XDG_DATA_DIRS` entry holds a system-wide shell module (tier 5); a package ships
its module there.

`config.kdl` does not choose a shell module and takes no part in this lookup. A `config.kdl` that does not parse does not
stop it; `gnoblinctl config validate` reports what is wrong with it.

### Installed shell modules

In a `shells/` directory a shell module is one of:

- a module file: `tiler.so`;
- a directory `tiler/` that holds a `shell.so`;
- a link to either;
- a launcher file, `tiler.toml`: a few lines that point at a module without copying it.

A launcher file sets exactly one of `module` and `path`:

| Key           | Accepted values                                               | Effect                                     |
| ------------- | ------------------------------------------------------------- | ------------------------------------------ |
| `module`      | A path relative to `<libdir>/gnoblin/shells/`                 | A library installed for this architecture. |
| `path`        | An absolute path, `~/...`, or a path relative to the launcher | A library anywhere on disk.                |
| `description` | Any text                                                      | A note for people reading the file.        |

```toml
# /usr/share/gnoblin/shells/tiler.toml
module = "libtiler.so"
description = "A tiling shell"
```

The name is the file name without its extension, the directory's name, or the link's own name. The same name in an earlier
tier hides a later one.

## See what Gnoblin sees

```sh
gnoblin --list-shells
```

```text
NAME     TIER  DEFAULT   LOCATION
tiler    4     yes       /home/me/.local/share/gnoblin/shells/tiler.toml -> /opt/tiler/libtiler.so
lines    5               /usr/share/gnoblin/shells/lines.so
```

One row for each shell module in every place, in the order Gnoblin looks:

- `yes` in the `DEFAULT` column marks the module that would run now. `shadowed` marks one that an earlier tier hides.
- A launcher shows its target after `->`. One that cannot be used ends in `[unusable: ...]` with the reason, and is refused if
  you choose it.
- With no module in any tier, the last line says that the built-in desktop runs.

`gnoblinctl shell list` prints the same table and needs no session.

## When Gnoblin cannot choose

Several shell modules in one tier, such as `tiler.so` and `lines.so` in `~/.local/share/gnoblin/shells/`, stop the start
before the compositor opens:

- Gnoblin prints `gnoblin: several shells are equally preferred:` with each candidate, then where it looked, and exits 1.
- The tier that holds them says how many, and later tiers say `not reached`.

Run one by path, pick one by name, or name one of them `default`.

A name that is not installed says so, offers the nearest installed name when one is within two edits, and lists what is
installed and where Gnoblin looked. The first line ends with where the name came from: `(from the command line)` or
`(from GNOBLIN_SHELL)`. A path that does not exist is its own error
(`gnoblin: ./nothere.so: no such file (from the command line).`).

A shell module that is found and cannot load prints the loader's own reason: the `dlopen` message for a missing library, or
both versions for a different ABI. The session then runs on with the compositor's own window management; see
[Troubleshooting](/troubleshooting#the-shell-module-failed-to-start-or-to-reload).

## Run your own shell module

A shell module is a Rust library built with the `gnoblin` crate. It replaces the built-in desktop whole: what it does not set
up, the session does not do. A module with one key binding has no workspaces, no volume keys and no launcher.

You need a Rust toolchain at the `rust-version` of the `gnoblin` crate, a C compiler, and a Gnoblin source checkout for
the crate. Make a library crate outside the source tree:

```sh
cargo new --lib myshell
cd myshell
```

Replace `Cargo.toml` with:

```toml
[package]
name = "myshell"
version = "0.1.0"
edition = "2024"

[lib]
crate-type = ["cdylib"]

[dependencies]
gnoblin = { path = "/path/to/gnoblin/crates/gnoblin" }
```

What this manifest gives you:

- The std library (workspaces, layouts and window styles) comes with the `gnoblin` crate as `gnoblin::std`. A module that
  uses only the core sets `default-features = false` and never loads it.
- The services library (the battery, audio, media players, notifications) comes as `gnoblin::services`, behind the
  `services` feature, which is off by default. Add `features = ["services"]` beside `path` to use it.
- The finished library loads the installed `libgnoblin-core.so.1` at run time, so it carries no copy of Gnoblin.
- Keep the default `panic = "unwind"`. A panic in a callback is then logged and the next event still arrives; a build with
  `panic = "abort"` is refused.

Put this in `src/lib.rs`. It starts a terminal on `Super+Return` and writes a line to the log; change `foot` to your
terminal:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    g.bind("Super+Return", |g| g.spawn(["foot"]))?;
    g.log("myshell is running");
    Ok(())
}
```

Build it with `cargo build`. The library is named `lib` plus the crate name, with dashes turned to underscores, plus
`.so`:

| To run the module         | Do this                                                                               |
| ------------------------- | ------------------------------------------------------------------------------------- |
| Once, from a terminal     | `gnoblin ./target/debug/libmyshell.so`                                                |
| At every start            | Copy it to `~/.config/gnoblin/shell.so`                                               |
| By name                   | Copy it to `~/.local/share/gnoblin/shells/myshell.so`, then `gnoblin --shell myshell` |
| Chosen by the environment | `GNOBLIN_SHELL=$HOME/dev/myshell/target/debug/libmyshell.so gnoblin`                  |

`cargo check` finds a name that does not exist, and `rust-analyzer` completes the members and shows their documentation.
The [API reference](/reference) lists every class, member and event, and the guides show one task each.

### Core, std and services

Gnoblin has three libraries, and a shell module chooses which it uses:

| Library               | Rust path                  | Required | What it provides                                                        |
| --------------------- | -------------------------- | -------- | ----------------------------------------------------------------------- |
| `libgnoblin-core`     | `gnoblin`                  | Yes      | Windows, outputs, input claims, programs, timers and the lock card      |
| `libgnoblin-std`      | `gnoblin::std`             | No       | Workspaces, layouts, move and resize bindings, snapping and decorations |
| `libgnoblin-services` | `gnoblin::services::power` | No       | Desktop services read from the system, such as the battery              |

With only the core, windows open at the top-left corner and nothing arranges them until your module places them. Use the core
alone for a window manager with its own rules, such as a tiler.

Add std for workspaces and ready-made layouts, and services for what a bar shows about the machine. A module that uses a
library that is not installed fails to load and names it.

### React to events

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
outputs receives the objects themselves. A `Gnoblin` is neither `Send` nor `Sync`: hand work from another thread to the shell
thread with a `Poster`.

The `examples/` directory of the Gnoblin source holds small modules to build on, such as a core-only tiler
(`01-minimal-core-shell`, `08-no-workspaces`), a custom layout (`06-rust-layout`) and a module built for hot reload
(`10-hot-reload`).

## Reload and isolate

A shell module is replaced while it runs. Windows stay open, and a module's kept state and running programs carry over. A
reload that cannot take over leaves the running module serving.

- `gnoblin --watch` reloads the module each time its library is rebuilt.
- `gnoblinctl shell reload` reloads it on request and waits for the outcome: exit 0 and `reloaded: generation N`, or exit 1
  and the reason.
- `gnoblinctl shell watch [PATH]` reloads the running module each time `PATH` (default: the module Gnoblin finds) is rebuilt,
  until you interrupt it; `--once` exits after the first reload.

```sh
gnoblin --watch ./target/debug/libmyshell.so
cargo build                      # in another terminal
```

Gnoblin never runs `cargo`. From a Gnoblin checkout, `cargo xtask watch-shell PROJECT` rebuilds a Rust project on each source
change, so `--watch` reloads it. `gnoblinctl shell status` shows the running generation and how its reloads went.

The new generation starts beside the old one and takes over in one step, only if it started cleanly:

| Kept across a reload                                   | Lost with the old generation                             |
| ------------------------------------------------------ | -------------------------------------------------------- |
| Windows, with their Wayland connections and surfaces   | Variables and statics in your code                       |
| Nodes you adopt again by class and name (`adopt_node`) | Callbacks, keys, gestures and timers you registered      |
| State stored with `keep_state(key, bytes, version)`    | Threads your code started (their calls return `Retired`) |
| Programs you start again with the same arguments       |                                                          |

Write the module so it registers everything every time it loads; the old registrations are removed, so no listener runs
twice. A key you took out stops working at the reload and reaches the focused app again. `keep_state` takes a version of your
own: a new generation that finds a version it does not understand starts from nothing.

### Isolate the shell module

By default the shell module runs in the compositor's process, on a thread of its own. A module that misbehaves cannot stall
the compositor: a callback that never returns costs the module its own events, and the lock screen falls back to the
compositor's built-in card. A crash in the module's code, though, takes the process with it.

With `gnoblin --isolate`, the module runs as a child of the session instead, over the compositor's socket. The guardian
restarts it with a back-off if it dies, and a segfault in the module is its alone. `gnoblinctl shell reload` reaches only a
module in the compositor's process; an isolated module reloads with `--watch`.

## Wallpaper

Gnoblin paints a solid black background behind desktop surfaces so areas uncovered while windows move are repainted. It is not a
wallpaper client: start `swaybg` or another wallpaper program with [Autostart](/guides/autostart); its layer surface sits above
the black.
