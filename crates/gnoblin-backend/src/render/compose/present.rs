//! A window's presented rectangle: the rectangle the window shows while a timed write of the plugin moves its position or size, drawn
//! from the compositor's clock and not from the client's.
//!
//! A plugin that maximises, restores, snaps or lays out a window writes the new `x`, `y`, `width` and `height` once, timed
//! (`set_timed`, or a transition). The tree holds the rectangle it ends at from that moment: the client is configured with the
//! final size at once, and a reader of the tree sees where the window is going. What the scene draws travels there on the curve the
//! write names: the compositor plays one track per number, from where the node is drawn now (a write that comes mid-motion turns it
//! round from the presented rectangle, with no jump and no queue), and the node's rectangle is the presented one.
//!
//! # What the presented rectangle changes
//!
//! A window is _presenting_ from a timed write of its size until its client has drawn the size the node ended at. Meanwhile:
//!
//! - The client's picture is drawn stretched to the node's rectangle ([`Composer::presented_scale`]), on the GPU: the window grows
//!   or shrinks on the curve however slowly the client redraws. The picture is what the client last committed.
//! - Nodes pinned to the window follow the presented size every frame ([`Composer::shown_size`]), so a titlebar and its buttons are
//!   at the window's edges in every frame of the motion.
//! - A pointer over the window lands where the stretched picture shows that point ([`Composer::presented_scale`]).
//! - A commit that gives the window a new size while it is presented does not jump: the picture shown until then stays, and fades
//!   out over the new one ([`Dissolve`]).
//! - The tree keeps the size the plugin wrote. The size the client drew is the node's `committed_size`.
//!
//! The window stops presenting when the tracks have ended and the client has drawn the size the node ended at, or when the plugin
//! writes the size plainly. A client that never draws it keeps showing its last picture stretched to the rectangle the plugin asked
//! for.
//!
//! # Failure modes
//!
//! 1. The client draws a size other than the one it was asked for (a terminal draws whole cells): the node takes the drawn size
//!    when the client answers the newest configure ([`Composer::follow_client_size`]), as it does for any resize.
//! 2. A commit comes while the window presents: the node keeps the presented rectangle, the commit sets no bounds, and the tree's
//!    size is not rewritten with the size the client drew.
//! 3. The window is hidden or loses its node: the state goes with the node ([`WindowNode::forget_node`]).

use super::*;

/// How long the picture a window showed before its client committed a new size fades out over the new one, in milliseconds.
pub(super) const DISSOLVE_MS: u64 = 120;

/// The picture a window showed before its client committed a new size while it was presented, drawn under the live one with the
/// live one fading in.
#[derive(Clone, Debug)]
pub(super) struct Dissolve {
    source: SurfaceSource,
    content: Content,
    key: Arc<ContentKey>,
    /// Where the window geometry started in that picture, and the size of the geometry.
    offset: (i32, i32),
    frame: Size,
    /// The composer's clock when the picture was kept.
    from_ms: u64,
}

/// `rect` scaled by `scale` about the node's corner, at whole pixels: both edges are rounded, so neighbouring rectangles stay
/// neighbours.
pub(super) fn stretched(rect: Rect, scale: (f64, f64)) -> Rect {
    if scale == (1.0, 1.0) {
        return rect;
    }
    let edge = |at: i32, length: u32, factor: f64| {
        let near = (f64::from(at) * factor).round();
        let far = (f64::from(at) * factor + f64::from(length) * factor).round();
        (near as i32, (far - near).max(0.0) as u32)
    };
    let (x, width) = edge(rect.x, rect.width, scale.0);
    let (y, height) = edge(rect.y, rect.height, scale.1);
    Rect::new(x, y, width, height)
}

impl Composer {
    /// Whether the plugin plays a timed write of the node's width or height.
    pub(super) fn size_track_running(&self, node: NodeId) -> bool {
        self.plugin_tracks.contains_key(&(node, VisualProperty::Width))
            || self.plugin_tracks.contains_key(&(node, VisualProperty::Height))
    }

    /// The size the plugin wants the window to have: what its timed write ends at while one plays, else the node's size. The
    /// client is asked for this size, not for the size on its way.
    pub(super) fn target_node_size(&self, window: WindowId) -> Option<(u32, u32)> {
        let node = self.windows.get(&window)?.node?;
        let bounds = self.scene.bounds(node)?;
        if !self.size_track_running(node) {
            return Some((bounds.width, bounds.height));
        }
        let held = |key: &str, now: u32| match self.scene.value(node, key) {
            Some(TreeValue::Double(value)) if *value >= 0.0 => *value as u32,
            _ => now,
        };
        Some((
            held(member::node::WIDTH, bounds.width),
            held(member::node::HEIGHT, bounds.height),
        ))
    }

    /// The size the window shows: the node's size while it presents, else the size of the client's picture.
    pub(super) fn shown_size(&self, entry: &WindowNode) -> Option<Size> {
        let node = entry.node?;
        match entry.content {
            Some(content) if !entry.presenting => Some(Self::frame_size(entry, content)),
            _ => self.scene.bounds(node).map(Rect::size),
        }
    }

    /// How much the node's rectangle stretches the client's picture along each axis: one unless the window presents.
    pub(super) fn presented_scale(&self, entry: &WindowNode) -> (f64, f64) {
        if !entry.presenting {
            return (1.0, 1.0);
        }
        let (Some(node), Some(content)) = (entry.node, entry.content) else {
            return (1.0, 1.0);
        };
        let frame = Self::frame_size(entry, content);
        let Some(bounds) = self.scene.bounds(node) else {
            return (1.0, 1.0);
        };
        if frame.width == 0 || frame.height == 0 {
            return (1.0, 1.0);
        }
        (
            f64::from(bounds.width) / f64::from(frame.width),
            f64::from(bounds.height) / f64::from(frame.height),
        )
    }

