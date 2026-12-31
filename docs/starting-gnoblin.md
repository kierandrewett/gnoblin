# Start Gnoblin

The usual way to start Gnoblin is the login screen: choose your user, open the session menu and choose **Gnoblin**. The
[first session guide](/first-session) shows what you get.

You can also start it from a terminal, in a window of the desktop you have now, or on hardware from a text console.

## From a terminal

`gnoblin` starts the session: the compositor and the plugins `config.kdl` turns on.

```sh
gnoblin                       # the session, with ~/.config/gnoblin/config.kdl
gnoblin --config ./dev.kdl    # the same, with another configuration file
```

| Option          | Accepted values  | Default                                                                    | Effect                            |
| --------------- | ---------------- | -------------------------------------------------------------------------- | --------------------------------- |
| `--config FILE` | A path to a file | `$XDG_CONFIG_HOME/gnoblin/config.kdl`, else `~/.config/gnoblin/config.kdl` | The configuration of this session |
| `--version`     | none             | none                                                                       | Prints the version and exits      |
| `--help`        | none             | none                                                                       | Prints the options and exits      |

With `--config FILE`:

- A relative path is read from the directory you run `gnoblin` in.
- An `include` in `FILE` is read from `FILE`'s directory.
- Edits to `FILE` apply when you save it.
- A `FILE` that does not exist starts the session as a missing `config.kdl` does.

`gnoblinctl config validate` with no file checks the file the running session uses.

## Run in a window or on hardware

