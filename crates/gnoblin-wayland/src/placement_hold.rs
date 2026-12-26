//! The compositor's side of a new window held until the plugin places it.
//!
//! The composer keeps the window's node out of the picture and lets it go when the plugin host says the window is placed
//! (`gnoblin-backend`'s `compose/placement.rs`). The session adds one thing the composer cannot know:
//!
//! - A held window's client is sent one configure, when the hold ends. The plugins answer a new window over several transactions
//!   (the focus policy activates it, the layout places and sizes it, a rule maximises it), and a configure for each would have the
//!   client ack and draw once per transaction, at sizes nobody shows. Every configure the window would have been sent while held
//!   is kept, and the one sent in the frame that first draws it carries all of them. The initial configure is not held: the
//!   client cannot map before it, and the hold starts only once the window has mapped. A size the plugins write while the window
//!   is held that is the size its client chose is left out of that configure (`window_request.rs`): the client keeps choosing its
//!   own size, as its initial configure let it.
//!
//! # Failure modes
//!
//! 1. **The hold ends in a later transaction of the same frame.** The windows held as the frame's tree work starts keep their
//!    configures until that work is done, so an activation that follows the transaction ending the hold joins the same configure.
//! 2. **The window unmaps or closes while held.** Its kept configure is dropped: an unmapped toplevel is configured afresh when it
//!    maps again.

use std::collections::BTreeMap;

use smithay::utils::Serial;
use smithay::wayland::shell::xdg::ToplevelSurface;

use gnoblin_types::WindowId;

use crate::log;
use crate::state::{PendingConfigure, State};

/// The windows whose configures wait for the end of their hold.
#[derive(Debug, Default)]
pub(crate) struct HeldConfigures {
    /// Each window, with when its kept configure goes out.
    windows: BTreeMap<WindowId, Resend>,
}

/// When a configure goes out. A window's kept configure goes out at the end of its hold by the most demanding of the configures
/// kept for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Resend {
    /// When the pending state differs from the state last sent.
    IfChanged,
    /// Whatever the state: a client that asked for its resizable edges is told them in a configure.
    Always,
}

impl State {
    /// Keeps the configures of every window held as the frame's tree work starts until [`Self::send_held_configures`], even when a
    /// transaction of this frame ends the hold.
    pub(crate) fn hold_configures_of_placing(&mut self) {
        for window in self.composer.placing_windows() {
            self.held_configures.windows.entry(window).or_insert(Resend::IfChanged);
        }
    }

    /// Sends `toplevel`, the toplevel of `window`, a configure with its pending state, or keeps it for the end of the window's hold
    /// ([`Self::send_held_configures`]) and returns `None`. A kept configure goes out at the end of the hold as `resend` says; one
    /// sent now goes out whatever the state, as its caller decided.
    pub(crate) fn send_toplevel_configure(
        &mut self,
        window: WindowId,
        toplevel: &ToplevelSurface,
        resend: Resend,
    ) -> Option<Serial> {
        if self.configures_held(window) {
            let kept = self.held_configures.windows.entry(window).or_insert(resend);
            *kept = (*kept).max(resend);
            return None;
        }
        Some(crate::extension::send_configure(toplevel))
    }

    /// Whether the window's configures are kept for the end of its hold: it is held, or its hold ended in this frame's tree work.
    pub(crate) fn configures_held(&self, window: WindowId) -> bool {
        self.composer.window_placing(window) || self.held_configures.windows.contains_key(&window)
    }

    /// Sends each window whose hold has ended the one configure its pending state makes, as its [`Resend`] says. The frame being
    /// drawn waits, briefly, for the client to commit it, as it does for a size the plugin wrote. Returns whether any was sent.
    pub(crate) fn send_held_configures(&mut self) -> bool {
        let ended: Vec<(WindowId, Resend)> = self
            .held_configures
            .windows
            .iter()
            .filter(|(window, _)| !self.composer.window_placing(**window))
            .map(|(window, resend)| (*window, *resend))
            .collect();
        let mut sent = false;
        for (window, resend) in ended {
            self.held_configures.windows.remove(&window);
            let Some(toplevel) = self.toplevel_of(window) else {
                continue;
            };
            if !toplevel.is_initial_configure_sent() || (resend == Resend::IfChanged && !toplevel.has_pending_changes())
            {
                continue;
            }
            let serial = crate::extension::send_configure(&toplevel);
            self.configured.retain(|(configured, _)| *configured != window);
            self.configured
                .push((window, PendingConfigure::Toplevel(toplevel, serial)));
            log::debug!(area = "window", %window, "the configure held for the window's placement was sent");
            sent = true;
        }
        sent
    }
}
