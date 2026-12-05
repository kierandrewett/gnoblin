//! What the runtime reads of the session: whether it is locked, and where the pointer is.

use super::Runtime;

impl Runtime {
    /// The tree's lock nodes.
    fn locks(&self) -> Vec<gnoblin_core::host::Node> {
        let Ok(root) = self.g.root() else {
            return Vec::new();
        };
        root.children()
            .unwrap_or_default()
            .into_iter()
            .filter(|child| child.class_name().is_ok_and(|name| name == "lock"))
            .collect()
    }

    /// Whether the session is locked or about to be.
    pub(crate) fn locked(&self) -> bool {
        self.locks().iter().any(|lock| {
            lock.get_bool("engaged").unwrap_or(false) || lock.get_text("state").is_ok_and(|state| state != "not-locked")
        })
    }

    /// The session lock's state as the compositor last published it: `not-locked` while the tree has no lock node.
    pub(crate) fn lock_state(&self) -> String {
        self.locks()
            .first()
            .and_then(|lock| lock.get_text("state").ok())
            .filter(|state| !state.is_empty())
            .unwrap_or_else(|| "not-locked".to_owned())
    }

    /// The pointer's place in logical screen pixels, or `None` when the tree has no seat.
    pub(crate) fn pointer_place(&self) -> Option<(f64, f64)> {
        crate::nodes::pointer(&self.g)
    }
}
