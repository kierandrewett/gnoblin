//! A window's frame parts in step with its content: while a window's client has not yet drawn the size its node was
//! given, the `buffer` nodes that hang from the window's node (its titlebar, its edges, a glow under it) are drawn
//! as they were when the node last had the size the client's content has.
//!
//! A plugin that resizes a window writes the node's size and its frame parts' sizes in one transaction, and they are
//! drawn in that frame. The client draws its content at the new size only once it has the configure, a frame or more
//! later. Drawn as written, the frame and the content are out of step for those frames: a titlebar wider than the
//! content under it, or an edge that stands off it (the 2026-12-04 smoothness baseline measured it in 51 to 61 % of
//! the frames of a resize, by up to 48 px). Each frame part keeps the picture it was written with at the last
//! [`HISTORY`] sizes of its window's node, and where it sat against the node; while the client's size differs from the
//! size the part's latest picture was written for, it draws the one kept at the client's size, against where the node
//! is now. The size the compositor gives the node when the client commits (the node is the client's window geometry)
//! does not change what a picture was written for. A client that settles on a size the node never had (one that snaps
//! to a grid, or refuses the size) has none, and its frame parts are drawn as written.
//!
//! A move is not held: the parts sit against the node, so they move with the content in the same frame.

use std::collections::VecDeque;

use super::*;

/// How many sizes of its window's node a frame part keeps its picture at: how many frames of a resize a client may
/// lag behind and still have its frame drawn for the size it shows.
const HISTORY: usize = 8;

/// A frame part's picture at one size of its window's node.
#[derive(Clone, Debug)]
struct Kept {
    /// The size of the window's node when the plugin wrote the picture.
    window_size: Size,
    image: Arc<Image>,
    key: Arc<ContentKey>,
    /// Where the part sat against its window's node on the output plane: its rectangle less the node's origin.
    offset: RectF,
}

/// What a frame part shows in place of its own picture this frame.
#[derive(Clone, Debug)]
pub(super) struct Held {
    pub(super) image: Arc<Image>,
    pub(super) key: Arc<ContentKey>,
    /// Where it is drawn on the output plane: the kept offset from where the window's node is now.
    pub(super) placed: RectF,
}

/// What a frame part was last written as through the tree (its content and where it sits against its window's node),
/// and the size the window's node had when that transaction left the scene: the size the part was written for.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Written {
    revision: u64,
    offset: RectF,
    window_size: Size,
}

/// What one frame part keeps, and what it was last drawn as.
#[derive(Debug, Default)]
pub(super) struct FramePart {
    kept: VecDeque<Kept>,
    /// The picture the part shows this frame in place of its own, while its window's content lags its node.
    pub(super) held: Option<Held>,
    /// The pixels it was last drawn with and where, so a change between its own picture and a kept one is damaged.
    drawn: Option<(Arc<ContentKey>, Rect)>,
    /// What the tree last wrote it as, noted when the transaction applied ([`Composer::note_frame_part_writes`]).
    written: Option<Written>,
}

/// The window node `node` hangs from, and the size of that window's content, or `None` for a node under no window.
fn window_above(scene: &Scene, windows: &BTreeMap<NodeId, Size>, node: NodeId) -> Option<(NodeId, Size)> {
    let mut at = scene.parent(node)?;
    loop {
        if let Some(size) = windows.get(&at) {
            return Some((at, *size));
        }
        at = scene.parent(at)?;
    }
}

/// `rect` moved by `dx` and `dy`.
fn shifted(rect: RectF, dx: f64, dy: f64) -> RectF {
    RectF {
        x: rect.x + dx,
        y: rect.y + dy,
        ..rect
    }
}

impl Composer {
    /// Notes, for each frame part a scene edit changed, the size its window's node has now: the size the part was
    /// written for. The host calls it once the tree's transactions have applied, before a client's commit can give the
    /// node its own size (the node is the client's window geometry): a picture painted later in the frame is then kept
    /// under the size the plugin wrote it for, and not under the client's size the commit set in between, which drew
    /// the plugin's newest frame over the client's older content.
    pub fn note_frame_part_writes(&mut self) {
        let windows: BTreeMap<NodeId, Size> = self
            .windows
            .values()
            .filter(|entry| entry.closing.is_none())
            .filter_map(|entry| {
                let node = entry.node?;
                Some((node, self.scene.bounds(node)?.size()))
            })
            .collect();
        if windows.is_empty() {
            return;
        }
        for canvas in self.canvas_nodes() {
            if self.pinned.contains(&canvas) {
                continue;
            }
            let noted = (|| {
                let (window, window_size) = window_above(&self.scene, &windows, canvas)?;
                let revision = self.scene.content_revision(canvas)?;
                let origin = self.scene.content_bounds(window)?;
                let placed = self.scene.content_bounds(canvas)?;
                Some(Written {
                    revision,
                    offset: shifted(placed, -origin.x, -origin.y),
                    window_size,
                })
            })();
            let Some(noted) = noted else {
                continue;
            };
            let part = self.frame_parts.entry(canvas).or_default();
            if part
                .written
                .is_none_or(|written| written.revision != noted.revision || written.offset != noted.offset)
            {
                part.written = Some(noted);
            }
        }
    }

