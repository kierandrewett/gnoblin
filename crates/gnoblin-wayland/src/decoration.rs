//! `xdg-decoration`: who draws a window's frame.
//!
//! The protocol crate (`gnoblin-wayland-zxdg-decoration-v1`) holds the global and the answer's rule. This module is the
//! compositor's side: it records what a toplevel's client asked for on the window record, and sends each window the
//! decoration the session draws for it now, publishing it on the window's node. With no plugin drawing decorations
//! every client that asked is told server-side and nobody draws a frame (`none`). An X11 window has no protocol to ask
//! with: it is `server` while a plugin draws decorations, unless its `_MOTIF_WM_HINTS` say it has none of its own to
//! want, which makes it `client`.

use gnoblin_types::WindowId;
use gnoblin_wayland_protocols::zxdg_decoration_v1::{is_server_side, negotiated, send_mode};
use gnoblin_wayland_types::decoration::{DecorationWanted, WindowDecoration};
use smithay::wayland::shell::xdg::ToplevelSurface;
use smithay::xwayland::xwm::X11Surface;

use crate::State;
use crate::log;
use crate::state::Managed;

/// Whether an X11 client drew its own frame and asked for none: its `_MOTIF_WM_HINTS` name no decoration at all, which is
/// what GTK and Qt set on a window that has its own header bar (and `_GTK_FRAME_EXTENTS` for its shadow). X11 has no
/// decoration protocol, so this is how such a client says "I draw the frame": a window manager that framed it anyway would
/// put a second title bar over the client's own.
fn draws_its_own_frame(surface: &X11Surface) -> bool {
    surface.is_decorated()
}

impl State {
    /// Records what a toplevel's client asked for with `xdg-decoration` and answers it.
    pub(crate) fn decoration_asked(&mut self, toplevel: &ToplevelSurface, wanted: DecorationWanted) {
        let Some(window) = self.window_of(toplevel.wl_surface()) else {
            return;
        };
        if let Some(entry) = self.windows.get_mut(&window) {
            entry.decoration_asked = Some(wanted);
            entry.xdg_decoration = true;
        }
        self.apply_decoration(window);
    }

    /// Sends a window the decoration the session draws for it now, and publishes it on the node: the answer a
    /// Wayland client that bound the manager hears, and the frame the plugin gives an X11 window.
    pub(crate) fn apply_decoration(&mut self, window: WindowId) {
        let available = self.composer.decorations_available();
        let Some(entry) = self.windows.get(&window) else {
            return;
        };
        let (wanted, decoration) = match &entry.surface {
            Managed::X11(surface) => (
                DecorationWanted::Unset,
                if draws_its_own_frame(surface) {
                    WindowDecoration::Client
                } else if available {
                    WindowDecoration::Server
                } else {
                    WindowDecoration::None
                },
            ),
            Managed::Wayland(toplevel) => match entry.decoration_asked {
                // No decoration object: the client draws what it draws and was told nothing.
                None => (DecorationWanted::Unset, WindowDecoration::Client),
                Some(wanted) => {
                    let decoration = negotiated(wanted, available);
                    // Only an `xdg-decoration` object is answered in the toplevel's configure. A client that asked with
                    // KDE's protocol alone hears its answer there, below; a mode written into its toplevel's state
                    // sent it a configure for nothing at each ask, and GTK 3 asks twice while it maps, so Firefox's
                    // first window took three configures before its first buffer and opened at its minimum size.
                    if entry.xdg_decoration {
                        send_mode(toplevel, decoration);
                    }
                    (wanted, decoration)
                }
            },
        };
        self.composer.set_window_decoration(window, wanted, decoration);
        // A client that speaks KDE's older protocol hears the same answer.
        let surface = self.windows.get(&window).and_then(|entry| match &entry.surface {
            Managed::Wayland(toplevel) => Some(toplevel.wl_surface().clone()),
            Managed::X11(_) => None,
        });
        if let Some(surface) = surface {
            gnoblin_wayland_protocols::org_kde_kwin_server_decoration::announce(
                self,
                &surface,
                is_server_side(decoration),
            );
        }
    }

    /// Puts a window's decoration answer back in its toplevel's pending state before an initial configure. Smithay
    /// resets a toplevel that commits no buffer (it unmapped) and configures it afresh; without this, that configure
    /// would tell an `xdg-decoration` client client-side whatever it was answered before, and it would draw a frame.
    pub(crate) fn pend_decoration(&self, window: WindowId) {
        let available = self.composer.decorations_available();
        let Some(entry) = self.windows.get(&window) else {
            return;
        };
        if let (Managed::Wayland(toplevel), Some(wanted), true) =
            (&entry.surface, entry.decoration_asked, entry.xdg_decoration)
        {
            send_mode(toplevel, negotiated(wanted, available));
        }
    }

    /// Keeps the windows' answers in line with whether the plugin draws decorations. The plugin's declaration is
    /// released when the plugin host no longer holds the tree (its connection dropped, or it crashed), and a change in
    /// whether decorations are available is sent to every window, so a reload that turns them off or on never leaves
    /// a window that asked for server-side without a frame.
    pub(crate) fn follow_decorations_available(&mut self) {
        if !self.composer.holder_attached() && self.composer.decorations_declared() {
            self.composer.release_decorations_declared();
        }
        let available = self.composer.decorations_available();
        if available == self.decorations_seen {
            return;
        }
        self.decorations_seen = available;
        // The KDE protocol's default mode is always server: with a plugin drawing the plugin draws the frame, and
        // without one nobody does. Only the windows' answers change.
        let windows: Vec<WindowId> = self.windows.keys().copied().collect();
        for window in windows {
            self.apply_decoration(window);
        }
        log::debug!(area = "decoration", available, "the plugin's decorations changed");
    }
}
