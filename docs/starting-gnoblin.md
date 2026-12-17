# Start Gnoblin

The usual way to start Gnoblin is the login screen: choose your user, open the session menu and choose **Gnoblin**.
[Your first session](/first-session) shows what you get.

This page covers the other ways: from a terminal, in a window of the desktop you have now, and on hardware from a text
console. It also lists the `compositor` settings, which choose how the session draws.

## From a terminal

`gnoblin` starts the session: the compositor and the plugins `config.kdl` turns on.

```sh
gnoblin                       # the compositor and the plugins config.kdl turns on
gnoblin --config ./dev.kdl    # the same, with another configuration file for this session
```

`--config FILE` uses `FILE` for this session instead of `~/.config/gnoblin/config.kdl` (or
`$XDG_CONFIG_HOME/gnoblin/config.kdl`):

- A relative path is read from the directory you run `gnoblin` in.
- An `include` in `FILE` is read from `FILE`'s directory.
- Edits to `FILE` apply when you save it.
- A `FILE` that does not exist starts the session as a missing `config.kdl` does.

`gnoblinctl config validate` with no file checks the file the running session uses.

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

You can fullscreen the window, and move and resize it with the frame the host draws. Closing the last window logs the session
out; closing one of several removes that output. If the host is not reachable, the start stops and names the socket.

The `compositor.nested-*` settings choose the host socket, the number of windows and the starting size. They are read at
start, so a change needs a new session.

| Setting          | Accepted values                            | Default                    |
| ---------------- | ------------------------------------------ | -------------------------- |
| `nested-display` | A Wayland socket name, or an absolute path | The `WAYLAND_DISPLAY` used |
| `nested-outputs` | `1` to `8` windows                         | `1`                        |
| `nested-width`   | `64` to `16384` pixels                     | `1024`                     |
| `nested-height`  | `64` to `16384` pixels                     | `768`                      |

Each window asks the host to draw its frame and has the host's frame when the host offers one. Gnoblin draws no frame of
its own. Sway answers server-side and draws the frame; GNOME offers no `xdg-decoration`, so there the window has no frame.

