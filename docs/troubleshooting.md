# Troubleshooting

Start with the symptom. Keep the exact error and `gnoblinctl version` output when reporting a problem.

## Gnoblin is missing from the login screen

Check that the `gnoblin` package is installed. On Fedora, run:

```sh
rpm -q gnoblin
```

For a source build, install it with `just dist` or `cargo xtask dist install`. The install writes the login entry,
`share/wayland-sessions/gnoblin.desktop`, under its prefix. See [Build from source](/install-source).

## The session returns to the login screen

If the compositor stops on its own, every Wayland app stops with it, and the login screen returns: Gnoblin does not restart the
compositor in place. Log into another session or a text console and read the session's records:

```sh
gnoblinctl log --level WARN --since 10m
journalctl -b --no-pager -g gnoblin
```

`gnoblinctl log` reads `gnoblin.jsonl` in `$XDG_STATE_HOME/gnoblin/log` (see [logs](/gnoblinctl#logs)); the journal
holds what the login manager and the user services printed. Check for a core dump with `coredumpctl list --no-pager | rg gnoblin`,
and keep that output when you report the problem.

If the journal reports a missing Gnoblin library, such as `libgnoblin-core.so.1`, the install is incomplete or the prefix
is not where the session file points. Install again with `cargo xtask dist install --prefix PREFIX`, using the same
`PREFIX` the session file names.

Run `cargo xtask dist-check --prefix PREFIX` to see which file or library is wrong. Do not copy an executable out of `target/` by hand: it finds its libraries beside the build tree and can fail under the
login manager.

GDM logs “Session never registered” when a session ends before it registers.
Gnoblin's login entry sets `X-GDM-SessionRegisters=false`, so GDM's session
wrapper registers the session itself about 10 seconds after it starts.

Check which case applies:

- The session ended within 10 seconds of starting. The warning is expected, and
  reinstalling does not prevent it.
- The session ran longer than 10 seconds. Check that the entry says
  `X-GDM-SessionRegisters=false`, and install again if it does not.
  If the message still appears, include the output of `journalctl -b -u gdm` in
  your bug report.

Gnoblin starts with its embedded configuration before applying `config.kdl`. If `config.kdl` cannot be read, it tries the
last settings it accepted from the file, then keeps the embedded defaults.

A failed load leaves your files unchanged: read the error with `gnoblinctl config validate`, fix the file, and save it again.
See [Reload config.kdl](/guides/configuration-files#reload-config-kdl).

## No bar or wallpaper

The [bundled plugins](/plugins#bundled-plugins) have a launcher on `Super+space` but no bar, dock or wallpaper. Start the programs you want for those, such as Waybar and `swaybg`, with [Autostart](/guides/autostart).

If a program does not start, run its command in a terminal, then read the session's records:

```sh
gnoblinctl log --level WARN --since 10m
journalctl -b --no-pager | rg -i 'gnoblin'
```

## A plugin failed to start or to reload

A plugin that fails to load is `failed`, and the other plugins keep running. Nothing needs the session restarted.

The loader's text names the cause: the library and the reason, or a different ABI version.

- The log has `the plugin NAME did not start, the others run:` and the text, and `gnoblinctl plugin list` shows the plugin
  as `failed` with the same text (`"state": "failed"` and `"error"` with `--json`).
- A failed plugin loads again when its block in `config.kdl` is edited and saved, or when its file changes, such as when
  you rebuild it.

A reload that fails changes nothing: the running generation, its windows, keys and timers carry on, the error is logged once,
and the next change tries again. Anything the failed plugin did outside Gnoblin, such as starting a program or writing a
file, is not undone.

A plugin whose callbacks keep running past the 2 second budget is `degraded`, stopped and started again by itself; see
[Slow plugins](/plugins#slow-plugins). A callback that never returns holds the plugin host thread. Keep callbacks short.

Specific causes:

- **A plugin that uses std or services fails and names a library.** An install without `libgnoblin-std` or
  `libgnoblin-services` runs the plugins that use neither. Install the library the message names.
- **A reload is refused because 32 retired libraries are still mapped.** Native code that may still run is never unloaded,
  so each reload keeps one library mapped. After 32 the generation that serves keeps serving (`gnoblinctl plugin list`
  shows the count under the plugin). Restart `gnoblin` to reload again.
- **The compositor does not reload.** Its core library, ABI version and backends change when `gnoblin` restarts.
- **A plugin fails to load with a panic message.** Build with the default `panic = "unwind"`; a build with
  `panic = "abort"` is refused.
- **A plugin is `missing`.** No file was found for its block. The error lists the directories Gnoblin searched; give the
  block a `path`, or turn the plugin off with `NAME false`.
- **Two files for one plugin in one place.** `libwindow_menu.so` and `window-menu.so` in one directory are the same
  plugin, and the error names both. Remove one.
- **A block with `isolate true` or `command` is `failed`.** Gnoblin runs every plugin in the compositor's process; remove
  the key.

## A call failed with a Fail

A call the library refuses fails with a `gnoblin::Fail`, which carries two things:

- `fail.code()` is the `ErrorCode`, which says why, such as `not_found`, `already_exists` or `read_only`.
  `fail.reason()` is `None` for a bad argument, which has the code `invalid_argument`.
- The target names the object and member, such as `Client#7.close`.

`?` into `gnoblin::Result` keeps both. Match on the code when the reason matters. A callback that panics does not stop the
plugin: the panic is logged and the next event is delivered. The [Reference](/reference) lists the codes.

## My plugin prints nothing

Read the log in one of these ways:

- `gnoblinctl log --follow` (see [Logging](/guides/logging)).
- `gnoblinctl log --plugin NAME` shows only the records about that plugin, its own lines included.
- Start a session from a terminal with a file that turns the plugin on (`GNOBLIN_BACKEND=nested gnoblin --config ./dev.kdl`;
  see [Run it](/write-a-plugin#run-it)): `println!` shows there.

`g.log(&str)` writes a line to the log, and `GNOBLIN_LOG=debug` shows each generation's life.

## `gnoblinctl` cannot connect

`gnoblinctl` connects to `$GNOBLIN_IPC_SOCKET`, or else `$XDG_RUNTIME_DIR/gnoblin/ipc.sock`, and exits 3 naming the path it
tried:

```text
gnoblinctl: cannot-connect: cannot connect to /nonexistent/ipc.sock: No such file or directory (os error 2)
```

1. Run `gnoblinctl ping`. Exit 0 with `pong` means the compositor answered.
2. Check the socket path in the message against the session you mean. Run `gnoblinctl status --json` and read
   `windowControlError` and the active socket path.
3. Exit 4 means the compositor and the client speak different IPC versions. Upgrade the older one.

`gnoblinctl config validate` needs no session. See [`gnoblinctl`](/gnoblinctl) for the exit codes.
Window IDs from `gnoblinctl window list --json` expire when the window closes; list again for a fresh one.

## A network needs a browser sign-in

Open the network's sign-in page in a browser. The NetworkManager secret agent handles Wi-Fi and VPN credential prompts.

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
[Shortcuts](/guides/shortcuts).

## A Wayland client cannot bind a Gnoblin interface

Inspect the registry inside the Gnoblin session, then check the interface's [protocol gate](/reference/wayland-protocols). A change
applies after a config reload; existing client bindings stay connected.

## Blur is invisible

The application or panel must draw a translucent background.
Rule opacity fades text too; it does not replace client background transparency.
See [blur](/guides/window-effects#blur-behind-a-panel-or-popup).

## Gnoblin is slow or stutters after login

Check the scheduling policy of the compositor:

```sh
chrt -p "$(pgrep -x gnoblin | head -n 1)"
```

The policy should be `SCHED_OTHER`. A process tuner such as Ananicy can start Gnoblin as background work. The policy
is then `SCHED_IDLE`, and the session misses its frame and input deadlines.

### Ananicy-cpp rules {#ananicy-cpp-rules}

Gnoblin ships no `ananicy-cpp` rules. Give the `gnoblin` process and the programs it starts a rule of your own that does
not use `SCHED_IDLE`, in `/etc/ananicy.d/`, then run `sudo systemctl restart ananicy-cpp`. Log out and back in, then
check the policy again. To go back to the daemon's defaults, remove the rule.

## An app closes with "out of memory" or "Protocol error 2 on wl_display"

The client passed a memory bound: buffers per client, surfaces per client, or the session budget. The compositor ends only that
client and logs a warn line with area `memory` and the client's pid. Raise the bound that was passed (`0` turns a bound off):

- `compositor.client-memory-limit-mib`: buffers per client.
- `compositor.client-surface-limit`: surfaces per client.
- `compositor.gpu-memory-budget-mib`: everything together (default 6144). It counts every client's live buffers, what the
  renderers hold and what capture keeps.

With only a software Vulkan device (lavapipe), the Vulkan renderer grows about 0.8 MiB per frame, so do not choose it for long
sessions.

## X11 apps closed but Wayland apps kept running

If Xwayland stops on its own, every X11 app closes. The compositor and the Wayland
apps keep running. Start the X11 app again. Xwayland starts again when the first X11
app connects.

Xwayland does not run at login. `pgrep -x Xwayland` prints nothing until you start an
X11 app. This is expected.

If the same X11 app closes each time, run it from a terminal and read its output. If
Xwayland itself keeps stopping, report it with the compositor log:

```sh
gnoblinctl log --limit 40
```

## An X11 app opens at 1 by 1 pixel or never shows

Some X11 toolkits, `xterm` among them, map a window at a placeholder size, then ask for the size they want and wait to be
told they got it. The compositor answers every such request:

- A floating window is granted the size it asks for, and keeps the position the plugins gave it.
- A maximised, fullscreen or tiled window keeps the size the plugins wrote, and the app is told that size.

If an app still stays tiny, the window manager refused its request and logged the reason. Find the line with the window
id:

```sh
gnoblinctl log --level WARN --limit 100
```

## A window opens behind the focused window

A window from an app that is not the focused app can open behind the focused
window, and the compositor sets an attention flag on it. The flag does not
produce a notification by itself.

To let such a window take the focus when it follows your own recent activity, set `focus-new-windows "allow"` in the
[window-management section](/guides/window-management#focus). To bring one forward by hand, run
`gnoblinctl window call ID focus`; `gnoblinctl window list --json` lists the IDs.

### `wl-copy` does not return

When a new window does not take the keyboard focus, `wl-copy` from `wl-clipboard` can block until you stop it. It opens a
small window and waits for keyboard focus before it sets the clipboard. Click the window to give it the focus.

## An app cannot take a screenshot

Portal screenshots capture the entire desktop. Allow the request when asked.
Interactive requests show a confirmation dialog with an **Include pointer**
option, off by default. Cancel returns no image. Region selection, window
selection and the portal's `PickColor` method are not available.

Capture fails while the session is locked or capture is inhibited. Unlock the
session and try again. Check that PipeWire and the Gnoblin portal backend are
running:

```sh
systemctl --user status pipewire xdg-desktop-portal-gnoblin
```

A log that names a screenshot interface other than Gnoblin's means another portal backend is still running. Log out and
back in to start the Gnoblin backend.

For a separate screenshot tool, run it on the privileged socket. Plain `grim` on the ordinary socket fails with no screencopy
global, on purpose:

```sh
WAYLAND_DISPLAY=$GNOBLIN_PRIVILEGED_DISPLAY grim ~/screenshot.png
```

`GNOBLIN_PRIVILEGED_DISPLAY` is set for the programs the session starts, such as a terminal opened from the launcher or a
[shortcut](/guides/shortcuts). A terminal that the session did not start does not have it set.

The variable is a convenience, not a lock. The socket is owner-only, so any
program you run as your user can reach it by its path, with or without the
variable.

## The screen stays locked after the lock screen closes

If the lock client crashes or is killed, Gnoblin keeps the session locked. This
is deliberate: the lock state becomes `failsafe`, and the screen and input stay
locked until a lock client takes over and unlocks.

Check the state from another login, such as a text console or an SSH session:

```sh
export XDG_RUNTIME_DIR=/run/user/$(id -u)
gnoblinctl status
```

`lock_state` reads `failsafe` after a lock client failure.

Start your lock client again. It takes over the lock, and you can unlock it as
usual. For example, with `swaylock`:

```sh
WAYLAND_DISPLAY=wayland-0 swaylock
```

Use the display name from the session, shown by `ls $XDG_RUNTIME_DIR | rg wayland`.
After you unlock, `lock_state` reads `unlocked`.

## Apps reach gnome-keyring instead

Gnoblin cannot stop every route by which another program takes `org.freedesktop.secrets`.
Check these first, in order:

1. The services log names the owner. Look for `org.freedesktop.secrets is already owned by`
   or `held by another program`: another keyring took the name before Gnoblin's started.
   Stop that program, or set `keyring.enabled = false` and use it on purpose.
2. The `autostart` plugin refuses an entry that starts `gnome-keyring-daemon` while the keyring
   is on, and logs a message naming the entry and its line. A shell string that hides the
   daemon in one word is not caught.
3. Not caught by Gnoblin: PAM `pam_gnome_keyring`, the D-Bus activation file that gnome-keyring
   installs, and gnome-keyring's systemd user units. Remove or mask them yourself. The full
   list, and what was tested, is in [Desktop services](/guides/desktop-services).

```sh
journalctl -b --no-pager | rg 'held by another program|already owned by|gnome-keyring'
```

## Read the logs

```sh
journalctl -b --since '10 minutes ago' --no-pager | rg 'gnoblin-config|gnoblin-shader'
```

Restore a saved working config and reload to undo file changes. This does not
undo launched processes or persistent GSettings values.