    /// Marks the window of `node` as presenting after a timed write of its size, until its client draws that size.
    pub(super) fn begin_presenting(&mut self, node: NodeId) {
        let Some(window) = self.window_of(node) else {
            return;
        };
        if let Some(entry) = self.windows.get_mut(&window) {
            entry.presenting = true;
        }
    }

    /// The plugin wrote the node's size plainly: what the node holds is the size, and the client's picture is not stretched to it.
    pub(super) fn end_presenting(&mut self, node: NodeId) {
        let Some(window) = self.window_of(node) else {
            return;
        };
        if self.size_track_running(node) {
            return;
        }
        if let Some(entry) = self.windows.get_mut(&window) {
            entry.presenting = false;
        }
        self.apply_extents(window);
    }

    /// Stops presenting a window whose tracks have ended and whose client has drawn the size the node ended at.
    pub(super) fn settle_presentation(&mut self, window: WindowId) {
        let Some(entry) = self.windows.get(&window) else {
            return;
        };
        if !entry.presenting {
            return;
        }
        let Some(node) = entry.node else {
            return;
        };
        if self.size_track_running(node) {
            return;
        }
        let Some(content) = entry.content else {
            if let Some(entry) = self.windows.get_mut(&window) {
                entry.presenting = false;
            }
            return;
        };
        let size = Self::frame_size(entry, content);
        if self.scene.bounds(node).map(Rect::size) != Some(size) {
            return;
        }
        if let Some(entry) = self.windows.get_mut(&window) {
            entry.presenting = false;
            entry.applied_size = Some(size);
        }
        self.apply_extents(window);
        self.publish_geometry(window);
    }

    /// Keeps the picture a presented window shows when its client commits a window of `new_frame`, when that is another size, so
    /// the new picture fades in over it.
    pub(super) fn keep_for_dissolve(&mut self, window: WindowId, new_frame: Size) {
        let clock = self.view_clock_ms;
        if self.reduced_motion {
            return;
        }
        let Some(entry) = self.windows.get(&window) else {
            return;
        };
        if !entry.presenting || entry.dissolve.as_ref().is_some_and(|held| held.from_ms == clock) {
            return;
        }
        let Some(content) = entry.content else {
            return;
        };
        let frame = Self::frame_size(entry, content);
        if frame == new_frame {
            return;
        }
        let offset = entry.surface_offset;
        let Some(closing) = self.picture(window, CloseEnd::Hide) else {
            return;
        };
        if let Some(entry) = self.windows.get_mut(&window) {
            entry.dissolve = Some(Dissolve {
                source: closing.source,
                content: closing.content,
                key: ContentTrack::snapshot_key(),
                offset,
                frame,
                from_ms: clock,
            });
        }
    }

    /// How far the live picture of a window has faded in over the one it dissolves from, 0 to 1; 1 for a window with none.
    pub(super) fn dissolve_progress(&self, entry: &WindowNode) -> f32 {
        match &entry.dissolve {
            Some(held) => {
                let passed = self.view_clock_ms.saturating_sub(held.from_ms);
                (passed as f32 / DISSOLVE_MS as f32).clamp(0.0, 1.0)
            }
            None => 1.0,
        }
    }

    /// The picture `entry`'s window dissolves from, with the rectangle it is drawn at in the node's plane: stretched to the node's
    /// rectangle like the live one.
    pub(super) fn dissolve_drawn(
        &self,
        entry: &WindowNode,
        node: NodeId,
    ) -> Option<(SurfaceSource, Content, Rect, Arc<ContentKey>)> {
        let held = entry.dissolve.as_ref()?;
        let bounds = self.scene.bounds(node)?;
        if held.frame.width == 0 || held.frame.height == 0 {
            return None;
        }
        let scale = (
            f64::from(bounds.width) / f64::from(held.frame.width),
            f64::from(bounds.height) / f64::from(held.frame.height),
        );
        let local = Rect::new(
            -held.offset.0,
            -held.offset.1,
            held.content.size.width,
            held.content.size.height,
        );
        Some((
            held.source.clone(),
            held.content,
            stretched(local, scale),
            Arc::clone(&held.key),
        ))
    }

    /// Whether some window has a picture left to fade out, which keeps the loop turning.
    pub(super) fn dissolving(&self) -> bool {
        self.windows.values().any(|entry| entry.dissolve.is_some())
    }

    /// Once a loop turn: damages what a dissolve changes in the frame, lets a dissolve that has run its time go, and brings the
    /// draw extents of a presented window to the rectangle its node has now.
    pub(super) fn step_presentations(&mut self) {
        let clock = self.view_clock_ms;
        let windows: Vec<WindowId> = self
            .windows
            .iter()
            .filter(|(_, entry)| entry.presenting || entry.dissolve.is_some())
            .map(|(window, _)| *window)
            .collect();
        for window in windows {
            if self.windows.get(&window).is_some_and(|entry| entry.presenting) {
                self.apply_extents(window);
            }
            let Some(entry) = self.windows.get_mut(&window) else {
                continue;
            };
            let node = entry.node;
            let over = entry
                .dissolve
                .as_ref()
                .is_some_and(|held| clock.saturating_sub(held.from_ms) >= DISSOLVE_MS);
            if entry.dissolve.is_some() {
                if over {
                    entry.dissolve = None;
                }
                if let Some(reach) = node.and_then(|node| self.scene.absolute_bounds(node)) {
                    self.scene.damage_rect(reach);
                }
            }
        }
    }
}
