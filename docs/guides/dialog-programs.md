# Replace the dialogs with your own program

A program of your own can draw the consent dialog in place of the built-in one. The compositor offers it each request,
and the program answers `allow` or `deny`. For the built-in dialogs and how to style them, see [Dialogs](/guides/dialogs).

## Who serves a request

For each consent request the compositor picks one of two servers:

| A program holds `portal.ui`      | Who serves the request                         |
| -------------------------------- | ---------------------------------------------- |
| No                               | The built-in dialog.                           |
| Yes, and the session is unlocked | The program. The built-in dialog stays closed. |
| Yes, and the session is locked   | Neither. The request fails with `locked`.      |

The program gets half of the time the requester will wait, and the built-in dialog gets what is left.

## Write the program

You need Rust and the Gnoblin source, as [Write a plugin](/write-a-plugin#before-you-start) lists. Make a binary crate
and add the client crates from the source:

```sh
cargo new mydialog
cd mydialog
cargo add gnoblin-client --path ~/src/gnoblin/crates/gnoblin-client
cargo add gnoblin-model --path ~/src/gnoblin/crates/gnoblin-model
cargo add gnoblin-types --path ~/src/gnoblin/crates/gnoblin-types
```

Put this in `src/main.rs`. It takes the `portal.ui` slot and denies every request:

```rust skip="a program on the gnoblin-client crate, which the check's crate does not depend on"
use gnoblin_client::unix::{UnixTransport, socket_path};
use gnoblin_client::{Client, Event};
use gnoblin_model::Provider;
use gnoblin_types::Version;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // $GNOBLIN_IPC_SOCKET, or $XDG_RUNTIME_DIR/gnoblin/ipc.sock
    let path = socket_path(|name| std::env::var(name).ok())?;
    // Use the version from the `ipc` line of `gnoblinctl version`
    let mut client = Client::connect(UnixTransport::connect(&path)?, Version::new(0, 2, 0))?;
    client.claim_slot("portal.ui", Provider::Plugin)?;
    loop {
        if let Event::RequestOffered { request, subject, .. } = client.next_event()? {
            client.claim(request)?;
            // Draw your dialog for the app named in `subject` here, then answer
            client.answer(request, b"deny")?;
        }
    }
}
```

The program speaks one IPC version. A compositor refuses a client whose version it cannot serve, and the refusal names
both versions.

## Start it with the session

Only the session owner's connection can claim the slot, and any program that connects to the IPC socket as your user
is that connection. Start the program with the session, as [Autostart](/guides/autostart) describes, for example from a
systemd user unit.

One program holds the slot at a time:

- A second program that claims `portal.ui` while one holds it is refused.
- The holder gives the slot back with `release_slot`, or by disconnecting.

## Read the request

Each consent request arrives as `Event::RequestOffered` for the `portal.ui` slot:

| Field      | Content                                                                         |
| ---------- | ------------------------------------------------------------------------------- |
| `request`  | The id to pass to `claim` and `answer`.                                         |
| `slot`     | `portal.ui`.                                                                    |
| `title`    | The portal interface that asked, such as `Screenshot` or `ScreenCast`.          |
| `message`  | The question to show, written by the portal backend.                            |
| `subject`  | The app id of the caller, as UTF-8. It is empty when the caller has no app id.  |
| `deadline` | When the compositor takes the request back and hands it to the built-in dialog. |

Show `subject` as the identity of the app that asks. The portal backend verifies it from the caller's connection to the
session bus. Never show the app's own text as its identity.

## Answer it

Claim the request, then answer with exactly one of two byte strings:

| Answer  | Result                          |
| ------- | ------------------------------- |
| `allow` | The app gets what it asked for. |
| `deny`  | The app is refused.             |

Anything else, including `Allow`, `allow\n` and an empty answer, is not understood and never counts as consent.

## What your program cannot change

The compositor keeps these rules whatever your program does:

- Only the exact answer `allow` grants. Every failure ends in the built-in dialog, which opens with Deny focused.
- An `allow` within 500 ms of the offer counts as `deny`, so a click already in progress cannot accept it.
- Your program cannot change the app id the portal backend verified.
- The built-in dialog serves the request when your program declines it, gives an answer it does not understand, does not
  answer before the deadline, or disconnects while it holds the request.
- If the app gives up, the portal backend goes away or the session locks, the compositor tells your program the request
  ended and refuses a late answer. A lock refuses the request with `locked`.
- Any connection but the session owner's is refused when it claims the slot, answers or gives it back.
- The compositor records an allowed secret request, never your program, and a lock clears every secret grant.

## The passphrase prompt

The `prompt.secret` slot works the same way for the keyring's passphrase prompt. With no claimant, or when the claimant
leaves, the built-in passphrase prompt serves the request.
