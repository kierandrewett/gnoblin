# Lock screen

Locking covers every output, stops normal input, refuses screen capture and stays locked if the locker exits. The compositor owns
that boundary through the standard `ext-session-lock-v1` Wayland protocol.

The locker is a separate client that owns the appearance and the password check. The stock shell draws a lock screen, and
third-party lockers such as hyprlock, swaylock, gtklock and waylock connect to the same protocol. Gnoblin binds no key, sets no
timeout and starts no locker. Your shell or an idle daemon decides when to run one.

## Lock the session

These ask for a lock:

- `gnoblinctl session lock`
- `gnoblin.session.lock()` in a TypeScript or Python shell, or `session.lock()` on the `Session` object in Rust
- `org.freedesktop.ScreenSaver.Lock`, or `SetActive(true)`, on the session bus
- `loginctl lock-session` for your graphical session. Gnoblin also locks before a suspend or hibernate, before the sleep
  inhibitor is released.

To lock with a key of your own, bind one in your shell file:

::: tabs

```typescript
gnoblin.input.primary.bind("Super+l", () => {
    gnoblin.session.lock();
});
```

```python
from gnoblin import gnoblin
from gnoblin import Gnoblin


@gnoblin.bind("<Super>l")
def lock():
    Gnoblin.get().session.lock()
```

```rust
use gnoblin_core::Gnoblin;
use gnoblin_std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin_std::Result<()> {
    let model = Gnoblin::get(&g.objects()?)?;
    let session = model.session()?;
    g.bind("<Super>l", move || {
        if let Err(error) = session.lock() {
            g.log(&format!("cannot lock the session: {error}"));
        }
    })?;
    Ok(())
}
```

:::

Check the result from a terminal:

```sh
gnoblinctl session lock
gnoblinctl status
```

`lock_state` in `gnoblinctl status` (and `gnoblin.session.status.lockState` in TypeScript) changes from `unlocked` to `locked` once the locker has
taken the lock. A request does not prove the session is locked: the call reports only whether a client received it.

- If no client subscribed to lock requests, the call fails and says so. `gnoblinctl` exits with an error,
  `ScreenSaver.Lock` returns `no session-lock client is subscribed to lock requests`, and a logind request writes a warning
  with the same reason to the journal. The session stays unlocked.
- A request while the session is already locked succeeds and sends no second event.
- `SetActive(false)` returns `NotSupported`, because only the locker can unlock.
- `ScreenSaver.GetActive` returns `false` for `unlocked` and `true` for `covering`, `locked` or `failsafe`. Subscribe to
  `org.freedesktop.ScreenSaver.ActiveChanged` on `/org/freedesktop/ScreenSaver` for changes of that boolean, and read
  `GetActive` for the initial value. Use `gnoblin.session.lock_state_changed` when you need the individual states.

## Use another locker

Run the locker's command in your Gnoblin session, for example `hyprlock`, from a key, from your idle daemon or from the
`bingux-lock` command if you run Bingux. Any client with access to your Wayland socket can request the lock, and Gnoblin does
not filter requests by process. The first request owns the lock, and concurrent requests receive `finished`.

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

## The stock lock screen

The stock shell draws a clock and a masked password entry over the cover. Enter sends the password to the compositor. The
compositor checks it for your user through the PAM service `gnoblin-lock` and unlocks only when PAM accepts.

The service file includes the `login` stack, so the lock accepts what a console login accepts. While `/etc/nologin` exists, a
non-root user cannot unlock, as at a console.

| Answer         | Meaning                                                                                        | Session |
| -------------- | ---------------------------------------------------------------------------------------------- | ------- |
| `ok`           | PAM accepted the password and the account.                                                     | unlocks |
| `denied`       | Wrong password or unknown user. Three denials in a row delay the next attempt by 2 s.          | locked  |
| `rate-limited` | The delay is running; the answer says how many milliseconds remain.                            | locked  |
| `failed: ...`  | PAM could not decide: it is missing, or `pam_acct_mgmt` refused the account (expired, denied). | locked  |

An empty password is `denied` without a check, and a password over 1024 bytes is `failed`. A system with no
`/etc/pam.d/login` makes every check `failed`, and the session stays locked. A failed check logs one warning that names the
failure and never carries the password.

Its look is the `lock_style` of the std library: the colours, sizes, radius and text of the card, the clock and the entry, and
the messages for the hint, checking, denied and busy states. The reference has every field and its default:
[LockScreen](/reference/std/lock-screen) and [LockStyle](/reference/std/lock-style).

### When no shell draws a lock screen

A shell with no std library, or one that does not draw a lock screen, is never a black screen with no way back. The compositor
draws a lock card of its own over the cover: a padlock, the time, a masked entry and one line for the last attempt. Enter sends
the password to the same PAM check.

The card also takes over when the shell's screen stops working:

- The shell crashes or is killed: the card takes the password at once, and a restarted shell takes the screen back.
- The shell hangs or fails to draw: the card takes it 3 seconds after the shell's last healthy sign.
- The shell is running but the keyboard is not on its password entry: the card takes it after 1 second.

The card is not reachable from a script, has no Escape key or button, and while it is up every key goes to it. A lock taken by
an `ext-session-lock-v1` client is that client's to draw, so the card never covers one. The card's colours, radius and font
follow the dialogs' stock look.

### What the lock protects

The lock stops other people at the keyboard. It does not protect the session from your own shell. The shell is a process of yours
that runs your shell file, and anything that can read its memory can already read your keyring and your passwords.

A wrong or empty password never unlocks the session, no key reaches a window while it is locked, and the logs never hold the
password. The shell and the modules your shell file imports do see the password when the shell's screen is the entry, so replace
the stock screen only with code you trust.

## Remote access while locked

Portal and remote streams are routed by the portal backend. While the session is locked, a new capture request is refused, and a
monitor stream that was already running is stopped: its client receives `stopped` and no further frame.

A capture session or cast of a View stops when the lock begins, and the shell's `View.capture` is answered `locked`. Remote
keyboard and pointer input is routed only to the active lock surface, and only after the lock is shown. No lock-specific portal
setting is needed.
