//! A closed window the plugin keeps for its close animation: the window node's `linger_ms`, `closed` and `release`.
//!
//! A move out of `compose.rs` like `seat_input.rs`. When the client destroys a window whose node has a `linger_ms` above
//! zero, and the plugin host holds the tree, the composer keeps the node and draws the window's last picture in it, as it
//! does for its own close fade, but plays nothing: the node's `closed` turns true and the plugin animates the node as it
//! likes. The node goes when the plugin calls `release`, when `linger_ms` has passed on the composer's clock, when the plugin
//! host lets go of the tree, or when the session locks (`Composer::release_lingering`), whichever comes first.
//!
//! # Failure modes
//!
//! 1. **The plugin never releases.** The time runs out and the window goes; `linger_ms` is held to [`MAX_LINGER_MS`], so no
//!    write keeps a dead window on screen for long.
//! 2. **The session locks over a lingering window.** The compositor releases every lingering window as the lock comes up,
//!    so nothing of a closed window is kept behind the lock.
//! 3. **The plugin goes.** Nobody is left to animate or release the window, so the compositor releases it.

use super::*;

/// The longest a closed window lingers, whatever its `linger_ms` says: ten seconds.
pub const MAX_LINGER_MS: i64 = 10_000;

impl Composer {
    /// Keeps a window the client destroyed, when its node asks to linger and the plugin host holds the tree: the node draws
    /// the window's last picture, its `closed` turns true, and it goes when released or after `linger_ms`. Whether it
    /// lingers; a window with no node, no picture or no `linger_ms` does not.
    pub(super) fn linger(&mut self, window: WindowId) -> bool {
        let Some(node) = self.windows.get(&window).and_then(|entry| entry.node) else {
            return false;
        };
        if !self.scene.holder_attached() {
            return false;
        }
        let asked = match self.scene.value(node, member::window::LINGER_MS) {
            Some(TreeValue::Int(ms)) => (*ms).min(MAX_LINGER_MS),
            _ => 0,
        };
        let Ok(ms) = u64::try_from(asked) else {
            return false;
        };
        if ms == 0 {
            return false;
        }
        let Some(closing) = self.picture(window, CloseEnd::Remove) else {
            return false;
        };
        self.cancel_tracks(window);
        // The client is gone, so the buffers of its popups and subsurfaces may go at any moment: they leave now, as they do
        // for the compositor's own close fade.
        self.drop_tree_nodes(window);
        if let Some(entry) = self.windows.get_mut(&window) {
            entry.content = None;
            entry.buffer = None;
            entry.closing = Some(closing);
            entry.snapshot_key = Some(ContentTrack::snapshot_key());
        }
        self.lingering.insert(window, self.view_clock_ms.saturating_add(ms));
        self.write(node, member::window::CLOSED, TreeValue::Bool(true));
        true
    }

    /// Whether `window` is a closed window the plugin keeps.
    #[must_use]
    pub fn is_lingering(&self, window: WindowId) -> bool {
        self.lingering.contains_key(&window)
    }

    /// Lets a lingering window go now: its node and picture are removed. A window that is not lingering is left alone.
    pub fn release_lingering(&mut self, window: WindowId) {
        if self.lingering.remove(&window).is_some() {
            self.remove_window(window);
        }
    }

    /// Lets every lingering window go: the session locked, or the plugin host let go of the tree.
    pub fn release_all_lingering(&mut self) {
        let windows: Vec<WindowId> = self.lingering.keys().copied().collect();
        for window in windows {
            self.release_lingering(window);
        }
    }

    /// Lets the lingering windows whose time ran out go, by the composer's clock.
    pub(super) fn expire_lingering(&mut self) {
        let now = self.view_clock_ms;
        let expired: Vec<WindowId> = self
            .lingering
            .iter()
            .filter(|(_, deadline)| **deadline <= now)
            .map(|(window, _)| *window)
            .collect();
        for window in expired {
            self.release_lingering(window);
        }
    }

    /// The earliest time a lingering window's time runs out, in milliseconds from now on the composer's clock: what the loop
    /// wakes for while nothing else moves. `None` when no window lingers.
    #[must_use]
    pub fn next_linger_end_ms(&self) -> Option<u64> {
        let now = self.view_clock_ms;
        self.lingering
            .values()
            .min()
            .map(|deadline| deadline.saturating_sub(now))
    }
}