```kdl
// ~/.config/gnoblin/config.kdl
compositor {
    // Two host windows, each 1280 by 800 at start.
    nested-outputs 2
    nested-width 1280
    nested-height 800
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

### In a window with the developer viewer

`gnoblin-devkit` runs a session of its own on the headless backend and shows each of its outputs in a window with a title
bar, a menu of session actions (outputs, plugins, the log), and the session's input.

- The window shows what a monitor would show, the lock screen too while the session is locked.
- It shows only the session it starts.
- While your desktop does not show the window, on another workspace for example, the session goes on at a few frames
  a second, and the window shows its newest frame once it is shown again.

It is the way to see Gnoblin draw with OpenGL ES or Vulkan in a window:

```sh
gnoblin-devkit --renderer gles -- foot
```

`--renderer` takes one of these values:

- `auto` tries OpenGL ES, then Vulkan, on the GPU (when the machine has a render node), then software. The log window
  says which one started and why each one before it did not.
- `gles` draws with OpenGL ES, `vulkan` with Vulkan, and `software` on the CPU.

Without `--renderer`, the session draws with what `compositor.renderer` in your configuration says, and `auto` there is
software, as for any headless session. The **Renderer** menu starts the session again with another renderer. Your
configuration files are not changed.

The devkit's own lines, such as the renderer that started or an output's frame rate, are in the log window tagged
`[devkit]`. They also go to its standard error as log lines of the role `devkit`, and `GNOBLIN_LOG` and
`GNOBLIN_LOG_FORMAT` filter and format them as they do for the session.

**Run command…** in the menu opens a small box. Type a command and press Enter to run it in the session. Its output
goes to the log window. Escape closes the box.

The **Outputs** menu shows the output as two lines, the same as `gnoblinctl output list` shows it (see
[how a monitor's numbers read](/guides/monitors#read-a-monitor-s-numbers)). Under them it sets the size, the scale and
the supersample factor, and adds or removes an output.

The **Input** menu has these items:

- **Grab input** asks the desktop to send its own shortcuts, such as Super and Alt+Tab, to the session while a devkit
  window has the keyboard. The devkit remembers it for next time. While it is on, the window title ends in
  `Input grabbed`, or in `Input grab refused` when the desktop did not grant it. Then **refused** shows beside the
  item, and those keys still go to the desktop.
- **Emulate touch** turns the left button and the pointer's motion into one touch point.
- **Send keys** sends a key chord to the session, as if it were typed in the window: the keys are pressed in order and
  released in reverse. Use it for a chord the desktop keeps for itself. It lists:
    - Super+L, which does what your `shortcuts` block makes it do. No bundled plugin binds it.
    - The chords that the bundled plugins bind, each with what the plugin does with it.
    - The chords of your `shortcuts` block, each with the name of its shortcut.

**Show stats** in the menu, or Ctrl+Shift+F12, shows a stats overlay over each window's picture, in the style of
Minecraft's F3 debug screen. Each line of text sits on its own dark strip.

The overlay takes no input, so you can still click and type in the session underneath it. The session never gets
Ctrl+Shift+F12, and the devkit remembers whether the overlay was shown for next time.

It shows only what the devkit measured or the session reported. A value it does not know is left out, and so is a line
with nothing in it. Labels and units are grey and values are light.

The top left is about the session:

- the devkit's version;
- how many new frames arrived in the last second, then the mean time between them over the last two seconds (`60 fps
16.6 ms`). The session sends a frame only when the picture changed, so a still desktop sends few. The time is
  measured only while frames arrive at 10 or more a second. When frames stop, it stays, marked with how many seconds
  ago it was measured. After 2 seconds with no new frame, `idle` replaces the frame count;
- `draw`: how long the compositor took to draw a frame, from the last half second in which the output showed new
  frames, and `show`: how long the devkit took to show a frame;
- `missed`: how many frames the compositor showed a refresh late, out of all it presented;
- the output's two lines (see [how a monitor's numbers read](/guides/monitors#read-a-monitor-s-numbers));
- `Config`: the file the session reads its configuration from;
- `rev`: the revision of the configuration in force, which goes up each time the session takes a changed one. After
  `reloaded` is how long ago the devkit saw it change. The devkit cannot tell when the revision it found on starting was
  made, so that one has no time;
- `problems`: how many errors and warnings the file has, counted as `gnoblinctl config validate` lists them. The first
  three follow, each as the file and line and what is wrong, cut to the width of the output's lines, then `+2 more`
  for the rest;
- `Plugins`: how many plugins are loaded, off and failed, then each plugin in load order with its state, as
  `gnoblinctl plugin list` reports it. More than six plugins are listed in two columns.

A running plugin is shown by its name alone. Any other plugin has its state after its name:

- `reloading`: it is running, and a reload of it is waiting.
- `off`, in grey: it is switched off. `stopped` means it asked to stop, and counts as off.
- `failed`, in red: it did not start. `missing` means its file was not found, and `degraded` means it was stopped for
  taking too long. Both count as failed.

An optional include whose file is missing is one problem. A section with a wrong value is a problem too, but the
session still takes the rest of the file, and that section keeps its value.

`refused` follows the count when the file cannot be read at all, for example after a syntax error. The session then
keeps the revision it had.

The devkit reads the configuration and plugin lines once a second while the overlay is shown. It reads the file
itself again only when the revision changes or something it reads from changed on disk, such as an included file
appearing.

The top right is about the system:

- `Renderer`, `GPU` and `Driver`: what draws the output, in the driver's own words (see
  [what draws a monitor](/guides/monitors#read-what-draws-a-monitor));
- `CPU`: the CPU the compositor and the devkit use, in percent of one core, so a process busy on two cores shows 200 %;
- `Mem`: the memory the compositor and the devkit hold;
- `Frames`: whether frames arrive as GPU buffers or in memory;
- `Input grabbed`, or `Input grab refused` in yellow, while **Grab input** is on.

The bottom left shows a chart of frame times with one bar per frame, in the order the frames came, left to right:

- A bar is green when its frame came within a quarter period of on time, yellow when it was a refresh late and red
  when it was two or more late. A single frame varies around the refresh period, so a bar gets that quarter period of
  room.
- Gaps while the desktop was still are grey.
- Lines mark the refresh rate and half of it, such as `60 FPS` at mid-height and `30 FPS` at the top.
- The lowest, mean and highest times are written above the bars.

The bottom right shows the compositor's CPU over the last minute, one bar a second, with lines at 50 % and 100 % of
one core.

A value is light while it is in its range, and yellow or red when it is out of it:

| Value               | Yellow                                              | Red                                    |
| ------------------- | --------------------------------------------------- | -------------------------------------- |
| fps                 | below the refresh rate less one                     | below half the refresh rate            |
| frame time (ms)     | over one refresh period                             | over two refresh periods               |
| `draw`, `show` (ms) | over half a refresh period                          | over one refresh period                |
| `missed`            | any                                                 | more than 1 in 100 of the frames shown |
| `problems`          | any                                                 | the file was refused                   |
| plugin state        |                                                     | `failed`, `missing` or `degraded`      |
| `failed` plugins    |                                                     | any                                    |
| `Renderer`          | `software` when the devkit asked for a GPU renderer |                                        |
| `Input grab`        | `refused`                                           |                                        |

These ranges have exceptions:

- The fps has no range while the desktop is still (fewer than 10 new frames a second). The session sends a frame only
  when the picture changed, so a low count then is not a problem.
- The frame time gets 1 % of room over one refresh period. A session that keeps pace has a mean of the period itself,
  give or take the clocks' rounding.
- Missed refreshes count from the moment the output appeared. The session reports totals, not a count per time window.
- CPU has no range. The compositor runs plugins on threads of their own, so its share of one core is not the load of
  the single thread that draws frames.
- Mem, the GPU, the driver, the frames, the output's lines, the configuration file and its revision have no range.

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
- Changing a monitor's mode is refused until the session starts with `GNOBLIN_DRM_MODESET=1`, because a mode change blanks
  the display. Changing only the scale needs no switch.

### The compositor section

The `compositor` section of `config.kdl` holds the settings above and the compositor's memory limits. Every setting in it is
read when the compositor starts, so a change applies at the next login.

| Setting                   | Accepted values                                           | Default |
| ------------------------- | --------------------------------------------------------- | ------- |
| `backend`                 | `auto`, `nested`, `drm`, `headless` (see the table above) | `auto`  |
| `renderer`                | `auto`, `gles`, `vulkan`, `software`                      | `auto`  |
| `user-shaders`            | `true`, `false`                                           | `true`  |
| `gpu-memory-budget-mib`   | `0` to `16777216` mebibytes; `0` turns the budget off     | `6144`  |
| `client-memory-limit-mib` | `0` to `16777216` mebibytes; `0` turns the limit off      | `2048`  |
| `client-surface-limit`    | `0` to `1000000` surfaces; `0` turns the limit off        | `4096`  |

The renderers:

- `auto` depends on the backend:
    - `drm` draws with OpenGL ES.
    - `nested` tries OpenGL ES, then Vulkan, on the GPU the host compositor uses, and draws in software when neither starts
      or the host names no GPU. The log says which renderer it picked, and why each one before it did not start.
    - `headless` draws in software. To watch a session draw with OpenGL ES or Vulkan in a window, use
      [the developer viewer](#in-a-window-with-the-developer-viewer).
- `gles` is OpenGL ES, and `vulkan` is Vulkan. A session that cannot create the one you name stops at start.
- `software` draws on the CPU and needs no GPU. The hardware backend refuses it.

The other settings:

- `user-shaders` lets a plugin give a window its own shader; see
  [Window effects](/guides/window-effects).
- The memory limits end a client that passes them; see
  [Troubleshooting](/troubleshooting#an-app-closes-with-out-of-memory-or-protocol-error-2-on-wl-display).

```kdl
// ~/.config/gnoblin/config.kdl
compositor {
    backend "auto"
    renderer "vulkan"
    user-shaders true
    gpu-memory-budget-mib 6144
    client-memory-limit-mib 2048
    client-surface-limit 4096
}
```

### The visual bell

The visual bell is the bundled plugin `visual-bell`. It is off until `config.kdl` has a `visual-bell` section, and then a
bell an application rings flashes the screen. Saving the section applies it at once.

| Key    | Accepted values                   | Default            |
| ------ | --------------------------------- | ------------------ |
| `type` | `fullscreen-flash`, `frame-flash` | `fullscreen-flash` |

`fullscreen-flash` flashes every monitor, over every bar and panel, and `frame-flash` flashes the focused window. A menu
that a bar has open stays above the flash, and nothing flashes while the session is locked.

```kdl
// ~/.config/gnoblin/config.kdl
visual-bell type="frame-flash"

// The same, as a block. `visual-bell true` flashes the whole screen, and `visual-bell false` turns the bell off.
// visual-bell {
//     type "frame-flash"
// }
```

`compositor { visual-bell … }` and `visual-bell-type` were the old keys. Gnoblin still loads a file that has them, logs a
warning that says what to write instead, and leaves them out, so the bell does not flash until you write the new section.

## Next: shortcuts

[Shortcuts](/guides/shortcuts) binds your own keys to programs, such as a terminal, a screenshot tool or the lock screen.