Gnoblin takes its screens and input from a backend, chosen once at start. Set `GNOBLIN_BACKEND` to one of these values;
it wins over the `backend` setting of the [compositor section](#the-compositor-section).

| Value      | What it does                                                                   | Use it for                                 |
| ---------- | ------------------------------------------------------------------------------ | ------------------------------------------ |
| `auto`     | Picks one of the three below (the default)                                     | Everything                                 |
| `nested`   | A window of another Wayland compositor, one window for each output             | Trying Gnoblin on the desktop you have now |
| `drm`      | Your GPU and monitors, with libinput for keyboard, mouse and touch             | Running Gnoblin as your desktop            |
| `headless` | Virtual outputs with no window and no hardware; what it draws can be read back | Servers, containers and tests              |

`auto` takes the first that holds:

1. A Wayland compositor is serving the display (the socket `WAYLAND_DISPLAY` names exists): `nested`. Starting
   `gnoblin` from a terminal on a Wayland desktop gives a window.
2. A login session with a seat and a GPU (`XDG_SEAT` or `SEATD_SOCK` is set, and `/dev/dri/card*` exists): `drm`. This
   is what a display manager or a login on a virtual terminal starts.
3. Otherwise: `headless`.

An X11 desktop does not count, because a nested session is a Wayland client. `auto` never changes its mind after a
start fails, and any other value stops the start and names the accepted ones. The compositor logs its choice and the
reason, and `gnoblinctl session get ID backend` prints it.

### In a window

```sh
GNOBLIN_BACKEND=nested gnoblin
```

Each output is a window on the host desktop. This opens two, to try a session with two monitors:

```kdl
// ~/.config/gnoblin/config.kdl
compositor {
    nested-outputs 2
    nested-width 600
    nested-height 400
}
```

![Two Gnoblin session windows side by side on a host desktop: a terminal in the first and the session's wallpaper in the second](images/gnoblin-nested-two-outputs.png)

| Setting          | Accepted values                            | Default                    | Effect                                |
| ---------------- | ------------------------------------------ | -------------------------- | ------------------------------------- |
| `nested-display` | A Wayland socket name, or an absolute path | The `WAYLAND_DISPLAY` used | The desktop the windows open on       |
| `nested-outputs` | A whole number, `1` to `8`                 | `1`                        | How many windows, one for each output |
| `nested-width`   | Pixels, `64` to `16384`                    | `1024`                     | A window's width when it opens        |
| `nested-height`  | Pixels, `64` to `16384`                    | `768`                      | A window's height when it opens       |

These settings are read when the session starts, so a change needs a new session. A socket name is looked up in the
runtime directory.

- You can fullscreen a window, and move and resize it with the frame the host draws. Resizing a window resizes its
  output.
- Closing the last window logs the session out, and closing one of several removes that output.
- If the host is not reachable, the start stops and names the socket.
- Each window asks the host to draw its frame. Gnoblin draws no frame of its own, so on a host that offers no
  `xdg-decoration` the window has none.
- The window's output states the refresh rate of the host monitor the window is on, and follows the window to another
  monitor and the host to another rate.
- A program in the session that draws on its frame callbacks draws once per host refresh. Its presentation feedback
  carries the time, sequence and refresh period of the host frame that showed it.
- A host without `wp_presentation` leaves the feedback at the time the frame was sent.
- A host that states no rate on its outputs gives the output the rate its feedback states, or 60 Hz.

### What a session in a window shares

A nested session shares the host's input, size, scale and clipboard, and nothing more:

- **Input and shortcuts:** pointer, keyboard, touch and tablets arrive as the session's devices. While the window has
  the keyboard, the host is asked to leave its shortcuts (such as the Super key) to the session. A client's pointer lock
  is passed to the host.
- **Input settings:** the `input` section of your configuration is not applied. The devices are the host's, and the
  host applies its own pointer and touchpad settings.
- **Keyboard layout:** the session types with the host's keyboard layout and follows it when you switch layouts on the
  host. `input-sources` does not apply.
- **Gamma and output power:** refused, because they belong to the host's monitor.
- **Power off, restart, suspend and hibernate:** refused as `unavailable`, because they would act on the host.
- **Portals:** apps in the session use the host's portals (file pickers, screenshots, appearance) unless you start the
  session with a D-Bus bus of its own, such as `dbus-run-session -- gnoblin`. A nested session never changes the host's
  bus.
- **Clipboard and primary selection:** shared both ways only while the window has the host's keyboard. A copy made
  elsewhere never reaches the host, and nothing crosses while the session is locked.

What crosses the clipboard:

- Only `text/plain`, `UTF8_STRING`, `STRING`, `TEXT`, `text/html`, `image/png` and `image/jpeg` cross, at most 16 MiB a
  paste.
- File lists and application types stay where they were made.
- A copy marked secret by a password manager (`x-kde-passwordManagerHint`) is not shared at all.
- Any program in the focused window can read what crosses, so do not copy what you would not paste there.

## In a window with the developer viewer

`gnoblin-devkit` runs a session of its own on the headless backend and shows each of its outputs in a window, with a
title bar, a menu of session actions and the session's input. It is the way to see Gnoblin draw with OpenGL ES or Vulkan
in a window.

The session's output states the refresh rate of the monitor the window is on, and a window moved to a monitor with
another rate changes it. You do not set it. A program that draws on its frame callbacks, such as a GTK or Qt
application, animates at the rate your monitor shows frames.

- A program's presentation feedback carries the time and refresh period the desktop reported for the frame.
- The devkit asks the desktop about the first output's window only, so every output states the rate of the monitor
  that window is on.
- A desktop with one monitor and no `wp_presentation` gives the output that monitor's rate, and the feedback keeps the
  time the frame was sent.
- Any other desktop without `wp_presentation` leaves the output at 60 Hz.

It cannot power off, restart or suspend your machine, as a nested session cannot: its power verbs answer `unavailable`. Start it with:

```sh
gnoblin-devkit --renderer gles -- foot
```

![The developer viewer's window with the stats overlay: the session's frames, plugins and configuration on the left, the renderer, CPU and memory on the right, and two charts at the bottom](images/gnoblin-devkit-stats.png)

| Option                | Accepted values                        | Default                                   | Effect                                   |
| --------------------- | -------------------------------------- | ----------------------------------------- | ---------------------------------------- |
| `--renderer RENDERER` | `auto`, `gles`, `vulkan` or `software` | what `compositor.renderer` says           | What the session draws with              |
| `--size WxH`          | Width and height in pixels             | `1280x800`                                | The first output's size                  |
| `--scale S`           | A number, `0.5` to `4`                 | `1`                                       | The first output's scale                 |
| `--config FILE`       | A path to a file                       | `devkit.kdl`, which includes `config.kdl` | The configuration the session reads      |
| `--gnoblin PATH`      | A path to the `gnoblin` program        | beside `gnoblin-devkit`, else on `PATH`   | The session program to start             |
| `-- COMMAND`          | A program and its arguments            | none                                      | A program to run once the session serves |

The `--renderer` values:

| Value      | Effect                                                                                     |
| ---------- | ------------------------------------------------------------------------------------------ |
| `auto`     | Tries OpenGL ES, then Vulkan, on the GPU when the machine has a render node, then software |
| `gles`     | OpenGL ES                                                                                  |
| `vulkan`   | Vulkan                                                                                     |
| `software` | Draws on the CPU                                                                           |

Without `--renderer`, the session draws with what `compositor.renderer` says, and `auto` there is software, as for any
headless session. The log window says which renderer started and why each one before it did not.

- The window shows what a monitor would show, the lock screen too while the session is locked.
- It shows only the session it starts.
- It has a D-Bus bus of its own. The services and programs that bus starts on demand, such as a portal, run in the
  session and reach its display, not your desktop's.
- While your desktop does not show the window, on another workspace for example, the session goes on at a few frames a
  second. The window shows the last frame it received once it is shown again.

### The menu

| Item             | What it does                                                                                       |
| ---------------- | -------------------------------------------------------------------------------------------------- |
| **Renderer**     | Starts the session again with another renderer; your configuration files are not changed           |
| **Run command…** | Opens a box: type a command and press Enter to run it in the session; Escape closes the box        |
| **Outputs**      | Shows the output's two lines, sets its size, scale and supersample factor, and adds or removes one |
| **Input**        | Grabs the desktop's shortcuts, emulates touch, or sends a key chord                                |
| **Show stats**   | Shows the stats overlay, as Ctrl+Shift+F12 does                                                    |
| **Stats**        | Switches each panel of the stats overlay on or off and moves it to one of six slots                |

The **Outputs** lines read as `gnoblinctl output list` shows them: see
[how a monitor's numbers read](/guides/monitors#read-a-monitor-s-numbers).

The picture shows the output's pixels one to one, so the window's size is the output's size in pixels. In the
**Outputs** menu:

- **Size** sets the output's size in pixels, and the window follows it. Resizing the window does the same, and keeps the
  scale.
- **Scale** keeps the size in pixels and changes the scale, so everything in the session draws bigger or smaller in the
  same window. The output's logical size becomes its size in pixels divided by the
  scale: at 200 % a 1280x800 output is 640x400 logical pixels, and a panel 32 logical pixels high is 64 pixels high.
- **Supersample** composes the output at a larger size and scales it down, for a sharper picture at the same size; nothing
  gets bigger.

The **Input** menu has these items:

- **Grab input** asks the desktop to send its own shortcuts, such as Super and Alt+Tab, to the session while a devkit
  window has the keyboard. The devkit remembers it for next time. While it is on, the window title ends in
  `Input grabbed`, or in `Input grab refused` when the desktop did not grant it. Then **refused** shows beside the item,
  and those keys still go to the desktop.
- **Emulate touch** turns the left button and the pointer's motion into one touch point.
- **Send keys** sends a key chord to the session, as if it were typed in the window: the keys are pressed in order and
  released in reverse. Use it for a chord the desktop keeps for itself.

**Send keys** lists Super+L, which does what your `shortcuts` block makes it do (no bundled plugin binds it), the
chords that the bundled plugins bind, and the chords of your `shortcuts` block, each with what it does.

The run command's output and the devkit's own lines, such as the renderer that started or an output's frame rate, go
to the log window, tagged `[devkit]`. They also go to its standard error as log lines of the role `devkit`, and
`GNOBLIN_LOG` and `GNOBLIN_LOG_FORMAT` filter and format them as they do for the session.

### Find an item in the menu

A search field at the top of the menu has the keyboard when the menu opens. Type to narrow the menu to the items whose
label has every word you typed, in any case:

- The search lists the items of every submenu one after the other, each section under its header: the actions, the
  stats panels, the output sizes, scales and supersample factors, the input switches, the key chords, the plugins and
  the renderers.
- Picking a stats panel in a search shows or hides it. Its slot is beside it, and changes in the **Stats** submenu.
- A section with no match is left out.
- Text typed while an item has the keyboard goes to the field too.

| Key                | What it does                                                                         |
| ------------------ | ------------------------------------------------------------------------------------ |
| Enter              | Picks the only or the first item that matches, as a click does; nothing if none does |
| Escape             | Clears the search, and then closes the menu                                          |
| Up and Down        | Move the keyboard from the field to the items and from item to item                  |
| Page Up, Page Down | Move by a page of items                                                              |
| Home and End       | Move to the first and the last item                                                  |

A menu, or a submenu, taller than the window scrolls:

- The mouse wheel and the keys above move through it, and the item with the keyboard stays in view.
- The field and the lines under the items stay where they are.
- A menu is never wider than the window. A longer label is cut and shows whole under the pointer.

The keys typed in the menu never go to the session.

### The stats overlay

**Show stats**, or Ctrl+Shift+F12, shows the stats overlay over each window's picture. It takes no input, so you can
still click and type in the session underneath it. The session never gets Ctrl+Shift+F12, and the devkit remembers
whether the overlay was shown for next time.

The overlay shows only what the devkit measured or the session reported. A value it does not know is left out, and so
is a panel with nothing in it. Labels and units are grey, values are light, and each line sits on its own dark strip.

The overlay is made of panels, and each panel sits in one of six slots: the four corners, and the middle of the left and
right edges. The **Stats** submenu lists every panel:

- A check shows whether the panel is shown, and its slot stands beside it.
- A panel's own menu has **Show**, which switches it, and the six slots, which move it.
- A change applies at once. The devkit remembers the panels and their slots for next time, as it does **Show stats**.
- Ctrl+Shift+F12 still shows and hides the whole overlay.

- A slot stacks its panels in the order of the panels below. A top slot grows down, a bottom slot grows up, and a middle
  slot is centred between the top and the bottom of the picture, or starts below the top slot of its side when that
  slot reaches past the centre.
- Panels never overlap. When a window is too small, the top slots keep their panels first, then the bottom slots, then
  the middle slots. Within a slot, the panel furthest from the corner is hidden first. A panel that does not fit is
  hidden whole, and shows again when the window grows.
- A right slot aligns its lines and charts to the right edge.

The panels at the top and the bottom are shown at first, in these slots:

| Slot         | Panels, in order                                         |
| ------------ | -------------------------------------------------------- |
| Top left     | Session, Output, Configuration, Plugins                  |
| Top right    | Renderer and GPU, CPU and memory, Frame path, Input grab |
| Bottom left  | Frame chart                                              |
| Bottom right | CPU chart                                                |

The panels in [the other panels](#the-other-panels) are off at first, each with the slot it takes when you switch it on.

The top left is about the session:

| Line       | What it shows                                                                                                              |
| ---------- | -------------------------------------------------------------------------------------------------------------------------- |
| first line | The devkit's version                                                                                                       |
| fps        | New frames in the last second, then the mean time between them over the last two seconds; `idle` after 2 seconds with none |
| `draw`     | How long the compositor took to draw a frame, over the last half second with new frames                                    |
| `show`     | How long the devkit took to show a frame                                                                                   |
| `missed`   | How many frames the compositor showed a refresh late, out of all it presented                                              |
| output     | The output's two lines                                                                                                     |
| `Config`   | The file the session reads its configuration from                                                                          |
| `rev`      | The revision of the configuration in force, and how long ago it was `reloaded`                                             |
| `problems` | How many errors and warnings the file has, then the first three, each with its file and line                               |
| `Plugins`  | How many plugins are loaded, off and failed, then each plugin in load order with its state                                 |

- The session sends a frame only when the picture changed, so a still desktop sends few. The frame time is measured
  only while frames arrive at 10 or more a second. When frames stop, it stays, marked with how many seconds ago it was
  measured.
- `rev` goes up each time the session takes a changed configuration. The revision found when the devkit started has no
  time, because the devkit cannot tell when it was made.
- More than three problems end with `+2 more` and the like. An optional include whose file is missing is one problem. A
  section with a wrong value is one too; the session still takes the rest of the file, and that section keeps its
  value.
- `refused` follows the count when the file cannot be read at all, for example after a syntax error. The session then
  keeps the revision it had.
- More than six plugins are listed in two columns.
- **Compact plugins** is the same count line, then only the plugins that are off or failed, so a session with many
  plugins takes a few lines.

A running plugin is shown by its name alone. Any other plugin has its state after its name:

| State       | Meaning                                                                                                                |
| ----------- | ---------------------------------------------------------------------------------------------------------------------- |
| `reloading` | It is running, and a reload of it is waiting                                                                           |
| `off`       | Grey: it is switched off; `stopped` means it asked to stop, and counts as off                                          |
| `failed`    | Red: it did not start; `missing` (its file was not found) and `degraded` (stopped for taking too long) count as failed |

The devkit reads the configuration and plugin lines once a second while the overlay is shown. It reads the file itself
again only when the revision changes or something it reads from changed on disk, such as an included file appearing.

The top right is about the system:

| Line                           | What it shows                                                                                                            |
| ------------------------------ | ------------------------------------------------------------------------------------------------------------------------ |
| `Renderer`, `GPU` and `Driver` | What draws the output, in the driver's own words: see [what draws a monitor](/guides/monitors#read-what-draws-a-monitor) |
| `CPU`                          | The CPU the compositor and the devkit use, in percent of one core, so two busy cores show 200 %                          |
| `Mem`                          | The memory the compositor and the devkit hold                                                                            |
| `Frames`                       | Whether frames arrive as GPU buffers or in memory                                                                        |
| `Input grabbed`                | Shown while **Grab input** is on; `Input grab refused` in yellow when the desktop refused it                             |

The bottom left is a chart of frame times, one bar per frame, in the order the frames came:

- A bar is green when its frame came within a quarter period of on time, yellow when it was a refresh late, and red
  when it was two or more late. A single frame varies around the refresh period, so a bar gets that quarter period of
  room.
- Gaps while the desktop was still are grey.
- Lines mark the refresh rate and half of it, such as `60 FPS` at mid-height and `30 FPS` at the top.
- The lowest, mean and highest times are written above the bars.

The bottom right is the compositor's CPU over the last minute, one bar a second, with lines at 50 % and 100 % of one
core.

### The other panels

These panels are off until you switch them on in the **Stats** submenu. Each shows only what is known: a session that
does not say a figure, or a driver that does not give one, leaves that part out, and a panel with nothing known is not
drawn.

| Panel                | Default slot | What it shows                                                                                               |
| -------------------- | ------------ | ----------------------------------------------------------------------------------------------------------- |
| Focused window       | Left middle  | The app id, the title, the size, the scale, Wayland or X11, commits a second, and `unresponsive` in red     |
| Session counts       | Left middle  | How many windows, clients, layer surfaces and popups the session has                                        |
| Plugin thread        | Left middle  | The longest turn of the last second and which plugin took it, then each plugin with budget strikes          |
| Pointer and keyboard | Left middle  | The pointer's output and place, what is under it and who owns it, the keyboard layout and held modifiers    |
| Warnings and errors  | Left middle  | The last 5 warnings and errors of the session log, with the level in yellow or red                          |
| GPU memory           | Right middle | What the compositor and its clients hold on the output's GPU against the budget, and evictions and refusals |
| Host GPU             | Right middle | The GPU's busy share, video memory and temperature, each where the driver gives it                          |
| Leak watch           | Right middle | The compositor's memory over ten minutes, its open files and threads, and the retired plugin libraries      |
| Draw-time chart      | Bottom left  | The compositor's draw time, a bar for each period it published                                              |
| Compact plugins      | Top left     | The plugins in short                                                                                        |

- **GPU memory** counts the compositor's own memory (targets, scratch, views, staging and the last frame kept for
  capture) and every client's buffers together against the budget. It shows no range when the budget is off.
    - `evicted` is what the compositor gave back from its caches to make room for a client's buffer.
    - `refused` counts the requests it refused for passing a bound.
- **Host GPU** reads the files the driver publishes under `/sys/class/drm`, on the GPU the compositor has open, else on
  the first one that has a busy share. A driver without a file leaves its part out.
- **Leak watch** keeps the compositor's resident memory every 5 seconds while the overlay is shown, and draws the last
  ten minutes. The chart starts below the lowest reading, so a slow climb shows as one. `retired libs` is how many
  plugin libraries that were replaced by a reload are still mapped, added up over the plugins.
- **Plugin thread**: every plugin runs on one thread, so one long turn stalls all of them. The turn is yellow past half
  of the 2 second callback budget and red past it. A plugin's strikes are yellow, and red from 3, which is when the
  plugin host stops the plugin.
- The **Draw-time chart** has a line at the refresh period. A bar is yellow over half of it and red over all of it.

A value is light while it is in its range, and yellow or red out of it:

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
| GPU memory          | past three quarters of the budget                   | past nine tenths of it                 |
| `refused` (memory)  | any                                                 |                                        |
| plugin thread turn  | past half the callback budget                       | past the budget                        |
| plugin strikes      | 1 or 2                                              | 3 or more                              |
| log level           | `WARN`                                              | `ERROR`                                |
| `unresponsive`      |                                                     | the focused window                     |

These ranges have exceptions:

- The fps has no range while the desktop is still (fewer than 10 new frames a second), since few frames are then
  expected.
- The frame time gets 1 % of room over one refresh period. A session that keeps pace has a mean of the period itself,
  give or take the clocks' rounding.
- Missed refreshes count from the moment the output appeared. The session reports totals, not a count per time window.
- CPU has no range. The compositor runs plugins on threads of their own, so its share of one core is not the load of
  the single thread that draws frames.
- Mem, the GPU, the driver, the frames, the output's lines, the configuration file and its revision have no range. Nor
  have the counts, the host GPU, the pointer and keyboard, and the leak watch.

## On hardware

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

It draws with OpenGL ES, or with Vulkan when the `compositor` section sets `renderer "vulkan"`. The software renderer
is refused, because the CPU cannot scan out.

| Variable              | Accepted values               | Default               | Effect                                                     |
| --------------------- | ----------------------------- | --------------------- | ---------------------------------------------------------- |
| `GNOBLIN_DRM_DEVICE`  | A card node, `/dev/dri/cardN` | the default GPU       | The GPU the session drives                                 |
| `GNOBLIN_DRM_MODESET` | `1`                           | unset: no mode change | Allows changing a monitor's mode, which blanks the display |

Changing only a monitor's scale needs no `GNOBLIN_DRM_MODESET`.

## The compositor section

The `compositor` section of `config.kdl` holds the backend, the renderer and the compositor's memory limits. Every
setting in it is read when the compositor starts, so a change applies at the next login. This draws with Vulkan and
gives each client more room:

```kdl
// ~/.config/gnoblin/config.kdl
compositor {
    renderer "vulkan"
    client-memory-limit-mib 4096
    client-surface-limit 8192
}
```

| Setting                   | Accepted values                                | Default | Effect                                                   |
| ------------------------- | ---------------------------------------------- | ------- | -------------------------------------------------------- |
| `backend`                 | `auto`, `nested`, `drm` or `headless`          | `auto`  | Where the session gets its screens and input (see above) |
| `renderer`                | `auto`, `gles`, `vulkan` or `software`         | `auto`  | What draws the compositor's frames                       |
| `user-shaders`            | `true` or `false`                              | `true`  | Whether a plugin may give a window its own shader        |
| `gpu-memory-budget-mib`   | Mebibytes, `0` to `16777216`; `0` turns it off | `6144`  | The most memory the compositor holds for all clients     |
| `client-memory-limit-mib` | Mebibytes, `0` to `16777216`; `0` turns it off | `2048`  | The most buffer memory one client may hold               |
| `client-surface-limit`    | Surfaces, `0` to `1000000`; `0` turns it off   | `4096`  | The most surfaces one client may hold at once            |

The renderers:

| Value      | Effect                                                                                                         |
| ---------- | -------------------------------------------------------------------------------------------------------------- |
| `auto`     | `drm` draws with OpenGL ES; `nested` tries OpenGL ES, then Vulkan, then software; `headless` draws in software |
| `gles`     | OpenGL ES; a session that cannot create it stops at start                                                      |
| `vulkan`   | Vulkan; a session that cannot create it stops at start                                                         |
| `software` | Draws on the CPU and needs no GPU; the hardware backend refuses it                                             |

- A nested session's `auto` uses the GPU the host compositor uses, and draws in software when neither GPU renderer
  starts or the host names no GPU. The log says which renderer it picked, and why each one before it did not start.
- To watch a headless session draw with OpenGL ES or Vulkan in a window, use
  [the developer viewer](#in-a-window-with-the-developer-viewer).
- `user-shaders`: see [Shaders and programs](/guides/shaders-and-programs#when-a-shader-is-not-drawn).
- A client that passes a memory limit is ended: see
  [Troubleshooting](/troubleshooting#an-app-closes-with-out-of-memory-or-protocol-error-2-on-wl-display).

## The visual bell

The bundled `visual-bell` plugin flashes when an application rings the bell. It is off until `config.kdl` has a
`visual-bell` section. This flashes the focused window:

```kdl
// ~/.config/gnoblin/config.kdl
visual-bell type="frame-flash"
```

| Key    | Accepted values                     | Default            | Effect       |
| ------ | ----------------------------------- | ------------------ | ------------ |
| `type` | `fullscreen-flash` or `frame-flash` | `fullscreen-flash` | What flashes |

| Value              | Effect                                                                |
| ------------------ | --------------------------------------------------------------------- |
| `fullscreen-flash` | Every monitor flashes, over every bar and panel                       |
| `frame-flash`      | The focused window flashes; nothing does when no window has the focus |

- A flash is white at half opacity and fades out over 150 ms. With
  [reduced motion](/guides/appearance#light-and-dark) it shows for one frame, with no fade.
- A menu that a bar has open stays above the flash, and nothing flashes while the session is locked.
- `visual-bell true` flashes the whole screen, and `visual-bell false` turns the bell off. The block form
  `visual-bell { type "frame-flash" }` is the same as the line above.
- Saving the section applies it at once.

## Next: shortcuts

[Shortcuts](/guides/shortcuts) binds your own keys to programs, such as a terminal, a screenshot tool or the lock screen.
