//! A window manager for tests.
//!
//! [`Fallback`] cascades new windows, focuses on map and on click, rotates focus when the focused window goes, and fits maximised
//! and fullscreen windows to the output. It implements `gnoblin_wm_api::WindowManager` and names nothing of the compositor.
//!
//! Nothing in a session registers it: Gnoblin has no built-in window policy, so a session with no plugin placing and focusing
//! windows runs `gnoblin_wm_api::NullWm` (every window at the origin, none focused). The protocol tests, the WLCS harness and the
//! parity runs register it as the window manager a plugin would be, to have windows placed and focused without loading one.

mod cascade;
mod fallback;

pub use fallback::Fallback;

use gnoblin_wm_api::WindowManagerFactory;

/// The factory that names this provider, for a test configuration that sets it as its window manager.
#[must_use]
pub fn factory() -> WindowManagerFactory {
    WindowManagerFactory::new(|| Box::new(Fallback::default()))
}

/// The factory of a [`Fallback::allowing_new_windows`]: every new window takes the focus, as with a plugin's
/// `focus-new-windows "allow"`.
#[must_use]
pub fn factory_allowing_new_windows() -> WindowManagerFactory {
    WindowManagerFactory::new(|| Box::new(Fallback::allowing_new_windows()))
}
