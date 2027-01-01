# Troubleshooting

Start with the symptom. Keep the exact error and the output of `gnoblinctl version` when you report a problem; see
[Get help](#get-help).

## Gnoblin is missing from the login screen

Check that the `gnoblin` package is installed:

```sh
rpm -q gnoblin          # Fedora and openSUSE
dpkg -s gnoblin         # Debian
pacman -Q gnoblin       # Arch Linux
apk info -e gnoblin     # Alpine
```

For a source build, install it with `just dist` or `cargo xtask dist install`. The install writes the login entry,
`share/wayland-sessions/gnoblin.desktop`, under its prefix. See [Build from source](/install-source#login-session).

## The session returns to the login screen

If the compositor stops on its own, every Wayland app stops with it, and the login screen returns: Gnoblin does not restart the
compositor in place. Log into another session or a text console and read the session's records:

```sh
gnoblinctl log --level WARN --since 10m
journalctl -b --no-pager -g gnoblin
```

`gnoblinctl log` reads the session's own log file; see [Logging](/guides/logging). The journal holds what the login
manager and the user services printed. Check for a core dump with `coredumpctl list --no-pager | rg gnoblin`, and keep
that output when you report the problem.

If the journal reports a missing Gnoblin library, such as `libgnoblin-core.so.1`, the install is incomplete or the prefix
is not where the session file points. Install again with `cargo xtask dist install --prefix PREFIX`, using the same
`PREFIX` the session file names.

Run `cargo xtask dist-check --prefix PREFIX` to see which file or library is wrong. Do not copy an executable out of
`target/` by hand: it finds its libraries beside the build tree and can fail under the login manager.

GDM logs "Session never registered" when a session ends before it registers. Gnoblin's login entry sets
`X-GDM-SessionRegisters=false`, so GDM's session wrapper registers the session itself shortly after it starts.

Check which case applies:

- The session ended right after it started. The warning is expected, and reinstalling does not prevent it.
- The session ran for longer. Check that the entry says `X-GDM-SessionRegisters=false`, and install again if
  it does not. If the message still appears, include the output of `journalctl -b -u gdm` in your bug report.

## The screen is black after login

That is the first session: the [bundled plugins](/plugins#bundled-plugins) draw no bar, dock or wallpaper. Press
`Super+space` to open the launcher, type a program's name, such as `foot`, and press Return.
[Your first session](/first-session) has the keys to know.

Start a bar and a wallpaper, such as Waybar and `swaybg`, with [Autostart](/guides/autostart). If a program does not
start, run its command in a terminal, then read the session's records:

```sh
gnoblinctl log --level WARN --since 10m
journalctl -b --no-pager | rg -i 'gnoblin'
```

## A config edit does nothing

```sh
gnoblinctl config validate
gnoblinctl config reload
```

`validate` names the file, line and column of each problem. `reload` reads `config.kdl` again and prints a note for each
setting it accepted but cannot apply now. Then check:

- Is the setting read only when the session or a service starts? The note says so, and the change applies at the next
  login. See [Reload config.kdl](/guides/configuration-files#reload-config-kdl).
- Did an `include` name a file that is not there?
- Did a section fail to validate? A running session keeps that section's last accepted value, and the note names the line.

A file that cannot be read changes nothing: the session keeps the last settings it accepted. Fix the file and save it
again.

## The bundled keys disappeared

Each key belongs to a [bundled plugin](/plugins#bundled-plugins). Run `gnoblinctl plugin list`:

- A plugin that is `disabled` was turned off by a `NAME false` line or an `enabled false` in `config.kdl`. Remove it and save.
- A plugin that is `failed`, `missing` or `degraded` shows the reason at the end of its row.
- A file of your own with a bundled plugin's name, such as `~/.config/gnoblin/plugins/launcher.so`, replaces the bundled
  plugin. Its row shows the `user` or `installed` source; remove or rename the file.

## A shortcut fails

Run its command in a terminal. Check that the executable is on PATH. A command is run directly, with no shell, so its
arguments do not expand `~`, `$HOME` or pipes; use `command "sh" "-c" "..."` for those.

Check for another shortcut on the same chord: a chord is bound once, and the second is refused. See
[When a shortcut is refused](/guides/shortcuts#when-a-shortcut-is-refused).

## A plugin failed to start or to reload

A plugin that fails to load is `failed`, and the other plugins keep running. Nothing needs the session restarted.

- `gnoblinctl plugin list` shows the plugin as `failed`, with the reason at the end of its row.
- The log has `the plugin NAME did not start, the others run:` and the same reason.
- A failed plugin loads again when you edit and save its block in `config.kdl`, or when its file changes, such as when you
  rebuild it.

A reload that fails changes nothing: the running generation, its windows, keys and timers carry on, and the next change
tries again. Anything the failed plugin did outside Gnoblin, such as starting a program or writing a file, is not undone.

A plugin that is too slow is `degraded`, stopped and started again by itself; see [Slow plugins](/plugins#slow-plugins).

Specific causes:

- **A plugin fails and names a library.** An install without `libgnoblin-std` or `libgnoblin-services` runs only the
  plugins that use neither. Install the library the message names.
- **A plugin names a different ABI version.** It was built against another Gnoblin release. Install a build of the plugin
  that matches your Gnoblin.
- **A load is refused because too many retired libraries are still mapped.** A retired plugin's library is unmapped once the
  plugin has nothing left running. Past the limit, a plugin that stops cannot load again, and the running generation keeps
  serving. [What keeps a retired library mapped](/write-a-plugin#what-keeps-a-retired-library-mapped) names the causes. Log
  out and back in to load it again.
- **A plugin is `missing`.** No file was found for its block. The error lists the directories Gnoblin searched; give the
  block a `path`, or turn the plugin off with `NAME false`.
- **Two files for one plugin in one place.** `libwindow_menu.so` and `window-menu.so` in one directory are the same
  plugin, and the error names both. Remove one.
- **No `.so` after `cargo build`:** the crate's `Cargo.toml` lacks `crate-type = ["cdylib"]` under `[lib]`, so Cargo
  writes a Rust library that Gnoblin cannot load. Add the line and build again.
- **"not a gnoblin plugin":** the library exports no `gnoplugin_entry_v1`. Build it with the `gnoblin` crate and mark the
  entry function with `#[gnoblin::main]`.

If you wrote the plugin, [When a call fails](/write-a-plugin#when-a-call-fails) and
[Read your plugin's log](/write-a-plugin#read-your-plugin-s-log) help you find the cause.

## `gnoblinctl` cannot connect

`gnoblinctl` connects to `$GNOBLIN_IPC_SOCKET`, or else `$XDG_RUNTIME_DIR/gnoblin/ipc.sock`, and exits 3 naming the path it
tried:

```text
gnoblinctl: cannot-connect: cannot connect to /nonexistent/ipc.sock: No such file or directory (os error 2)
```

1. Run `gnoblinctl ping`. Exit 0 with `pong` means the compositor answered.
2. Check the socket path in the message against the session you mean. From a text console or over SSH, run
   `export XDG_RUNTIME_DIR=/run/user/$(id -u)` first.
3. Exit 4 means the compositor and the client speak different IPC versions. Upgrade the older one.

`gnoblinctl config validate` needs no session. [Exit codes](/gnoblinctl#exit-codes) lists what each code means.

## A window opens behind the focused window

A window from an app that is not the focused app can open behind the focused window, and the compositor sets an attention
flag on it. The flag does not produce a notification by itself.

To let such a window take the focus when it follows your own recent activity, set `focus-new-windows "allow"` in the
[window-state block](/guides/window-management#focus). To bring one forward by hand, run
`gnoblinctl window call ID focus`; `gnoblinctl window list` lists the IDs.

### `wl-copy` does not return

When a new window does not take the keyboard focus, `wl-copy` from `wl-clipboard` can block until you stop it. It opens a
small window and waits for keyboard focus before it sets the clipboard. Click the window to give it the focus.

## X11 apps closed but Wayland apps kept running

If Xwayland stops on its own, every X11 app closes. The compositor and the Wayland apps keep running. Start the X11 app
again: Xwayland starts again when the first X11 app connects.

Xwayland does not run at login. `pgrep -x Xwayland` prints nothing until you start an X11 app.

If the same X11 app closes each time, run it from a terminal and read its output. If Xwayland itself keeps stopping,
report it with the compositor log:

```sh
gnoblinctl log --limit 40
```

## An X11 app opens at 1 by 1 pixel or never shows

Some X11 toolkits, `xterm` among them, map a window at a placeholder size, then ask for the size they want and wait to be
told they got it. The compositor answers every such request:

- A floating window is granted the size it asks for, and keeps the position the plugins gave it.
- A maximised, fullscreen or tiled window keeps the size the plugins wrote, and the app is told that size.

If an app still stays tiny, the request was refused and the reason logged. Find the line with the window id:

```sh
gnoblinctl log --level WARN --limit 100
```

[X11 apps](/guides/x11-apps) has the settings for X11 apps.

## An app cannot take a screenshot

Portal screenshots capture the entire desktop. Allow the request when asked. Interactive requests show a confirmation
dialog with an **Include pointer** option, off by default. Cancel returns no image. Region selection, window selection and
the portal's `PickColor` method are not available.

Capture fails while the session is locked or capture is inhibited. Unlock the session and try again. Check that PipeWire
and the Gnoblin portal backend are running:

```sh
systemctl --user status pipewire xdg-desktop-portal-gnoblin
```

A log that names a screenshot interface other than Gnoblin's means another portal backend is still running. Log out and
back in to start the Gnoblin backend.

A separate screenshot tool such as `grim` works in the session. Run it from a terminal:

```sh
grim ~/screenshot.png
```

Every program on `WAYLAND_DISPLAY` can capture the screen. A Flatpak app cannot, because it runs in a sandbox; it uses
the screenshot portal instead.

## Apps cannot reach Gnoblin's keyring

Another program took `org.freedesktop.secrets` before Gnoblin's keyring did. Find which one:

```sh
journalctl -b --no-pager | rg 'held by another program|already owned by'
```

::: details If the other program is gnome-keyring

[Apps reach gnome-keyring instead](/guides/desktop-services#apps-reach-gnome-keyring-instead) lists every way
gnome-keyring starts and how to stop each one. To use it on purpose, turn Gnoblin's keyring off with
`keyring { enabled false }` in `config.kdl`.

:::

## A Wi-Fi network asks for a password

Gnoblin does not ask for network passwords. Connect from a terminal with `nmcli --ask device wifi connect NAME`, or start a
NetworkManager agent such as `nm-applet` with [Autostart](/guides/autostart). For a network with a sign-in page, open
that page in a browser.

## Gnoblin is slow or stutters after login

Check the scheduling policy of the compositor:

```sh
chrt -p "$(pgrep -x gnoblin | head -n 1)"
```

The policy should be `SCHED_OTHER`. A process tuner such as Ananicy can start Gnoblin as background work. The policy
is then `SCHED_IDLE`, and the session misses its frame and input deadlines.

### Ananicy-cpp rules {#ananicy-cpp-rules}

Give the `gnoblin` process and the programs it starts a rule of your own that does
not use `SCHED_IDLE`, in `/etc/ananicy.d/`, then run `sudo systemctl restart ananicy-cpp`. Log out and back in, then
check the policy again. To go back to the daemon's defaults, remove the rule.

## An app closes with "out of memory" or "Protocol error 2 on wl_display"

The client passed a memory bound: buffers per client, surfaces per client, or the session budget. The compositor ends only that
client and logs a warn line with area `memory` and the client's pid. Raise the bound that was passed (`0` turns a bound off):

- `compositor.client-memory-limit-mib`: buffers per client.
- `compositor.client-surface-limit`: surfaces per client.
- `compositor.gpu-memory-budget-mib`: everything together. It counts every client's live buffers, what the renderers hold
  and what capture keeps.

[The compositor section](/starting-gnoblin#the-compositor-section) has the defaults. On a machine with only a software
Vulkan device, such as lavapipe, do not choose the Vulkan renderer for long sessions: its memory grows with every frame.

## The screen stays locked after the lock screen closes

If the lock client crashes or is killed, Gnoblin keeps the session locked. This is deliberate: the screen and input stay
locked until a lock client takes over and unlocks.

Check the state from another login, such as a text console or an SSH session:

```sh
export XDG_RUNTIME_DIR=/run/user/$(id -u)
gnoblinctl status
```

`lock` reads `locked`. Start your lock client again. It takes over the lock, and you can unlock it as usual. For example,
with `swaylock`:

```sh
WAYLAND_DISPLAY=wayland-0 swaylock
```

Use the display name from the session, shown by `ls $XDG_RUNTIME_DIR | rg wayland`. After you unlock, `lock` reads
`unlocked`. With no lock client at all, end the session as
[Without a lock screen](/guides/lock-screen#without-a-lock-screen) describes.

## Blur is invisible

The application or panel must draw a translucent background. A window's opacity fades its text too; it does not replace a
transparent background drawn by the app. See [Blur behind a panel or popup](/guides/blur-and-layer-rules#blur-behind-a-panel-or-popup).

## A Wayland client cannot bind a Gnoblin interface

Inspect the registry inside the Gnoblin session, then check the interface's [protocol gate](/reference/wayland-protocols).
A change applies after a config reload; existing client bindings stay connected.

## Get help

Search the [open issues](https://github.com/kierandrewett/gnoblin/issues) for your symptom. If no issue matches, open a new
one with:

- What you did, what you expected and what happened.
- The output of `gnoblinctl version`, or `gnoblin --version` when no session runs.
- The warnings from the session's log: `gnoblinctl log --level WARN --since 10m`.
- Your `config.kdl`, with anything private removed.
