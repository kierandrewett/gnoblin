//! Bundled plugin `system-dialogs`: the dialogs the compositor asks the user with.
//!
//! - a portal's consent (share the screen, take a screenshot, give an app its secret): who asks, what for, Deny and Allow;
//! - the keyring's passphrase prompt;
//! - polkit's authentication, which may ask several times in one request (a password, a token, again after a wrong one) and
//!   may offer several accounts.
//!
//! The plugin registers the dialog provider (`provider_register(PROVIDER_UI)`). The compositor keeps what is security: it
//! queues and checks the requests, routes every key and click to the dialog while one is up (no window or binding hears them),
//! shows the plugin's picture as its own top modal, marked secure so captures leave it out, runs PAM and polkit's helper
//! itself, and refuses a request the plugin does not answer in time. The plugin's code runs on its own thread, never on the
//! compositor's.
//!
//! The rules every dialog keeps are `gnoblin-dialog-api`'s ([`DialogQueue`]): Deny holds the first focus, Allow takes no click
//! or key until its arm delay has passed, and the typed passphrase is wiped as soon as it is sent or the step changes. This
//! plugin is only how the dialogs look ([`picture::Iced`]): iced's widgets, rendered on the CPU with tiny-skia, styled by the
//! `dialogs.style` section of `config.kdl` (the plugin's name is not `dialogs`, which is that core section's).
//!
//! To learn from: a dialog provider built on `gnoblin-dialog-api`, with the drawing kept apart from the rules.
//!
//! Turn it off with `system-dialogs false` in `config.kdl`: every portal request is then refused `no-ui`, the keyring stays
//! locked and polkit stays unauthenticated, until a dialog provider runs again.

mod picture;

use gnoblin::__private::{abi, api_of, ctx_of, last_error};
use gnoblin::Gnoblin;
use gnoblin_dialog_api::queue::DialogQueue;
use gnoblin_provider_wire::{export_ui, register};

/// The frame a dialog may take before the compositor says how large its output is, in pixels.
const FIRST_BOUNDS: (usize, usize) = (1280, 800);

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let host = g.host();
    let provider = DialogQueue::new(picture::Iced::default(), FIRST_BOUNDS.0, FIRST_BOUNDS.1);
    match register(
        api_of(host),
        ctx_of(host),
        abi::PROVIDER_UI,
        "system-dialogs",
        export_ui(Box::new(provider)),
        last_error,
    ) {
        Ok(true) => Ok(()),
        Ok(false) => {
            g.log("system-dialogs: another provider shows the dialogs; this one stays out of the way");
            Ok(())
        }
        Err(error) => Err(gnoblin::Fail::new(abi::E_ERR, error)),
    }
}
