# Lock screen

Locking covers every output, stops normal input, refuses screen capture and stays locked if the locker exits. The compositor owns
that boundary through the standard `ext-session-lock-v1` Wayland protocol.

The locker is a separate client that owns the appearance and the password check. Third-party lockers such as hyprlock,
swaylock, gtklock and waylock connect to that protocol.

When no locker draws the lock, the bundled [lock-screen plugin](#the-lock-screen-plugin) does.

Gnoblin binds no lock key, sets no timeout and starts no locker until you ask: a shortcut, the bundled
[idle plugin](#lock-and-blank-after-a-time-without-input), another plugin or an idle daemon decides when to lock. The idle
plugin also locks before the machine sleeps and when logind asks, unless you
[turn that off](#lock-before-sleep-and-on-request).

## Lock the session

These ask for a lock:

- `gnoblinctl lock`
- `session.lock()` on the `Session` object of a [plugin](/write-a-plugin)
- `org.freedesktop.ScreenSaver.Lock`, or `SetActive(true)`, on the session bus
- `loginctl lock-session` for your graphical session, through the idle plugin's
  [`lock-on-request`](#lock-before-sleep-and-on-request)

To lock with a key of your own, add a [shortcut](/guides/shortcuts) to `config.kdl`:

```kdl
// ~/.config/gnoblin/config.kdl
shortcuts {
    lock {
        binding "Super+l"
        command "gnoblinctl" "lock"
    }
}
```

A plugin binds the key in code. This is the `src/lib.rs` of a [plugin](/write-a-plugin) that locks on `Super+l`:

```rust
use gnoblin::Gnoblin;
use gnoblin::stdlib::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    g.bind("<Super>l", |g| g.session()?.lock())?;
    Ok(())
}
```

Check the result from a terminal:

```sh
gnoblinctl lock
gnoblinctl status
```

`lock_state` in `gnoblinctl status` changes from `unlocked` to `locked` once the locker has taken the lock. A request does not
prove the session is locked: the call reports only whether a client received it.

- If no client subscribed to lock requests, the call fails and says so. `gnoblinctl` exits with an error,
  `ScreenSaver.Lock` returns `no session-lock client is subscribed to lock requests`, and a logind request writes a warning
  with the same reason to the journal. The session stays unlocked.
- A request while the session is already locked succeeds and sends no second event.
- `SetActive(false)` returns `NotSupported`, because only the locker can unlock.
- `ScreenSaver.GetActive` returns `false` for `unlocked` and `true` for `covering`, `locked` or `failsafe`. Subscribe to
  `org.freedesktop.ScreenSaver.ActiveChanged` on `/org/freedesktop/ScreenSaver` for changes of that boolean, and read
  `GetActive` for the initial value. Watch the session's `lock_state_changed` signal with `gnoblinctl session watch` when
  you need the individual states.

## Lock and blank after a time without input

The bundled `idle` plugin locks the session, and switches the monitors off, once you have not used the keyboard, mouse or
touchpad for the time its block says:

```kdl
// ~/.config/gnoblin/config.kdl
idle {
    lock-after 300
    blank-after 600
}
```

| Setting       | Accepted values                  | Default |
| ------------- | -------------------------------- | ------- |
| `lock-after`  | Seconds, above 0 and up to 86400 | never   |
| `blank-after` | Seconds, above 0 and up to 86400 | never   |

- `lock-after` asks for the lock the way `gnoblinctl lock` does, so the lock-screen plugin or your own locker draws it.
- `blank-after` switches every monitor's panel off. The next key press or pointer move lights them again. The windows stay
  where they are.
- An app that holds the session awake, such as a video player, holds both timers off. So does a window rule's
  `idle-inhibit`.
- With no `idle` block, or a block with neither setting, nothing is timed.
- Saving the file applies the block at once, and the timers count from the save. A wrong value is logged with its file and
  line, and leaves that timer off.

### Lock before sleep and on request

The `idle` plugin also locks the session before the machine suspends or hibernates, and when `loginctl lock-session` asks
for your session. Both are on unless the block turns them off:

```kdl
// ~/.config/gnoblin/config.kdl
idle {
    lock-before-sleep false
    lock-on-request false
}
```

| Setting             | Accepted values   | Default | Effect                                                             |
| ------------------- | ----------------- | ------- | ------------------------------------------------------------------ |
| `lock-before-sleep` | `true` or `false` | `true`  | Locks before a suspend or hibernate. The sleep waits for the lock. |
| `lock-on-request`   | `true` or `false` | `true`  | Locks when `loginctl lock-session` asks for your session.          |

- Before a sleep the machine waits until every monitor shows the lock, for at most logind's
  [`InhibitDelayMaxSec`](https://www.freedesktop.org/software/systemd/man/latest/logind.conf.html#InhibitDelayMaxSec=).
  A lock that is not shown by then does not hold the machine: it sleeps unlocked, and the journal says so.
- With `lock-before-sleep false`, or the plugin turned off with `idle false`, the machine sleeps at once and nothing locks.
- `loginctl unlock-session` does not unlock the session: only the lock screen's password check does.
- Saving the file applies both at once. A wrong value is logged with its file and line, and leaves that setting on.

### Keep the session awake from a key

The `idle` plugin exports `idle::toggle`. Bind it to a key in the [shortcuts](/guides/shortcuts) block:

```kdl
// ~/.config/gnoblin/config.kdl
shortcuts {
    stay-awake binding="Super+z" call="idle::toggle"
}
```

- The first press holds the session awake, as a video player does: neither timer runs out, and apps are not told that
  the session is idle.
- The next press lets the session idle again, and the timers count from then.
- The log says which way it went, and `gnoblinctl plugin call idle::toggle` prints it.
- Reloading or turning off the `idle` plugin ends the hold.

## Use another locker

Run the locker's command in your Gnoblin session, for example `hyprlock`, from a key, from your idle daemon or from the
`bingux-lock` command if you run Bingux:

- Any client with access to your Wayland socket can request the lock. Gnoblin does not filter requests by process.
- The first request owns the lock, and concurrent requests receive `finished`.

A locker that you write binds `ext_session_lock_manager_v1`, sends `lock`, and waits for `locked` or `finished`. `finished`
means the request was not granted, so show no password prompt for that lock. Then:

1. Create one `wl_surface` for each output and pass each to `get_lock_surface` before it has a role or a buffer. An output
   has one lock surface.
2. For every `configure(serial, width, height)`, acknowledge its serial before committing a non-null buffer of exactly those
   surface-local dimensions. If several configures arrive before a commit, acknowledging the last is enough.
3. After the password is accepted and `locked` was received, call `unlock_and_destroy`. Destroying the lock object instead is
   a protocol error. If the client exits straight after, send `wl_display.sync` and wait for its callback first.

Gnoblin draws your lock surface over the cover on its output. A surface with no committed buffer shows the bare cover. Only your
lock surfaces receive frame callbacks while the session is locked, and the compositor masks them in screen captures.

A locker that crashes leaves the session covered and locked, and another client may take the lock afterwards. Removing a lock
surface for an active output before the unlock makes Gnoblin show a solid colour there. The
[protocol XML](https://gitlab.freedesktop.org/wayland/wayland-protocols/-/blob/main/staging/ext-session-lock/ext-session-lock-v1.xml)
lists the protocol errors.

## The lock-screen plugin

The bundled `lock-screen` plugin draws a clock and a masked password entry over the cover, and keeps the keyboard on the
entry while the session is locked. Enter sends the password to the compositor. The compositor checks it for your user
through the PAM service `gnoblin-lock` and unlocks only when PAM accepts.

The service file includes the `login` stack, so the lock accepts what a console login accepts. While `/etc/nologin` exists, a
non-root user cannot unlock, as at a console.

| Answer         | Meaning                                                                                        | Session |
| -------------- | ---------------------------------------------------------------------------------------------- | ------- |
| `ok`           | PAM accepted the password and the account.                                                     | unlocks |
| `denied`       | Wrong password or unknown user. Three denials in a row delay the next attempt by 2 s.          | locked  |
| `rate-limited` | The delay is running; the answer says how many milliseconds remain.                            | locked  |
| `failed: ...`  | PAM could not decide: it is missing, or `pam_acct_mgmt` refused the account (expired, denied). | locked  |

- An empty password is `denied` without a check, and a password over 1024 bytes is `failed`.
- A system with no `/etc/pam.d/login` makes every check `failed`, and the session stays locked.
- A failed check logs one warning that names the failure and never carries the password.

To draw a lock screen of your own, turn the bundled one off with `lock-screen false` and start yours in a plugin. It
renders its picture with any UI library and hands the pixels to the compositor as a `buffer` node under the tree's `lock`
node, as the bundled plugin in `plugins/lock-screen` does.

### Without a lock screen

The compositor draws no lock screen of its own. While the session is locked and no lock screen is up, every output shows
the blank cover, no key or click reaches a window, and nothing on the screen can unlock it. `loginctl unlock-session` does
not unlock it either: only a lock screen's password check does.

The lock-screen plugin runs on the plugin host like every other plugin, so its failures follow the
[plugin host's rules](/plugins#slow-plugins). What each one does to a locked session:

| What happened                                                      | While the session is locked                                                              | How you get back in                                                                                     |
| ------------------------------------------------------------------ | ---------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------- |
| `lock-screen false` in `config.kdl`, and no other lock screen runs | The blank cover.                                                                         | Remove `lock-screen false` from another virtual terminal or over SSH ([details](#how-you-get-back-in)). |
| One of its callbacks panicked                                      | The plugin keeps running, and its entry stays up.                                        | Type your password as usual.                                                                            |
| Its callbacks ran past the 2-second budget 3 times within 30 s     | The plugin is degraded and stops; the blank cover shows.                                 | Wait for the entry to come back ([details](#how-you-get-back-in)).                                      |
| It failed to load (`gnoblinctl plugin list` shows it `failed`)     | The blank cover.                                                                         | Fix the cause and edit its block in `config.kdl` ([details](#how-you-get-back-in)).                     |
| One of its callbacks runs for 30 s or more, then returns           | The cover, at first with the last picture of its entry. No plugin runs until it returns. | Wait for the entry to come back ([details](#how-you-get-back-in)).                                      |
| One of its callbacks never returns                                 | The cover, at first with the last picture of its entry. No plugin runs.                  | None from inside the session ([details](#how-you-get-back-in)).                                         |

#### How you get back in

Every way back except typing your password needs another virtual terminal or an SSH session.

- **`lock-screen false`:** remove `lock-screen false` from `config.kdl`. The plugin starts when you save the file, and its entry comes up over the cover.
- **Callbacks over the budget:** the plugin starts again by itself 1 s after it degrades (then 2 s, then 4 s), so wait for the entry to come back. If it degrades a third time within 30 s it stays `failed`: edit its block in `config.kdl`.
- **Failed to load:** fix the cause and edit its block in `config.kdl`. The plugin loads again when you save the file.
- **A callback that runs for 30 s or more:** no plugin runs until it returns, because they share the plugin host's thread. When it returns, every plugin starts again and the entry comes back.
- **A callback that never returns:** no plugin runs, because they share the plugin host's thread. Editing `config.kdl` does not help, because the stuck thread is the one that would load the plugin again. End the session, for example with `loginctl terminate-session`. Unsaved work in its windows is lost.

To turn the plugin on again, add a block to `config.kdl` (or edit the one there):

```kdl
// ~/.config/gnoblin/config.kdl
lock-screen true
```

### What the lock protects

The lock stops other people at the keyboard. It does not protect the session from the plugins you run. A plugin is code
that runs in the session, and anything that can read its memory can already read your keyring and your passwords.

A wrong or empty password never unlocks the session, no key reaches a window while it is locked, and the logs never hold the
password. A plugin does see the password when its screen is the entry, so draw the lock screen only with code you
trust.

## Remote access while locked

Portal and remote streams are routed by the portal backend. While the session is locked, a new capture request is refused, and a
monitor stream that was already running is stopped: its client receives `stopped` and no further frame.

A capture session or cast of a View stops when the lock begins, and a plugin's `View.capture` is answered `locked`. Remote
keyboard and pointer input is routed only to the active lock surface, and only after the lock is shown. No lock-specific portal
setting is needed.

## Next: dialogs

[Dialogs](/guides/dialogs) covers the password and permission dialogs apps and the system ask for.
