# Start Gnoblin

`gnoblin` starts the session: the compositor and the shell. At the login screen, choose **Gnoblin** in the session menu. From
a terminal, run:

```sh
gnoblin                          # the shell Gnoblin finds
gnoblin ./libmyshell.so          # this file
gnoblin --shell tiler            # the installed shell called tiler
gnoblin --list-shells            # every shell Gnoblin can see, and the one that would run
```

Gnoblin picks the shell once, before anything starts, from a fixed list of places. A session never starts without a shell: if
there is none, or the choice is not clear, `gnoblin` says why and exits before the compositor opens a blank screen.

## The command line

```text
gnoblin [--shell NAME] [--watch] [--isolate] [--list-shells] [PATH]
```

- `PATH` is a file or a directory, always written as a path: `./myshell.so` and `shell.py` both work. It is a native
  library (`libmyshell.so`), a Python, JavaScript or TypeScript file, a directory that holds a `shell.<ext>`, or a launcher
  file (`tiler.toml`, see [Installed shells](#installed-shells)).
- `--shell NAME` is always a name: an installed shell. A path and a name together are a usage error (exit 2).
- `--watch` reloads the shell when it changes. With no `PATH` it watches the shell Gnoblin finds.
- `--isolate` runs the shell in a process of its own. See [Isolate the shell](#isolate-the-shell).
- `--list-shells` prints the table under [See what Gnoblin sees](#see-what-gnoblin-sees) and exits 0. It cannot be combined
  with `--watch` or `--isolate`.

A word with no `/` that is not a file is an error that asks whether you meant `--shell`:

```text
gnoblin: tiler: no such file (from the command line).
Did you mean --shell tiler?    (a path needs a `/`, as in ./tiler)
```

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

To draw none, set `nested-decorations` in the `compositor` section of [config.kdl](/guides/configuration-files). Sway answers
server-side; GNOME offers no `xdg-decoration`, so Gnoblin draws its own there.

```kdl
// ~/.config/gnoblin/config.kdl
compositor {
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

It draws with OpenGL ES, or with Vulkan when the `compositor` section of `config.kdl` sets `renderer "vulkan"`. The software
renderer is refused, because the CPU cannot scan out.

```kdl
// ~/.config/gnoblin/config.kdl
compositor {
    // gles is the default; vulkan is the other renderer that can scan out.
    renderer "vulkan"
}
```

- To drive a GPU other than the default, set `GNOBLIN_DRM_DEVICE=/dev/dri/cardN`.
- Changing a monitor's mode is refused until the session starts with `GNOBLIN_DRM_MODESET=1`: a mode change blanks a real
  display and has only been tested without one. Changing only the scale needs no switch.

## Where the shell comes from

The first place in this list that gives exactly one shell wins.

| Tier | Source                                                                                             | What it names                                                     |
| ---- | -------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------- |
| 1    | The command line: `PATH`, or `--shell NAME`                                                        | The path as given, or the installed shell of that name.           |
| 2    | `GNOBLIN_SHELL`                                                                                    | A path when the value has a `/`, else a name. Empty is ignored.   |
| 3    | `plugins` in `$XDG_CONFIG_HOME/gnoblin/config.kdl`                                                 | An entry that names an installed shell, or `shell path="..."`.    |
| 4    | `shell.so`, `shell.py`, `shell.js`, `shell.mjs`, `shell.ts` or `shell.mts` in the config directory | The file that is there.                                           |
| 5    | `$XDG_DATA_HOME/gnoblin/shells/`                                                                   | An [installed shell](#installed-shells).                          |
| 6    | `gnoblin/shells/` in each `$XDG_DATA_DIRS` entry                                                   | An installed shell. The first directory that has one decides.     |
| 7    | `<prefix>/share/gnoblin/default-shell/`                                                            | The shell a fresh install runs.                                   |

The config directory is `$XDG_CONFIG_HOME/gnoblin` when that is an absolute path, else `~/.config/gnoblin`. Without the XDG
variables, tier 5 is `~/.local/share/gnoblin/shells/`, and tier 6 is `/usr/local/share/gnoblin/shells/` then
`/usr/share/gnoblin/shells/`. A relative entry in any of the variables is ignored.

- **A request that cannot be met is an error, never a fall-through.** If tier 1, 2 or 3 names a shell that is not there,
  Gnoblin stops.
- **A tier with nothing in it is skipped.**
- **Equals are not ranked.** Two shells in one tier are an error that lists them. Inside a `shells/` directory (tiers 5 to 7)
  a shell named `default` wins over the others.

A name is looked up in tiers 5, 6 and 7, in that order. To pick one, use whichever place suits you:

```sh
GNOBLIN_SHELL=$HOME/dev/tiler/shell.py gnoblin          # tier 2: a path, with a /
GNOBLIN_SHELL=tiler gnoblin                              # tier 2: a name
cp tiler.py ~/.config/gnoblin/shell.py                   # tier 4: a file in the config directory
cp tiler.ts ~/.local/share/gnoblin/shells/tiler.ts       # tier 5: installed for your user
gnoblin --shell tiler
```

`/usr/share/gnoblin/shells/` or any other `$XDG_DATA_DIRS` entry holds a system-wide shell (tier 6); a package ships its shell
there. Tier 7 is the packaged default, described under [The packaged default](#the-packaged-default).

### config.kdl

Set a default once, in the `plugins` block of [config.kdl](/guides/configuration-files):

```kdl
// ~/.config/gnoblin/config.kdl
plugins {
    // An entry that names an installed shell makes that shell the default.
    tiler
}
```

Or point at a shell file instead of naming one:

```kdl
// ~/.config/gnoblin/config.kdl
// Run the shell in its own process, whichever tier chose it.
plugins isolate=#true {
    // The path is absolute, ~/..., or relative to the directory of this file.
    // It wins over a name.
    shell path="~/dev/tiler/shell.ts"
}
```

| Entry                  | Accepted values                                           | Effect                                                          |
| ---------------------- | --------------------------------------------------------- | --------------------------------------------------------------- |
| `NAME`                 | The name of an installed shell                            | Names the shell to run. Tier 3.                                 |
| `shell path="..."`     | An absolute path, `~/...`, or a path relative to the file | The shell to run. Tier 3. It wins over a name.                  |
| `isolate=#true`        | `#true` or `#false`, on the `plugins` block               | Runs the shell in its own process, whichever tier chose it.     |
| `shell isolate=#false` | `#true` or `#false`, on the `shell` entry                 | Overrides the block's `isolate` for the shell.                  |

The first entry, in load order, that names an installed shell is the default. Three kinds of entry are never the shell:

- a stock plugin's name;
- an entry with its own `path` or `command`;
- a name that matches no installed shell. It is an ordinary plugin, not an error.

The language of a shell file is detected from its extension.

`include` lines and globs work here as in the rest of the file. A `config.kdl` that does not parse, or a bad `plugins` block,
ends the start when the lookup reaches tier 3, with `file:line:column: message` lines. It is only a warning when a higher tier
chose the shell.

### Installed shells

In a `shells/` directory a shell is one of:

- a module file: `tiler.so`, `tiler.py`, `tiler.js`, `tiler.mjs`, `tiler.ts` or `tiler.mts`;
- a directory `tiler/` that holds a `shell.<ext>`, for a shell of several files;
- a link to either;
- a launcher file, `tiler.toml`: a few lines that point at a shell without copying it.

A launcher file sets exactly one of `module` and `path`:

| Key           | Accepted values                                               | Effect                                                                 |
| ------------- | ------------------------------------------------------------- | ---------------------------------------------------------------------- |
| `module`      | A path relative to `<libdir>/gnoblin/shells/`                 | A native shell library. Correct on every architecture.                 |
| `path`        | An absolute path, `~/...`, or a path relative to the launcher | A script or a library anywhere on disk.                                |
| `language`    | `native`, `python`, `js`, `ts`, or a runtime's name           | Overrides detection. A file that begins with the ELF header is native. |
| `description` | Any text                                                      | A note for people reading the file.                                    |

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
NAME     TIER  LANGUAGE  DEFAULT  LOCATION
tiler    5     native    yes      /home/me/.local/share/gnoblin/shells/tiler.toml -> /opt/tiler/libtiler.so
lines    6     python             /usr/share/gnoblin/shells/lines.py
default  7     ts                 /usr/share/gnoblin/default-shell/shell.ts  (packaged)
```

One row for each shell in every place, in the order Gnoblin looks:

- `yes` in the `DEFAULT` column marks the shell that would run now. `shadowed` marks one that an earlier tier hides.
- A launcher shows its target after `->`. One that cannot be used ends in `[unusable: ...]` with the reason, and is refused if
  you choose it.

`gnoblinctl shell list` prints the same table and needs no session.

## When Gnoblin cannot choose

With nothing installed and no packaged default, Gnoblin says where it looked and what to do, exits 1 and starts nothing:

```text
gnoblin: no shell found.

Looked in this order:
  1. command line            not given
  2. GNOBLIN_SHELL           not set
  3. /home/me/.config/gnoblin/config.kdl   missing
  4. /home/me/.config/gnoblin/shell.{so,py,js,mjs,ts,mts}   none present
  5. /home/me/.local/share/gnoblin/shells/  missing
  6. /usr/local/share/gnoblin/shells/  missing;  /usr/share/gnoblin/shells/  missing
  7. /usr/share/gnoblin/default-shell/shell.*   not installed

Run a shell directly:     gnoblin ./myshell.so
Pick an installed shell:  gnoblin --shell NAME    (gnoblin --list-shells)
Set a default:            plugins { NAME }  in /home/me/.config/gnoblin/config.kdl
```

Several equal shells in one tier, such as a `shell.py` and a `shell.ts` in the config directory, print the same block under
`gnoblin: several shells are equally preferred:` with each candidate and its language. The tier that holds them says how
many, and later tiers say `not reached`.

Choose one of three remedies: run one by path, pick one by name, or name a default in `config.kdl`.

A name that is not installed says so, offers the nearest installed name when one is within two edits, and lists what is
installed and where Gnoblin looked. The first line ends with where the name came from: `(from the command line)`,
`(from GNOBLIN_SHELL)` or ``(from `plugins` in /home/me/.config/gnoblin/config.kdl)``. A path that does not exist is its own
error (`gnoblin: ./nothere.so: no such file (from the command line).`).

A shell that is found and cannot load prints the loader's own reason: the `dlopen` message for a missing library, both
versions for a different ABI, `file:line:column` for a script that throws. The session then runs on with the compositor's own
window management, and the failure is neither quiet nor final: see
[Troubleshooting](/troubleshooting#the-shell-failed-to-start-or-to-reload).

## Reload and isolate

A shell is replaced while it runs. Windows stay open, and a shell's kept state and running programs carry over. A reload that
cannot take over leaves the running shell serving.

- A script reloads when you save it or a file it imports.
- A native library reloads with `gnoblin --watch`.
- Any shell reloads on request with `gnoblinctl shell reload`.

See [Write your first shell](/write-your-first-shell#reload-while-it-runs) for what a reload keeps.

`gnoblinctl shell watch [PATH]` reloads the running shell each time `PATH` (default: the shell Gnoblin finds) is rebuilt, until
you interrupt it; `--once` exits after the first reload. From a Gnoblin checkout, `cargo xtask watch-shell PROJECT` rebuilds a
Rust project on each source change, so `--watch` reloads it.

### Isolate the shell

By default the shell runs in the compositor's process, on a thread of its own. A shell that misbehaves cannot stall the
compositor: a callback that never returns costs the shell its own events, and the lock screen falls back to the compositor's
built-in card. A crash in native shell code, though, takes the process with it.

With `gnoblin --isolate`, or `isolate=#true` on the `plugins` block of `config.kdl`, the shell runs as a child of the
session instead, over the compositor's socket. The guardian restarts it with a back-off if it dies, and a segfault in shell
code is the shell's alone.

`gnoblinctl shell reload` reaches only a shell in the compositor's process. An isolated shell reloads with `--watch`.

## The packaged default

A fresh install runs `<prefix>/share/gnoblin/default-shell/shell.ts`, the stock desktop as a shell you can read. It is only the
last tier: any shell of your own runs instead. `gnoblinctl config init` writes it as your own file (see
[Write your first shell](/write-your-first-shell#start-from-the-full-default)). It is not a bare shell:

- four floating workspaces, `1` to `4`, shown with `Super+1` to `Super+9` (a slide of a quarter of a second; a key with no
  workspace does nothing), and `Super+Left` and `Super+Right` to move between the columns of a strip workspace;
- `Super` and a left drag moves a window, and `Super` and a right drag resizes it from the nearest corner;
- a three-finger swipe slides between workspaces;
- the volume, microphone and media keys, through `wpctl` and `playerctl`;
- a titlebar on every window, with a window menu on a right click or `Alt+Space`;
- an alert with Wait and Force quit for a window that stops answering;
- a window that asks to be maximised, minimised or made fullscreen gets it;
- the keyboard focus follows a click, the pointer or a new window, as the seat's focus settings say;
- `Super+space` opens a launcher entry that starts what you type.

It has no wallpaper and no bar. A shell file replaces it entirely: what the file leaves out is gone.

## If the shell does not appear

After startup, Gnoblin waits briefly for shell activity. A mapped top or overlay layer surface counts; a bottom-layer wallpaper
does not. If none appears while the session is unlocked, a recovery panel offers to:

- open your shell file in `~/.config/gnoblin/` (`shell.ts`, `shell.py` or the Rust library);
- launch a terminal, if one is installed;
- open this documentation.

If no configuration exists, the panel writes the starter configuration to that path and never replaces an existing file.
Press Escape or choose Dismiss to hide it. It returns if shell readiness changes and the shell later disappears, and stays
hidden while the session is locked.

If the panel does not appear, switch to another session or a text console and read the logs. See
[Troubleshooting](/troubleshooting#no-bar-dock-or-launcher).

Gnoblin paints a solid black background behind desktop surfaces so areas uncovered while windows move are repainted. It is not a
wallpaper client: use `swaybg` or the wallpaper client your shell manages, whose layer surface sits above the black.
