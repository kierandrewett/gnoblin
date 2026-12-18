# Dialogs

The bundled `system-dialogs` [plugin](/plugins) draws the dialogs that ask you something:

| Dialog                 | When it opens                                                                        |
| ---------------------- | ------------------------------------------------------------------------------------ |
| Consent                | An app asks to capture the screen, take a screenshot, control input or read a secret |
| Passphrase prompt      | The keyring needs its passphrase to unlock                                           |
| Polkit password prompt | An action needs authentication; it can ask again and offers a choice of accounts     |

While a dialog is open, it stays out of screen captures, receives every key and click, and has Deny focused.

With the plugin off (`system-dialogs false`), failed or hung, nothing can ask you: every consent request is refused, the
keyring stays locked and polkit stays unauthenticated.

You can change what happens in three ways:

- [Change how the dialogs look](#change-how-the-dialogs-look) in `config.kdl`.
- [Refuse a request from a plugin](#refuse-a-request-from-a-plugin) that decides which apps may ask.
- [Replace the dialogs with your own program](/guides/dialog-programs) that draws the consent and passphrase dialogs.

## Change how the dialogs look

The `dialogs` section of [config.kdl](/guides/configuration-files) styles all three dialogs. Saving the file applies it at
once. Every setting is optional and goes in `dialogs { style { ... } }`:

```kdl
// ~/.config/gnoblin/config.kdl
dialogs {
    style {
        // Rounder corners and a purple primary button
        radius 12
        accent "purple"
        // Larger monospace text
        font {
            family "monospace"
            size 14
        }
        // Deny and Allow at the end of the row, and the dialog 25% larger
        button-layout "end"
        scale 1.25
    }
}
```

![A consent dialog in monospace type with a purple Allow button, Deny and Allow at the end of the row, over a pale gradient](../images/gnoblin-dialog-consent-style.png)

| Setting         | Accepted values                      | Default           | Drawn as                       |
| --------------- | ------------------------------------ | ----------------- | ------------------------------ |
| `radius`        | Whole number, `0` to `1000` points   | The stock radius  | `0` to `24`                    |
| `accent`        | A named accent, `#rgb` or `#rrggbb`  | The stock accent  | As given, or lighter or darker |
| `font.family`   | A family name of up to 64 characters | Proportional face | `monospace`, or proportional   |
| `font.size`     | Whole number, `1` to `1000` points   | The stock size    | `12` to `32`                   |
| `button-layout` | `start`, `end`, `stretch`, `stacked` | The stock layout  | As given                       |
| `scale`         | Number, `0.1` to `100`               | `1`               | `1` to `3`                     |

A dialog stays safe whatever the file asks for. The **Drawn as** column is the range it draws, and a value outside it is
moved to the nearest end. `scale` never draws smaller than stock unless the screen is too small to show the whole dialog.

The named accents are `blue`, `teal`, `green`, `yellow`, `orange`, `red`, `pink`, `purple` and `slate`.

An accent too close to the dialog's own colour is moved toward white or black until it stands out, and the text on it is
black or white, whichever reads better.

`font.family` accepts these values:

| Value                 | Face                                                                       |
| --------------------- | -------------------------------------------------------------------------- |
| `monospace` or `mono` | Hack                                                                       |
| Any other name        | Fira Sans; the plugin carries both faces, so installed fonts do not matter |

`button-layout` accepts these values. Deny is first in every layout, holds the initial focus, and is never smaller than
Allow:

| Value     | Placement                            |
| --------- | ------------------------------------ |
| `start`   | Side by side at the start of the row |
| `end`     | Side by side at the end of the row   |
| `stretch` | Each button takes half the row       |
| `stacked` | One above the other                  |

## Refuse a request from a plugin

A plugin can look at each request before its dialog opens and refuse it. It cannot allow a request, answer for you or
see a passphrase.

This plugin refuses every screenshot request except Flameshot's. It is a whole `src/lib.rs`; [Write a plugin](/write-a-plugin)
shows how to build it and load it into your session:

```rust
use gnoblin::{DialogListenerHandlers, Gnoblin};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?;
    let dialogs = g.dialogs()?;
    let listener = DialogListenerHandlers {
        // Runs for each consent request, before the dialog opens
        on_consent_request: Some(Box::new(|_, request| {
            if request.subject()? == "Screenshot" && request.app_id()? != "org.flameshot.Flameshot" {
                // The app is told no; the reason only goes to the log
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

With the plugin loaded, a screenshot request from any other app fails at once and no dialog opens. Flameshot still gets
the consent dialog.

### Choose which requests to hear

`DialogListenerHandlers` has one optional field per request kind. A field you leave as `None` leaves those requests to
the built-in dialog.

| Field                | Called before               | `subject` holds                             |
| -------------------- | --------------------------- | ------------------------------------------- |
| `on_consent_request` | A consent dialog opens      | The portal interface, such as `Screenshot`  |
| `on_secret_request`  | The passphrase prompt opens | The app's own prompt text, not its identity |

### Read the request

The handler receives a `DialogRequest`. Each property is read with a method of the same name:

| Property   | Type           | Value                                                                       |
| ---------- | -------------- | --------------------------------------------------------------------------- |
| `kind`     | `DialogKind`   | `Consent` (consent dialog), `Secret` (passphrase prompt) or `Auth` (polkit) |
| `app_id`   | text           | The app id the compositor verified; empty when the request names none       |
| `subject`  | text           | What is asked about, as in the table above                                  |
| `deadline` | number, ms     | When the compositor takes the request back, on its own clock                |
| `open`     | `true`/`false` | Whether a refusal is still heard                                            |

### Refuse it

`decline_with(reason)` refuses the request: the app is told it was refused and the dialog never opens. `reason` is
optional text for the log; the app never sees it. `decline()` does the same without a reason.

The plugin has 250 ms from the offer. The first refusal wins, and a refusal after that window does nothing. There is no
call that allows a request.

A handler that does nothing, fails or runs out of time leaves the request to the built-in dialog, and the other
listeners still run.

Deny stays first and focused, Allow keeps its 500 ms delay, and the dialog still names the asking app whatever a plugin
does. See [Dialogs](/reference/core/dialogs) and [DialogRequest](/reference/core/dialog-request).

## Next: desktop services

[Desktop services](/guides/desktop-services) covers the keyring, portals and location that answer apps.
