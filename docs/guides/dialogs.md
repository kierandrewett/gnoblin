# Dialogs

The bundled `system-dialogs` [plugin](/plugins) draws the dialogs that ask you something:

- The consent dialog that an app's screenshot, screen cast, input or secret request raises.
- The passphrase prompt that unlocks the keyring.
- The polkit password prompt, which can ask more than once in one request and offers a choice of accounts.

The portal backend asks for consent before an app can capture the screen, control input, read a secret or use the accessibility
dialog. The plugin draws the question, and the compositor shows it over everything. While it is open, the compositor:

- leaves it out of screen captures;
- sends it every key and click, so no window or shortcut hears them;
- focuses Deny.

The compositor keeps the rules: it queues and checks each request, runs PAM and polkit's helper and checks the password
itself, and refuses a request the plugin does not answer in time.

With the plugin off (`system-dialogs false`), failed or hung, nothing can ask you: every consent request is refused, the
keyring stays locked and polkit stays unauthenticated.

You have three ways to change what happens, and the built-in dialog (the plugin's) stays as the fallback in each, so a
request is never left without a way to ask you:

- `config.kdl` changes how the dialogs look.
- A [plugin](/write-a-plugin) can look at each request and refuse it.
- A program of your own can replace the consent and passphrase dialogs.

A plugin that only watches requests may refuse a polkit request but cannot answer it. See
[Authentication](/reference/core/authentication).

## Change how the dialogs look

The `dialogs` section of [config.kdl](/guides/configuration-files) styles the consent dialog, the passphrase prompt and the
polkit prompt. Saving the file applies it at once:

```kdl
// ~/.config/gnoblin/config.kdl
dialogs {
    style {
        radius 12
        accent "purple"
        font {
            family "monospace"
            size 14
        }
        button-layout "end"
        scale 1.25
    }
}
```

| Setting         | Accepted values                      | Used as                        |
| --------------- | ------------------------------------ | ------------------------------ |
| `radius`        | `0` to `1000` points                 | `0` to `24`                    |
| `accent`        | A named accent, `#rgb` or `#rrggbb`  | as given, or lighter or darker |
| `font.family`   | A family name of up to 64 characters | `monospace`, or proportional   |
| `font.size`     | `1` to `1000` points                 | `12` to `32`                   |
| `button-layout` | `start`, `end`, `stretch`, `stacked` | as given                       |
| `scale`         | `0.1` to `100`                       | `1` to `3`                     |

A setting you leave out keeps the stock look. A dialog stays safe whatever the file asks for, so the **Used as** column is
the range it draws: a value outside it is moved to the nearest end.

- `radius` rounds the corners. `scale` sizes the whole dialog; it is never drawn smaller than stock unless the screen is too
  small to show all of it.
- `accent` colours the primary button and a selection. The named accents are `blue`, `teal`, `green`, `yellow`, `orange`,
  `red`, `pink`, `purple` and `slate`. An accent too close to the dialog's own colour is moved toward white or black until
  it stands out, and the text on it is black or white, whichever reads better.
- `font.family`: `monospace` (or `mono`) selects the monospace face, Hack, and any other name draws in the proportional
  face, Fira Sans. The plugin carries both faces, so the dialogs look the same whatever fonts are installed.
- `button-layout` places Deny and Allow: `start` side by side at the start of the row, `end` at the end, `stretch` each
  taking half the row, and `stacked` one above the other. Deny is first in every layout, holds the initial focus, and is
  never smaller than Allow.

## Refuse a request from a plugin

A plugin can look at each request before its dialog opens and refuse it. This is policy only: a plugin cannot allow a
request, answer for you, or see a passphrase.

```rust
use gnoblin::{DialogListenerHandlers, Gnoblin};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?;
    let dialogs = g.dialogs()?;
    let listener = DialogListenerHandlers {
        on_consent_request: Some(Box::new(|_, request| {
            if request.subject()? == "Screenshot" && request.app_id()? != "org.flameshot.Flameshot" {
                request.decline_with("screenshots are off")?;
            }
            Ok(())
        })),
        ..Default::default()
    }
    .implement(&objects)?;
    dialogs.add_listener(&listener)?;
    Ok(())
}
```

The compositor shows each consent and passphrase request to the plugin for 250 ms before the dialog opens.
`decline_with(reason)` refuses it: the requester is told it was cancelled and no dialog opens.

A listener that does nothing, or fails, leaves the request to the built-in dialog. A listener that fails is logged once,
and the next listener still runs.

A request has:

- `kind`: `DialogKind::Consent` or `DialogKind::Secret`.
- `app_id`: the app the compositor verified.
- `subject`: the portal interface of a consent request, or the app's own prompt text of a passphrase request, which is not to
  be trusted as identity.
- `deadline`: when the compositor takes the request back, in milliseconds on its own clock.

Nothing a plugin does can turn a dialog into a disguise. Deny is first in every layout and holds the initial focus, and
nothing hides or shortens the 500 ms delay before Allow works, the name of the app that asks, or the lock icon on the
passphrase prompt. See [Dialogs](/reference/core/dialogs) and [DialogRequest](/reference/core/dialog-request).

## Replace the dialogs with your own program

For each consent request the compositor picks one of two servers:

| A program holds `portal.ui`      | Who serves the request                         |
| -------------------------------- | ---------------------------------------------- |
| No                               | The built-in dialog.                           |
| Yes, and the session is unlocked | The program. The built-in dialog stays closed. |
| Yes, and the session is locked   | Neither. The request fails with `locked`.      |

The program gets half of the time the requester will wait, and the built-in dialog gets what is left.

### Claim the slot

Only the session owner's connection can claim a slot, and any program that connects to the IPC socket as your user is that
connection. Start the program with the session, as [Autostart](/guides/autostart) describes, for example from a systemd user unit.

The program finds the socket through `$GNOBLIN_IPC_SOCKET`, or at `$XDG_RUNTIME_DIR/gnoblin/ipc.sock` when that is unset, and
claims the slot with the `gnoblin-client` crate. This Rust program denies every request:

```rust skip="a program body on the gnoblin-client crate, which the check's crate does not depend on"
use gnoblin_client::unix::{UnixTransport, socket_path};
use gnoblin_client::{Client, Event};
use gnoblin_model::Provider;
use gnoblin_types::Version;

let path = socket_path(|name| std::env::var(name).ok())?;
let mut client = Client::connect(UnixTransport::connect(&path)?, Version::new(0, 2, 0))?;
client.claim_slot("portal.ui", Provider::Plugin)?;
loop {
    if let Event::RequestOffered { request, title, message, subject, .. } = client.next_event()? {
        client.claim(request)?;
        // Draw the dialog for `subject`, then answer once the user has chosen.
        client.answer(request, b"deny")?;
    }
}
```

Replace the version with the one your Gnoblin build serves, the `ipc` line of `gnoblinctl version`. A compositor refuses a
client whose version it cannot serve, and the refusal names both versions.

Only the `gnoblin-client` crate wraps slot claims. A second program that claims
`portal.ui` while one holds it is refused. Only the holder gives the slot back with `release_slot`, and a holder that
disconnects gives it back too.

### What your program receives

Each consent request arrives as a `request.offered` event for the `portal.ui` slot:

| Field      | Content                                                                         |
| ---------- | ------------------------------------------------------------------------------- |
| `slot`     | `portal.ui`.                                                                    |
| `title`    | The portal interface that asked, such as `Screenshot` or `ScreenCast`.          |
| `message`  | The question to show, written by the portal backend.                            |
| `subject`  | The app id of the caller, as UTF-8. It is empty when the caller has no app id.  |
| `deadline` | When the compositor takes the request back and hands it to the built-in dialog. |

`subject` is the identity to show. The portal backend verifies it from the caller's connection to the session bus, and the
request body never supplies it. Never show the app's own text as its identity.

Claim the request, then answer with exactly one of two byte strings: `allow` lets the app have what it asked for, and `deny`
refuses it. Anything else, including `Allow`, `allow\n` and an empty answer, is not understood and never counts as consent.

### What the compositor still enforces

A replacement dialog cannot waive these rules:

- **Deny is the default.** Only the exact answer `allow` grants. Every failure ends in the built-in dialog, which opens with
  Deny focused.
- **An early allow is a refusal.** An `allow` within 500 ms of the offer counts as `deny`, so a click already in progress
  cannot accept it.
- **The identity comes from the compositor.** Your program cannot change the app id the portal backend verified.
- **A failing replacement falls back.** The built-in dialog serves the request when your program declines it, answers
  something it does not understand, does not answer before the deadline, or disconnects while it holds the request.
- **A request that is over ends the offer.** If the app gives up, the portal backend goes away or the session locks, the
  compositor tells your program the request ended and refuses a late answer. A lock refuses the request with `locked`.
- **Only the owner's connection takes part.** Any other connection cannot claim the slot, answer or give it back.
- **Grants are the compositor's record.** An allowed secret request is recorded by the compositor, never by your program, and
  a lock clears every secret grant.

The `prompt.secret` slot works the same way for the keyring's passphrase prompt. With no claimant, or when the claimant
leaves, the built-in passphrase prompt serves the request.

## Next: desktop services

[Desktop services](/guides/desktop-services) covers the keyring, portals and location that answer apps.
