# Start Gnoblin

`gnoblin` starts the session: the compositor, the keyring and the other background services. At the login screen, choose
**Gnoblin** in the session menu. From a terminal, run:

```sh
gnoblin                          # start a session on the backend Gnoblin picks
gnoblin --help                   # list the options
gnoblin --version                # print the version and exit
```

A bar, a launcher and a wallpaper are not part of Gnoblin: they are ordinary programs that you start with the session.
[Choose a shell](/choose-a-shell) lists the programs to pick from, and [Autostart](/guides/autostart) starts them.

## Run in a window or on hardware

Gnoblin takes its screens and input from a backend, chosen once at start. Set `GNOBLIN_BACKEND` to one of these values; it wins
over the `compositor.backend` setting.

| Value      | What it does                                                                   | Use it for                                            |
| ---------- | ------------------------------------------------------------------------------ | ----------------------------------------------------- |
| `auto`     | Picks one of the three below (the default)                                     | Everything                                            |
| `nested`   | A window of another Wayland compositor, one window for each output             | Trying Gnoblin or a shell on the desktop you have now |
| `drm`      | Your GPU and monitors, with libinput for keyboard, mouse and touch             | Running Gnoblin as your desktop                       |
| `headless` | Virtual outputs with no window and no hardware; what it draws can be read back | Servers, containers and tests                         |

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

The `compositor.nested-*` settings choose the host socket, the number of windows (1 to 8), the starting size and the frame.
They are read at start, so a change needs a new session.

The session asks the host to draw each window's frame and follows the answer. A host that draws its own frame gets none from
Gnoblin. Otherwise Gnoblin draws a small one with a title, minimise, maximise and close buttons, and a border to resize from.

Set `compositor.nested-decorations = "off"` to draw none. Sway answers server-side; GNOME offers no `xdg-decoration`, so
Gnoblin draws its own there.

A nested session shares the host's input, size, scale and clipboard, and nothing more:

- **Input and shortcuts.** Pointer, keyboard, touch and tablets arrive as the session's devices. While the window has the
  keyboard, the host is asked to leave its shortcuts (such as the Super key) to the session. A client's pointer lock is passed
  to the host.
- **Input settings.** The `input` section of your configuration is not applied: the devices are the host's, and the host
  applies its own pointer and touchpad settings.
- **Gamma and output power** are refused: they belong to the host's monitor.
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

It draws with OpenGL ES, or with Vulkan when `compositor.renderer = "vulkan"`. The software renderer is refused, because the
CPU cannot scan out.

- To drive a GPU other than the default, set `GNOBLIN_DRM_DEVICE=/dev/dri/cardN`.
- Changing a monitor's mode is refused until the session starts with `GNOBLIN_DRM_MODESET=1`: a mode change blanks a real
  display and has only been tested without one. Changing only the scale needs no switch.

## Settings and autostart

Gnoblin reads `config.toml` from `$XDG_CONFIG_HOME/gnoblin`, or from `~/.config/gnoblin` when that variable is not an
absolute path. With no file, the session runs on the defaults. [Configuration files](/guides/configuration-files) says how the
file is read, checked and reloaded.

This `config.toml` starts a terminal shortcut and a bar with the session:

```toml
# ~/.config/gnoblin/config.toml

# Super+Return opens a terminal.
[shortcuts.terminal]
binding = "<Super>Return"
command = ["foot"]

# Waybar starts when you log in.
[autostart.waybar]
command = ["waybar"]
```

Save the file and run `gnoblinctl config reload`. The shortcut works at once. The autostart entry starts Waybar with
the next session.

## Background

Gnoblin paints a solid black background behind desktop surfaces so areas uncovered while windows move are repainted. It is
not a wallpaper client: run `swaybg` or another wallpaper program, whose layer surface sits above the black. See
[Appearance](/guides/appearance#wallpaper).

## If nothing appears

With no bar, launcher or wallpaper started, the session shows a black screen and any windows you open. Open a terminal with
a shortcut from `config.toml`, or switch to a text console and read the logs. See
[Troubleshooting](/troubleshooting#no-bar-dock-or-launcher).
