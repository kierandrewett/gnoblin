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

If the journal reports a missing Gnoblin library, the install is incomplete or the prefix is not where the session file
points. Install again with `cargo xtask dist install --prefix PREFIX`, using the same `PREFIX` the session file names.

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

If no `config.toml` exists, the session runs on the defaults. If the file cannot be read, Gnoblin tries the last accepted
settings, then keeps the defaults if those also fail. A failed load leaves your file unchanged: read the error with
`gnoblinctl log --level WARN`, fix the file, and run `gnoblinctl config reload`. See
[A config edit does nothing](#a-config-edit-does-nothing).

## No bar, dock or launcher

Gnoblin does not include a bar, dock or launcher. [Choose a shell](/choose-a-shell) if you have not already.

If you chose one and it does not appear, check that it is in your `config.toml` and that it starts:

```sh
gnoblinctl config validate ~/.config/gnoblin/config.toml
gnoblinctl log --level WARN --since 10m
```

A bar or launcher that uses layer-shell is offered that protocol only when Gnoblin starts it, so run it from an `[autostart]`
entry or a shortcut and not from a terminal outside the session. See [Autostart](/guides/autostart).

## A config edit does nothing

```sh
gnoblinctl config validate ~/.config/gnoblin/config.toml
gnoblinctl config reload
```

`validate` names each problem with the place in the file and the values the setting accepts. A section that holds a problem is
dropped, and the rest is kept, so a typo in one table does not stop the others. Then check:

- Does the reload print `restart required` for the setting? The program that reads it does so once, at start, so the change
  takes effect in the next session. [Configuration files](/guides/configuration-files#check-and-reload) has the details.
- Is the key spelled as the guide spells it? Key names use dashes, such as `focus-mode`, and a misspelt key is reported as
  unknown.
- Did you edit the file in the config directory the session reads? It is `$XDG_CONFIG_HOME/gnoblin`, or `~/.config/gnoblin`.

## A shortcut fails

Run its command in a terminal. Check that the executable is on PATH.
Command arguments do not expand `~`, `$HOME` or pipes: see [Commands and shell syntax](/guides/shortcuts#commands-and-shell-syntax).

Check for another shortcut on the same chord: the compositor refuses the whole set when two share one, and
`gnoblinctl config reload` reports it. See [Two shortcuts on one chord](/guides/shortcuts#two-shortcuts-on-one-chord).

## `gnoblinctl` cannot connect

`gnoblinctl` connects to `$GNOBLIN_IPC_SOCKET`, or else `$XDG_RUNTIME_DIR/gnoblin/ipc.sock`, and exits 3 naming the path it
tried:

```text
gnoblinctl: cannot-connect: cannot connect to /nonexistent/ipc.sock: No such file or directory (os error 2)
```

1. Run `gnoblinctl ping`. Exit 0 with `pong` means the compositor answered.
2. Check the socket path in the message against the session you mean.
3. Exit 4 means the compositor and the client speak different IPC versions. Upgrade the older one.

`gnoblinctl config validate` needs no session. See [`gnoblinctl`](/gnoblinctl) for the exit codes. Window IDs from
`gnoblinctl window list --json` expire when the window closes; list again for a fresh one.

## A network needs a browser sign-in

Open the network's sign-in page in a browser. The NetworkManager secret agent handles Wi-Fi and VPN credential prompts.

## A Wayland client cannot bind a Gnoblin interface

Inspect the registry inside the Gnoblin session with a registry tool such as `wayland-info`, then check the interface's access
on the [Wayland protocols](/wayland-protocols) page. A setting in `[protocols]` takes effect in the next session.

## Blur is invisible

The application or panel must draw a translucent background and ask for blur with the `ext-background-effect-v1` protocol. See
[blur](/guides/appearance#blur-behind-a-panel-or-popup).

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

```toml
# ~/.config/gnoblin/config.toml

[compositor]
client-memory-limit-mib = 4096   # was 2048
```

These are read when the session starts. With only a software Vulkan device (lavapipe), the Vulkan renderer grows about 0.8 MiB
per frame, so do not choose it for long sessions.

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
told they got it. The compositor answers every such request. If an app still stays tiny, the window manager refused its
request and logged the reason. Find the line with the window id:

```sh
gnoblinctl log --level WARN --limit 100
```

## A window opens behind the focused window

A window from an app that is not the focused app can open behind the focused window, and the compositor sets an attention flag
on it. Check the windows with `gnoblinctl window list --json`; a hidden window has `"focused": false`. To let new windows take
the focus, set `focus-new-windows = "allow"`: see [Focus](/guides/window-behaviour#focus).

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

A log that mentions `org.gnome.Shell.Screenshot` means another portal backend is
still running. Log out and back in to start the Gnoblin backend.

For a separate screenshot tool, run it on the privileged socket. Plain `grim` on the
ordinary socket fails with no screencopy global, on purpose:

```sh
WAYLAND_DISPLAY=$GNOBLIN_PRIVILEGED_DISPLAY grim ~/screenshot.png
```

`GNOBLIN_PRIVILEGED_DISPLAY` is set for the programs the session starts. A terminal that the
session did not start does not have it set, so run the command from a program the session started, such as a terminal opened
from a shortcut.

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
2. An autostart entry that starts `gnome-keyring-daemon` is refused at load while the keyring
   is on, with a message naming the entry. A shell string that hides the daemon in one word
   is not caught.
3. Not caught by Gnoblin: PAM `pam_gnome_keyring`, the D-Bus activation file that gnome-keyring
   installs, and gnome-keyring's systemd user units. Remove or mask them yourself. The full
   list, and what was tested, is in [Desktop services](/guides/desktop-services).

```sh
journalctl -b --no-pager | rg 'held by another program|already owned by|gnome-keyring'
```

## Read the logs

```sh
gnoblinctl log --level WARN --since 10m
journalctl -b --since '10 minutes ago' --no-pager | rg 'gnoblin'
```

[Logging](/guides/logging) says how to choose what is logged. To undo a settings change, restore a saved working
`config.toml` and reload. A reload does not undo programs that were already launched.
