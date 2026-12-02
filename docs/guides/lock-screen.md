# Lock screen

Locking covers every output, stops normal input, refuses screen capture and stays locked if the locker exits. The compositor owns
that boundary through the standard `ext-session-lock-v1` Wayland protocol.

Gnoblin has a built-in lock screen, and third-party lockers such as hyprlock, swaylock, gtklock and waylock connect to the same
protocol. Gnoblin binds no key, sets no timeout and starts no locker on its own: you, or an idle daemon, decide when to lock.

## Lock the session

These ask for a lock:

- `gnoblinctl lock`
- `org.freedesktop.ScreenSaver.Lock`, or `SetActive(true)`, on the session bus
- `loginctl lock-session` for your graphical session. Gnoblin also locks before a suspend or hibernate, before the sleep
  inhibitor is released.

To lock with a key, give a [shortcut](/guides/shortcuts) the command `gnoblinctl lock`:

```toml
# ~/.config/gnoblin/config.toml

# Super+L locks the session.
[shortcuts.lock]
binding = "<Super>l"
command = ["gnoblinctl", "lock"]
```

Check the result from a terminal:

```sh
gnoblinctl lock      # waits until the cover is up, then prints `locked`
gnoblinctl status    # the `lock` line reads `locked` or `unlocked`
```

- A request while the session is already locked succeeds and sends no second event.
- `SetActive(false)` returns `NotSupported`, because only the locker can unlock.
- `ScreenSaver.GetActive` returns `false` for `unlocked` and `true` for `covering`, `locked` or `failsafe`. Subscribe to
  `org.freedesktop.ScreenSaver.ActiveChanged` on `/org/freedesktop/ScreenSaver` for changes of that boolean, and read
  `GetActive` for the initial value.

## The built-in lock screen

The built-in lock screen is a padlock, the time, a masked password entry and one line for the last attempt. Enter sends the
password to the compositor, which checks it for your user through the PAM service `gnoblin-lock` and unlocks only when PAM
accepts.

The service file includes the `login` stack, so the lock accepts what a console login accepts. While `/etc/nologin` exists, a
non-root user cannot unlock, as at a console.

| Answer         | Meaning                                                                                        | Session |
| -------------- | ---------------------------------------------------------------------------------------------- | ------- |
| `ok`           | PAM accepted the password and the account.                                                     | unlocks |
| `denied`       | Wrong password or unknown user. Three denials in a row delay the next attempt by 2 s.          | locked  |
| `rate-limited` | The delay is running; the answer says how many milliseconds remain.                            | locked  |
| `failed: ...`  | PAM could not decide: it is missing, or `pam_acct_mgmt` refused the account (expired, denied). | locked  |

An empty password is `denied` without a check, and a password over 1024 bytes is `failed`. A system with no `/etc/pam.d/login`
makes every check `failed`, and the session stays locked. A failed check logs one warning that names the failure and never
carries the password.

The card has no Escape key or button, and while it is up every key goes to it. Its colours, radius and font follow the look of
the dialogs: see [Dialogs](/guides/dialogs#change-how-the-dialogs-look). A lock taken by an `ext-session-lock-v1` client is
that client's to draw, so the card never covers one.

## Use another locker

Run the locker's command in your Gnoblin session, for example `hyprlock`, from a shortcut or from your idle daemon. Any client
with access to your Wayland socket can request the lock, and Gnoblin does not filter requests by process. The first request
owns the lock, and concurrent requests receive `finished`.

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

## Remote access while locked

Portal and remote streams are routed by the portal backend. While the session is locked, a new capture request is refused, and a
monitor stream that was already running is stopped: its client receives `stopped` and no further frame.

Remote keyboard and pointer input is routed only to the active lock surface, and only after the lock is shown. No
lock-specific portal setting is needed.