    /// Keeps each frame part's picture at the size of its window's node it was written for, chooses what it shows this
    /// frame, and damages where a part changes between its own picture and a kept one, which nothing else in the scene
    /// damages. Called once the buffers' pictures are taken and before the frame's damage is taken.
    pub(super) fn hold_frame_parts(&mut self) {
        // The windows with content, by node, with the size of what the client drew.
        let windows: BTreeMap<NodeId, Size> = self
            .windows
            .values()
            .filter(|entry| entry.closing.is_none())
            .filter_map(|entry| Some((entry.node?, Self::frame_size(entry, entry.content?))))
            .collect();
        let canvases = &self.canvases;
        self.frame_parts.retain(|canvas, _| canvases.contains_key(canvas));
        let mut damage: Vec<Rect> = Vec::new();
        for (canvas, picture) in canvases {
            // A node that follows its window's size is placed for the size the window shows (`pins`), so it never trails the
            // content it is drawn over, and its picture is the one the plugin painted for that size.
            if self.pinned.contains(canvas) {
                self.frame_parts.remove(canvas);
                continue;
            }
            let part = (|| {
                let image = picture.image.as_ref()?;
                let (window, client_size) = window_above(&self.scene, &windows, *canvas)?;
                let node_size = self.scene.bounds(window)?.size();
                let origin = self.scene.content_bounds(window)?;
                let placed = self.scene.content_bounds(*canvas)?;
                Some((Arc::clone(image), client_size, node_size, origin, placed))
            })();
            let Some((image, client_size, node_size, origin, placed)) = part else {
                self.frame_parts.remove(canvas);
                continue;
            };
            let part = self.frame_parts.entry(*canvas).or_default();
            let offset = shifted(placed, -origin.x, -origin.y);
            // A picture belongs to the node size it was written at: the size the transaction that wrote it left the
            // node at, as noted then, else the node's size now. A size the compositor gives the node when the client
            // commits one (the node is the client's window geometry) changes the node and not the part, so the part's
            // picture keeps the size the plugin drew it for.
            let written = part
                .kept
                .back()
                .is_none_or(|last| !Arc::ptr_eq(&last.image, &image) || last.offset != offset);
            if written {
                let window_size = part
                    .written
                    .filter(|written| written.revision == picture.revision && written.offset == offset)
                    .map_or(node_size, |written| written.window_size);
                part.kept.retain(|kept| kept.window_size != window_size);
                part.kept.push_back(Kept {
                    window_size,
                    image,
                    key: picture.track.key(),
                    offset,
                });
                if part.kept.len() > HISTORY {
                    part.kept.pop_front();
                }
            }
            let drawn_for = part.kept.back().map(|last| last.window_size);
            part.held = (drawn_for != Some(client_size))
                .then(|| part.kept.iter().rev().find(|kept| kept.window_size == client_size))
                .flatten()
                .map(|kept| Held {
                    image: Arc::clone(&kept.image),
                    key: Arc::clone(&kept.key),
                    placed: shifted(kept.offset, origin.x, origin.y),
                });
            let shown = match &part.held {
                Some(held) => (Arc::clone(&held.key), held.placed.to_pixel()),
                None => (picture.track.key(), placed.to_pixel()),
            };
            let same = part
                .drawn
                .as_ref()
                .is_some_and(|(key, rect)| Arc::ptr_eq(key, &shown.0) && *rect == shown.1);
            if !same {
                // The part's effects (a shadow) reach past its rectangle by the same margins wherever it is drawn.
                let reach = self.scene.absolute_bounds(*canvas);
                let own = placed.to_pixel();
                for rect in part.drawn.iter().map(|(_, rect)| *rect).chain([shown.1]) {
                    damage.push(match reach {
                        Some(reach) => Rect::new(
                            rect.x - (own.x - reach.x),
                            rect.y - (own.y - reach.y),
                            rect.width + (reach.width.saturating_sub(own.width)),
                            rect.height + (reach.height.saturating_sub(own.height)),
                        ),
                        None => rect,
                    });
                }
            }
            part.drawn = Some(shown);
        }
        for rect in damage {
            self.scene.damage_rect(rect);
        }
    }
}
