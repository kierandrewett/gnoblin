//! A new window's first frame: the compositor holds the window's node out of the picture until the plugin host has said the window
//! is placed, so no frame shows it anywhere else.
//!
//! The plugins learn of a window in the batch that announces its node. Where each puts it (the layout's first spot, then a rule's
//! centre or cascade, which waits for every plugin to have heard of the window) arrives as transactions that apply at the start of
//! later frames. Drawn at once, the node would stand where the tree first puts it (the origin of the plane) and then at each place
//! in turn, and the plugins' placement would read as the window moving there from the corner. The window is held instead: the
//! scene keeps the node and its subtree out of the picture and out of hits ([`Scene::set_held`]), the tree still shows the node as
//! visible, and the hold ends at the first of:
//!
//! - the plugin host says the window is placed (`placed` op, see the session in `gnoblin-core-impl`): it has run every callback the
//!   window's arrival brought, and the posts and timers they made, and the transaction that says so carries their last writes, so
//!   the frame that applies it draws the window where it stays;
//! - the plugin host lets go of the tree.
//!
//! No clock ends a hold. A window is drawn when its place is decided and not before, however long the plugins take: a machine
//! that stalls the plugin thread for half a second (a loaded one, a debug build) shows the window half a second later, in its
//! place, instead of at the origin and then in its place.
//!
//! The window's map fade starts when the hold ends, so the hold does not eat into the fade.
//!
//! A session with no plugin host holding the tree holds nothing, and a window appears where the window-manager record put it.
//!
//! # Failure modes
//!
//! 1. **The host never says.** A plugin host whose thread hangs in a callback is let go of by the compositor once what it has for
//!    the plugins has waited untaken for 30 s (`gnoblin-core-impl`'s `budget.rs`), which is the host letting go of the tree (2):
//!    every held window is drawn where the tree has it then. A plugin that keeps the host from ever idling with short callbacks (a
//!    timer due at once that arms itself again for ever) is a plugin fault, and until it stops no new window is drawn: a window is
//!    never drawn where nobody decided it should stand.
//! 2. **The plugin goes.** Nobody is left to place the window, so every held window is let go with the tree.
//! 3. **The window unmaps or closes while held.** The node goes with its hold.

use super::*;

/// How many of a window's first drawn frames are logged, with where each shows the window.
const FIRST_FRAMES: u32 = 6;

/// A window whose node is held until the plugin places it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Placing {
    /// How long the map fade takes once the hold ends, or `None` when the window does not fade in.
    fade_ms: Option<u32>,
}

impl Composer {
    /// A window's node was made. While the plugin host holds the tree the node is held until the plugin places it, and the map fade
    /// (`fade_ms`) waits for the hold to end. Returns whether the node is held.
    pub(super) fn hold_for_placement(&mut self, window: WindowId, node: NodeId, fade_ms: Option<u32>) -> bool {
        self.first_frames.insert(window, 0);
        let holds = self.scene.holder_attached();
        let at = self
            .scene
            .transform(node)
            .map(|t| (t.base.offset.x, t.base.offset.y, t.opacity));
        log::debug!(area = "window", %window, %node, ?at, held = holds, "the window's node was made");
        if !holds || self.scene.set_held(node, true).is_err() {
            return false;
        }
        if let Some(entry) = self.windows.get_mut(&window) {
            entry.placing = Some(Placing { fade_ms });
        }
        true
    }

    /// Whether the window is held until the plugin places it: nothing of it is drawn, hit, answered a frame callback or
    /// reported presented.
    #[must_use]
    pub fn window_placing(&self, window: WindowId) -> bool {
        self.windows.get(&window).is_some_and(|entry| entry.placing.is_some())
    }

    /// The windows held until the plugin places them.
    pub fn placing_windows(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.windows
            .iter()
            .filter(|(_, entry)| entry.placing.is_some())
            .map(|(window, _)| *window)
    }

    /// The plugin host said these window nodes are placed: the held ones among them are let go, to be drawn in this frame where the
    /// plugins put them.
    pub fn release_placed(&mut self, nodes: &[NodeId]) {
        for node in nodes {
            let held = self
                .windows
                .iter()
                .find(|(_, entry)| entry.node == Some(*node) && entry.placing.is_some())
                .map(|(window, _)| *window);
            if let Some(window) = held {
                self.release_placing(window, "the plugin host said it was placed");
            }
        }
    }

    /// Lets every held window go: the plugin host let go of the tree.
    pub(super) fn release_all_placing(&mut self) {
        let held: Vec<WindowId> = self
            .windows
            .iter()
            .filter(|(_, entry)| entry.placing.is_some())
            .map(|(window, _)| *window)
            .collect();
        for window in held {
            self.release_placing(window, "the plugin host let go of the tree");
        }
    }

    /// Ends a window's hold: its node is drawn from the next frame, and its map fade starts.
    fn release_placing(&mut self, window: WindowId, why: &str) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let (Some(placing), Some(node)) = (entry.placing.take(), entry.node) else {
            return;
        };
        let _ = self.scene.set_held(node, false);
        if let Some(ms) = placing.fade_ms {
            // A commit during the hold landed the window's opacity at once; the fade starts from transparent again.
            if let Some(mut transform) = self.scene.transform(node).copied() {
                transform.opacity = 0.0;
                let _ = self.scene.set_transform(node, transform);
            }
            self.retarget_over(window, true, ms);
        }
        let at = self.scene.transform(node).map(|t| (t.base.offset.x, t.base.offset.y));
        log::debug!(area = "window", %window, %node, ?at, why, "the window's hold ended");
    }

    /// Logs how far the mesh bends each new window in the frames that open it, after the frame hooks have set this frame's values: the
    /// farthest any point of the mesh moves. A frame value never reaches the tree, so this is where a reader sees the bend.
    pub(super) fn note_first_bends(&self) {
        for window in self.first_frames.keys() {
            let Some(node) = self.windows.get(window).and_then(|entry| entry.node) else {
                continue;
            };
            let Some(mesh) = self.scene.mesh(node) else {
                continue;
            };
            let reach = mesh.reach();
            let bend = reach.left.max(reach.top).max(reach.right).max(reach.bottom);
            log::debug!(area = "window", %window, %node, bend, "a frame bends the window");
        }
    }

    /// Logs where each of the first frames that draw a new window shows it: `dirty` are the nodes that changed since the last frame.
    pub(super) fn note_first_draws(&mut self, dirty: &BTreeSet<NodeId>) {
        self.first_frames.retain(|window, _| self.windows.contains_key(window));
        let drawn: Vec<(WindowId, NodeId)> = self
            .first_frames
            .keys()
            .filter_map(|window| {
                let node = self.windows.get(window)?.node?;
                (dirty.contains(&node) && self.scene.drawn(node)).then_some((*window, node))
            })
            .collect();
        for (window, node) in drawn {
            let at = self
                .scene
                .transform(node)
                .map(|t| (t.base.offset.x, t.base.offset.y, t.opacity));
            let frames = self.first_frames.entry(window).or_default();
            *frames += 1;
            let frame = *frames;
            if frame >= FIRST_FRAMES {
                self.first_frames.remove(&window);
            }
            log::debug!(area = "window", %window, %node, ?at, frame, "a frame draws the window");
        }
    }
}
