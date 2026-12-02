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

If no configuration exists, the session runs the stock configuration. `gnoblinctl config init` writes a starter, `shell.ts`
by default, or `shell.py` or a Rust project with `--language python` or `--language rust`, and never replaces an existing file.

Gnoblin starts with its embedded configuration before applying the user configuration. If loading the shell file or the
native settings fails, it tries the last accepted settings, then keeps embedded defaults if those also fail.

A failed load leaves your files unchanged: read the error with `gnoblinctl log --level WARN`, fix the file, and run
`gnoblinctl config reload`. See [The packaged default](/starting-gnoblin#the-packaged-default) and
[The shell failed to start or to reload](#the-shell-failed-to-start-or-to-reload).

## No bar, dock or launcher

Gnoblin does not include a bar, dock or launcher. [Choose a shell](/choose-a-shell) if you have not already.

If the shell does not start, read why:

```sh
gnoblinctl log --level WARN --since 10m
journalctl -b --no-pager | rg -i 'gnoblin'
```

## The shell failed to start or to reload

A shell that fails to load when the session starts is a failed start. The session runs without a shell, on the compositor's
own window management, until the file is fixed. Nothing needs the session restarted.

The loader's text names the cause: the file, line and column in your own `.ts` or `.py` coordinates, the library and reason
for a Rust shell, or a different ABI version.

- The guardian logs `the shell failed to start:` and the text, and `gnoblinctl shell status` prints `state: failed` with the
  same text (`"state": "failed"` and `"error"` with `--json`).
- Saving the file loads it. A native library loads when it is rebuilt with `gnoblin --watch` running. Any shell loads on
  request with `gnoblinctl shell reload`, which exits 1 with the new text while it still fails.
- A shell started with `--isolate` exits with the failure, and the guardian restarts it under its back-off.

A reload that fails changes nothing: the running generation, its windows, keys and timers carry on, the error is logged once,
and the next change tries again. Anything the failed file did outside Gnoblin, such as starting a program or writing a file,
is not undone. A runaway script is interrupted at its budget and reported the same way.

Specific causes:

- **A `.ts`, `.js` or `.py` shell is refused with a library name.** The runtime for that language is a library,
  `libgnoblin-runtime-js.so` or `libgnoblin-runtime-python.so`, in `<libdir>/gnoblin/`. Without it the file is refused with
  the library's name and the directories searched. Install the runtime package, or set `GNOBLIN_RUNTIME_DIR` to a directory
  to look in first.
- **A Python shell fails to start.** It needs a system Python 3.10 or newer with its shared library (`libpython3.N`, or
  `python3-libs` on Fedora).
- **A shell that uses std or services fails and names a library.** An install without `libgnoblin-std` or
  `libgnoblin-services` runs the shells that use neither. Install the library the message names.
- **A Rust reload is refused with `32 retired shell libraries are still mapped (the limit is 32)`.** Native code that may
  still run is never unloaded, so each reload keeps one library mapped. After 32 the shell that serves keeps serving
  (`gnoblinctl shell status` shows `32 of 32 retired shell libraries retained`). Restart `gnoblin` to reload again.
- **The compositor does not reload.** Its core library, ABI version and backends change when `gnoblin` restarts.
- **A Rust build fails to load with a panic message.** Build with the default `panic = "unwind"`; a build with `panic = "abort"`
  is refused.
- **Two shell files in one directory.** A `shell.py` and a `shell.ts` are two equal shells and stop the start with a list of
  both. `gnoblin --list-shells` shows what Gnoblin sees.
- **`gnoblinctl shell reload` says an isolated shell cannot reload.** Run `gnoblin --watch` instead.
- **A TypeScript edit seems ignored on a network or unusual file system.** Reloads need the file watcher, and
  `GNOBLIN_JS_WATCH=0` turns it off. Reload on request with `gnoblinctl shell reload`.

## A call failed with a GnoblinError

A call the library refuses fails with a `GnoblinError` (Rust: a `Fail`), which carries two things:

- `code` says why, as a word such as `not_found`, `already_exists` or `read_only`. In Rust, `fail.code()` is the `ErrorCode`,
  and `fail.reason()` is `None` for a bad argument.
- `target` names the object and member, such as `Client#7.close`.

A bad argument throws `TypeError` or `RangeError` in TypeScript and raises `TypeError` in Python. In Rust it has the code
`invalid_argument` and no reason.

In Python, subclasses such as `RetiredError` and `NodeGoneError` say the kind of failure and `code` says the reason, so catch
`GnoblinError` and read `code`.

In Rust, a failed call is a `gnoblin::Fail` with the code and the target, and `?` into `gnoblin::Result` keeps it. Match on its
`code` when the reason matters.

A write to a read-only property is a `GnoblinError` with `read_only`, and a callback that raises, throws or panics does not stop
the shell: the error is logged with its trace and the next event is delivered. The [Reference](/reference) lists the codes.

## My shell prints nothing

Read the log with `gnoblinctl log --follow` (see [Logging](/guides/logging)), or run `gnoblin ./shell.ts` in a terminal.
`GNOBLIN_LOG=debug` shows each generation's life.

- **TypeScript:** `console.log` works anywhere in the config. `log` and `info` write at info level, `warn`, `error` and `debug`
  at their own. Each call is one record with the component `js` and `area=script`, starting with the file, line and column in
  your `.ts`, as `shell.ts:6:53:`.
    - The column is rounded to the nearest token, and a call over several lines reports the line it ends on.
    - A first string formats the rest as in Node (`%s`, `%d`, `%i`, `%f`, `%j`, `%o`, `%O`, `%c`, `%%`).
    - An object prints as one line of JSON and an `Error` with its stack. `console.table` logs JSON, not a table.
    - `console.assert` logs at error level and never throws.
    - A call logs at most 4 KiB, and a generation at most 200 calls a second; one line says how many were dropped.
- **Python:** `print` and the `logging` module reach the log with the component `python`. `gnoblin.log("text", "warn")` writes
  at the level you name (`error`, `warn`, `info`, `debug` or `trace`).
- **Rust:** `g.log(&str)` writes a line, and `println!` shows on the terminal that ran `gnoblin ./libmyshell.so`.

## A handler is stopped and reported

Every call into a TypeScript or JavaScript shell has a time budget, and the first limit reached stops it:

| Entry                                   | Limit      | When it goes past                                    |
| --------------------------------------- | ---------- | ---------------------------------------------------- |
| Loading the file and its imports        | 30 seconds | The load fails and the old config keeps running.     |
| One listener, handler, binding or timer | 1 second   | It is stopped and reported. The frame goes on.       |
| One frame, all its handlers together    | 5 seconds  | The call that passes it is interrupted and reported. |
| Memory of the config's script engine    | 64 MiB     | The allocation fails and the call is reported.       |

A handler that throws is reported once by name and with its line, and the other handlers still run. After several stops in a
short time the shell stops starting the config again until a cool-down has passed or you reload on purpose.

A Python or Rust callback has no budget: one that never returns holds the shell thread, which costs the shell its own events
and nothing else. Keep handlers short.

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

`gnoblinctl config validate`, `config init`, `check` and `types init` need no session. See [`gnoblinctl`](/gnoblinctl) for the
exit codes. Window IDs from `gnoblinctl window list --json` expire when the window closes; list again for a fresh one.

## `gnoblinctl console` says no JavaScript shell is listening

The console is a prompt into a running TypeScript or JavaScript shell. With a Python or Rust shell, or an isolated shell, it
exits 1 and says so. Use `gnoblinctl OBJECT list`, `get`, `watch` and `call` for the same objects from a terminal in any
language. See [Write your first shell](/write-your-first-shell#try-things-live).

## A network needs a browser sign-in

Open the network's sign-in page in a browser. The NetworkManager secret agent handles Wi-Fi and VPN credential prompts.

## A config edit does nothing

```sh
gnoblinctl config reload
```

Edit your shell file in `~/.config/gnoblin/` and read the reload error. Then check:

- Does this setting restart a child service, and does that affect its clients?
  See [reload behavior](/guides/configuration-files#check-and-reload).
- Did an `import` in the shell file name a file that is not there?
- Did the file bind a trigger twice? A second binding of one trigger at one priority is refused.

## My component's shortcuts disappeared

A shell file replaces the default entirely, so the keys, workspaces and titlebars the default made are gone unless your
file makes them. Run `gnoblinctl config init` to write the default as code, then keep the lines you want.

## A shortcut fails

Run its command in a terminal. Check that the executable is on PATH.
Command arguments do not expand `~`, `$HOME` or pipes.

Check for another binding in your shell file on the same trigger: the shell refuses a second binding of one trigger, and
the load reports it. See [shortcut conflicts](/guides/shortcuts#change-or-remove-a-stock-key).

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

In a TypeScript shell, `gnoblinctl console --eval 'gnoblin.outputs.at(0)?.gpuMemory'` shows what the renderer and capture path hold
and the session's `clients`, `budget`, `refused` and `evicted` totals. With only a software Vulkan
device (lavapipe), the Vulkan renderer grows about 0.8 MiB per frame, so do not choose it for long sessions.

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

- A floating window is granted the size it asks for, and the shell keeps the position it gave the window.
- A maximised, fullscreen or tiled window keeps the size the shell wrote, and the app is told that size.

If an app still stays tiny, the window manager refused its request and logged the reason. Find the line with the window
id:

```sh
gnoblinctl log --level WARN --limit 100
```

## A window opens behind the focused window

A window from an app that is not the focused app can open behind the focused
window, and the compositor sets an attention flag on it. The flag does not
produce a notification by itself.

No shell setting changes that focus policy. Check the windows with `gnoblinctl window list --json`; a hidden window has
`"focused": false`. To bring one forward from a script, call `client.focus()` and `client.raise()` on it.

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

A log that mentions `org.gnome.Shell.Screenshot` means another portal backend is
still running. Log out and back in to start the Gnoblin backend.

For a separate screenshot tool, use your shell's capture action or run it on the
privileged socket. Plain `grim` on the ordinary socket fails with no screencopy
global, on purpose:

```sh
WAYLAND_DISPLAY=$GNOBLIN_PRIVILEGED_DISPLAY grim ~/screenshot.png
```

`GNOBLIN_PRIVILEGED_DISPLAY` is set for the programs the session starts. A shell
that the session did not start does not have it set, so run the command from a
shell the session started, such as a terminal opened from the launcher.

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
journalctl -b --since '10 minutes ago' --no-pager | rg 'gnoblin-config|gnoblin-shader'
```

Restore a saved working config and reload to undo file changes. This does not
undo launched processes or persistent GSettings values.
