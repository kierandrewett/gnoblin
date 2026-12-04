# Start Gnoblin

`gnoblin` starts the session: the compositor and its plugins. At the login screen, choose **Gnoblin** in the session menu.
From a terminal, run:

```sh
gnoblin                                           # the compositor and the plugins config.kdl turns on
gnoblin --plugin ./target/debug/libmyplugin.so    # and one more plugin, for this session only
```

You set the session up in [config.kdl](/guides/configuration-files). Edits to it apply when you save the file.

## What a fresh session has

A fresh install runs the [bundled plugins](/plugins#bundled-plugins), which make the desktop:

- Workspaces `1` to `4`, or the ones `config.kdl` declares. `Super+1` to `Super+9` show one, and a three-finger swipe
  slides between them. See [Workspaces](/guides/workspaces).
- A titlebar on every window, with minimise, maximise and close buttons. A right click on it opens the
  [window menu](/guides/window-menu).
- `Super` and a left drag moves a window, and `Super` and a right drag resizes it. A window dropped at a screen edge snaps
  to it. See [Window management](/guides/window-management#move-and-resize-windows).
- `Super+space` opens a launcher entry that starts what you type.
- The volume, microphone and media keys, and toasts for desktop notifications.

There is no wallpaper and no bar. Start the programs you want for those with [Autostart](/guides/autostart), and add key
bindings with [Shortcuts](/guides/shortcuts). [Plugins](/plugins) shows how to turn a bundled plugin off and add your own.

## The command line

```text
gnoblin [--plugin PATH]... [--watch]
```

- `--plugin PATH` runs the plugin file at `PATH` for this session, after the plugins `config.kdl` turns on. Give it more than
  once for several plugins. A relative path is read from the directory you run `gnoblin` in.
- `--watch` reloads each `--plugin` file when it is rebuilt. It needs at least one `--plugin`.

A plugin given with `--plugin` is named after its file, without `lib` and `.so`: `libmyplugin.so` is `myplugin` in
`gnoblinctl plugin list`.

A `PATH` that is not a file stops the start with exit 1, before anything runs. To run a plugin in every session, give it a
block in `config.kdl` instead; see [Add a plugin](/plugins#add-a-plugin).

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

- `auto` depends on the backend:
  - `drm` draws with OpenGL ES.
  - `nested` tries OpenGL ES, then Vulkan, on the GPU the host compositor uses, and draws in software when neither starts
    or the host names no GPU. The log says which renderer it picked, and why each one before it did not start.
  - `headless` draws in software.
- `gles` is OpenGL ES, and `vulkan` is Vulkan. A session that cannot create the one you name stops at start.
- `software` draws on the CPU and needs no GPU. The hardware backend refuses it.

The other settings:

- `user-shaders` lets a plugin give a window its own shader; see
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

## Wallpaper

Gnoblin paints a solid black background behind desktop surfaces so areas uncovered while windows move are repainted. It is not a
wallpaper client: start `swaybg` or another wallpaper program with [Autostart](/guides/autostart); its layer surface sits above
the black.
