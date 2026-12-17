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
//! - [`PLACEMENT_HOLD_MS`] pass on the composer's clock;
//! - the plugin host lets go of the tree.
//!
//! The window's map fade starts when the hold ends, so the hold does not eat into the fade.
//!
//! A session with no plugin host holding the tree holds nothing, and a window appears where the window-manager record put it.
//!
//! # Failure modes
//!
//! 1. **The host never says.** A plugin host that is never quiet (a callback that posts itself again for ever) or a plugin whose
//!    callback never returns costs each new window [`PLACEMENT_HOLD_MS`]; the window then appears where the tree put it.
//! 2. **The plugin goes.** Nobody is left to place the window, so every held window is let go with the tree.
//! 3. **The window unmaps or closes while held.** The node goes with its hold.
//! 4. **The session was still.** The loop sleeps until a client wakes it, and reads the commit that makes the node before the turn
//!    moves the clock on by the whole time it slept. A wait counted from the clock as it stood would end in that turn, before the
//!    plugin host heard of the window; the wait starts at the request instead (`Composer::start_new_placing`), as an animation
//!    started in that turn does.

use super::*;

/// How long a new window waits for the plugin to place it, in milliseconds of the composer's clock.
///
/// The plugins place a new window in a chain: the layout writes its first spot, then the window frame and the rules write theirs
/// after the transactions before them have been answered, one transaction in flight at a time, so each link costs a compositor frame
/// and a turn of the plugin host. In a release build on a four-core machine the chain takes 15 to 50 ms and the first frame comes
/// a few milliseconds after it, but a machine that stalls a thread for 100 ms or more stretches it: of 120 release runs one in
/// twelve took over 100 ms from the first buffer to the first frame, and the slowest 240 ms. A debug build takes 140 to 160 ms. A
/// window that outwaits the cap appears where the tree has it, before the plugins' last write, so the wait is set above those
/// stalls: long enough that the chain finishes on a loaded host, and short enough that a window nobody places appears within a
/// third of a second. A host that never has an idle turn costs each new window the whole wait.
pub const PLACEMENT_HOLD_MS: u64 = 300;

/// How many of a window's first drawn frames are logged, with where each shows the window.
const FIRST_FRAMES: u32 = 6;

/// A window whose node is held until the plugin places it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Placing {
    /// The composer's clock when the node was made.
    made_ms: u64,
    /// The composer's clock when the wait is over.
    until_ms: u64,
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
            entry.placing = Some(Placing {
                made_ms: self.view_clock_ms,
                until_ms: self.view_clock_ms.saturating_add(PLACEMENT_HOLD_MS),
                fade_ms,
            });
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

    /// The composer's clock moved on from `before_ms`, and `skipped_ms` of that step passed before this turn's requests were
    /// handled. A window made since the clock last moved was made by one of those requests (a client's commit is read before the
    /// turn advances the clock), so its wait starts at its request: the time the loop slept before it, which after an idle
    /// stretch is seconds, is not counted against it, as an animation started in the same turn does not count it either.
    pub(super) fn start_new_placing(&mut self, before_ms: u64, skipped_ms: u64) {
        for entry in self.windows.values_mut() {
            if let Some(placing) = entry.placing.as_mut().filter(|placing| placing.made_ms == before_ms) {
                placing.until_ms = placing.until_ms.saturating_add(skipped_ms);
            }
        }
    }

    /// Lets the windows whose wait is over go, by the composer's clock.
    pub(super) fn expire_placing(&mut self) {
        let now = self.view_clock_ms;
        let expired: Vec<WindowId> = self
            .windows
            .iter()
            .filter(|(_, entry)| entry.placing.is_some_and(|placing| placing.until_ms <= now))
            .map(|(window, _)| *window)
            .collect();
        for window in expired {
            self.release_placing(window, "the wait for the plugin host ran out");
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

    /// How long until the earliest held window's wait is over, in milliseconds of the composer's clock: what the loop wakes for
    /// while nothing else moves. `None` when no window is held.
    #[must_use]
    pub fn next_placing_end_ms(&self) -> Option<u64> {
        let now = self.view_clock_ms;
        self.windows
            .values()
            .filter_map(|entry| entry.placing)
            .map(|placing| placing.until_ms.saturating_sub(now))
            .min()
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
