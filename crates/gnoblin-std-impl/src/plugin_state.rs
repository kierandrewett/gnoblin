//! What a plugin says about a client and the library keeps for it: [`ClientProps`].
//!
//! It is the room the client's frame takes round its content (`inset`), the sizes the plugin allows it (`min`, `max`), whether the plugin
//! floated it (`floating`), the rectangle it floats at (`float_rect`), the zone it is snapped to (`snap`), the room its frame took when
//! the library last fitted it (`fitted`) and the rectangles it goes back to from maximised and fullscreen (`rests`). The TypeScript
//! library keeps the same things as properties of a client (`frameInset`, `minSize` and `maxSize`, `floatingBounds`) and as a record of
//! `gnoblin/std/snap`; here they are the library's, so every language's plugin reads and writes the one record and the library's refit
//! of a window to a new work area (`fit.rs`) can honour them. Every plugin shares the record (the std model is one for the session), so
//! a window one plugin maximised is restored to its earlier size by another.
//!
//! The record has two kinds of writer:
//!
//! - The plugin's writes (`set_floating`, `set_inset`, `set_min`, `set_max`, `set_float_rect`, `restore_fitted`) validate their value
//!   and say what the workspace must do about it: read its windows again, and lay them out again when the frame's room changed or
//!   the floating flag did. They are made through [`State::write_client_state`], which keeps all of a write or none, finds the client
//!   once, and tells the workspace once. The C table's whole-record write (`client_state.rs`) and the object protocol's one-property
//!   writes (`workspace_objects/clients.rs`) are both calls of these, so a write of one property cannot change another.
//! - The library's own (`left_at`, `put_snap`, `take_snap`, `fit_to`, `follow`, `map_float_rect`, `rests_mut`): where the user left a
//!   window, where it is snapped, the frame it was fitted for, what it goes back to. They take what the library computed, so they do not
//!   validate and the pass already knows.
//!
//! What is not here: the write verification of the layout pass (`turn.rs`), the dialog bookkeeping and the workspace membership (`state.rs`
//! `ClientRec`, with the code that uses them in `events.rs` and `workspace.rs`). The C table's `GnoblinStdClientState` and its flag bits
//! are a codec of this record (`client_state.rs`) and go no further.

use gnoblin_core::host::Rect;
use gnoblin_core_abi as abi;
use gnoblin_std_abi::{
    STD_SNAP_BOTTOM_HALF, STD_SNAP_BOTTOM_LEFT, STD_SNAP_BOTTOM_RIGHT, STD_SNAP_LEFT, STD_SNAP_REGION, STD_SNAP_RIGHT,
    STD_SNAP_TOP, STD_SNAP_TOP_HALF, STD_SNAP_TOP_LEFT, STD_SNAP_TOP_RIGHT,
};

use crate::error::Fail;
use crate::floating::{Inset, shrink};
use crate::nodes;
use crate::state::{ClientRec, NodeId, State};

/// Where a snapped client floated before it snapped.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Snap {
    pub(crate) zone: u32,
    pub(crate) floating: Rect,
    /// The share of the work area a snap to `STD_SNAP_REGION` tiles to.
    pub(crate) region: Option<Region>,
}

impl Snap {
    /// Where the window is tiled to.
    pub(crate) fn tiling(&self) -> Tiling {
        match self.region {
            Some(region) if self.zone == STD_SNAP_REGION => Tiling::Region(region),
            _ => Tiling::Zone(self.zone),
        }
    }
}

/// A part of a work area as shares of it, each side then drawn in by its room in pixels (`snap_region`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Region {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) width: f64,
    pub(crate) height: f64,
    pub(crate) left: f64,
    pub(crate) top: f64,
    pub(crate) right: f64,
    pub(crate) bottom: f64,
}

impl Region {
    /// The rectangle of the region in `area`, each side at a whole pixel and the rectangle at least one pixel across.
    pub(crate) fn rect(&self, area: &Rect) -> Rect {
        let left = (area.x + self.x * area.width + self.left).round();
        let top = (area.y + self.y * area.height + self.top).round();
        let right = (area.x + (self.x + self.width) * area.width - self.right).round();
        let bottom = (area.y + (self.y + self.height) * area.height - self.bottom).round();
        Rect::new(left, top, (right - left).max(1.0), (bottom - top).max(1.0))
    }

    /// Whether the shares are finite, inside the area, and the insets are not negative.
    pub(crate) fn is_valid(&self) -> bool {
        let shares = [self.x, self.y, self.width, self.height];
        let rooms = [self.left, self.top, self.right, self.bottom];
        shares.iter().chain(&rooms).all(|number| number.is_finite())
            && self.x >= 0.0
            && self.y >= 0.0
            && self.width > 0.0
            && self.height > 0.0
            && self.x + self.width <= 1.0 + 1e-9
            && self.y + self.height <= 1.0 + 1e-9
            && rooms.iter().all(|room| *room >= 0.0)
    }
}

/// What a window is tiled to: a zone the library names, or a share of the work area a plugin named.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Tiling {
    Zone(u32),
    Region(Region),
}

impl Tiling {
    /// The zone of the snap record.
    pub(crate) fn zone(&self) -> u32 {
        match self {
            Tiling::Zone(zone) => *zone,
            Tiling::Region(_) => STD_SNAP_REGION,
        }
    }

    /// The region of the snap record.
    pub(crate) fn region(&self) -> Option<Region> {
        match self {
            Tiling::Zone(_) => None,
            Tiling::Region(region) => Some(*region),
        }
    }

    /// The part of `area` it tiles to, before the room a frame takes is taken off. `None` for a zone that does not tile.
    pub(crate) fn rect(&self, area: &Rect) -> Option<Rect> {
        match self {
            Tiling::Zone(zone) => tile_rect(*zone, area),
            Tiling::Region(region) => Some(region.rect(area)),
        }
    }
}

/// What a snap decided: the rectangle the window leaves and the one it goes to, less its frame's room.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SnapPlan {
    pub(crate) from: Rect,
    pub(crate) target: Rect,
}

/// The rectangles a window goes back to: the one it floated at when it was maximised (`floating`) and the one it had when it went
/// fullscreen (`windowed`). Each is kept by the maximise or the fullscreen and taken by the way back.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Rests {
    pub(crate) floating: Option<Rect>,
    pub(crate) windowed: Option<Rect>,
}

impl Rests {
    /// Whether neither is kept.
    fn is_empty(&self) -> bool {
        self.floating.is_none() && self.windowed.is_none()
    }
}

/// The part of the work area a window tiles to in `zone`: the halves and quarters are whole pixels, the left and top parts taking
/// the smaller half of an odd size. `None` for a zone that does not tile.
pub(crate) fn tile_rect(zone: u32, area: &Rect) -> Option<Rect> {
    let half = (area.width / 2.0).floor();
    let half_height = (area.height / 2.0).floor();
    let left = (area.x, half);
    let right = (area.x + half, area.width - half);
    let top = (area.y, half_height);
    let bottom = (area.y + half_height, area.height - half_height);
    let part = |(x, width): (f64, f64), (y, height): (f64, f64)| Some(Rect::new(x, y, width, height));
    let across = (area.x, area.width);
    let down = (area.y, area.height);
    match zone {
        STD_SNAP_LEFT => part(left, down),
        STD_SNAP_RIGHT => part(right, down),
        STD_SNAP_TOP => Some(*area),
        STD_SNAP_TOP_HALF => part(across, top),
        STD_SNAP_BOTTOM_HALF => part(across, bottom),
        STD_SNAP_TOP_LEFT => part(left, top),
        STD_SNAP_TOP_RIGHT => part(right, top),
        STD_SNAP_BOTTOM_LEFT => part(left, bottom),
        STD_SNAP_BOTTOM_RIGHT => part(right, bottom),
        _ => None,
    }
}

/// The edges of the zone `rect` that lie on the edges of `area`, as a window snapped there is told they are tiled (its node's
/// `tiled_edges`): a terminal then fills the zone instead of rounding its size down to whole character cells. An edge the zone shares
/// with the next zone is not told: nothing is known to be beside it.
pub(crate) fn snap_edges(rect: &Rect, area: &Rect) -> Vec<String> {
    [
        ("left", rect.x == area.x),
        ("right", rect.x + rect.width == area.x + area.width),
        ("top", rect.y == area.y),
        ("bottom", rect.y + rect.height == area.y + area.height),
    ]
    .into_iter()
    .filter(|(_, on)| *on)
    .map(|(edge, _)| edge.to_owned())
    .collect()
}

/// The refusal of a value of a client's state that is not a number it can hold.
fn refusal() -> Fail {
    Fail::type_error(
        "a client's frame inset must be four finite numbers of at least 0, and its limits and rectangle finite",
    )
}

/// Refuses numbers that are not all finite: what a client's state may be made of.
pub(crate) fn check_finite(numbers: &[f64]) -> Result<(), Fail> {
    if numbers.iter().all(|n| n.is_finite()) {
        Ok(())
    } else {
        Err(refusal())
    }
}

/// The refusal of a node that is not a client the library knows.
fn not_a_client(node: NodeId) -> Fail {
    Fail::new(abi::E_NO_SUCH_NODE, format!("node {node} is not a client"))
}

/// What a write of the record asks of the client's workspace.
#[derive(Clone, Copy, Debug, Default)]
struct Dirty {
    /// The pass reads the workspace's windows again: a frame the plugin set may be one the window was not fitted for (`follow_frame`).
    rescan: bool,
    /// The layout places the workspace's windows again: the content moves with what the frame takes, a floating window is left alone.
    invalidate: bool,
}

/// What the plugin says about one client, and the library keeps for it. See the module docs for who writes it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ClientProps {
    /// The plugin marked the client floating: a layout leaves it where it is.
    floating: bool,
    /// The user's choice to keep the client over the windows of its workspace that are not kept above (a window menu's Always on top),
    /// or none while the user made none. It wins over `keep_above_rule`.
    keep_above_choice: Option<bool>,
    /// A rule's word that the client is kept above (the `window-rules` plugin's `keep-above`): it holds while the user made no choice.
    keep_above_rule: bool,
    /// The room the client's frame takes round its content.
    inset: Inset,
    /// The generation that set the inset, while it is not zero: the room is that plugin's frame, and goes when it retires
    /// ([`State::drop_insets_of`]), whether or not the plugin's own retirement wrote it back.
    inset_owner: Option<abi::GnoblinCtx>,
    /// The least and the most the client may be resized to, when the plugin said.
    min: Option<(f64, f64)>,
    max: Option<(f64, f64)>,
    /// The rectangle the client floats at, when the plugin or the user kept one.
    float_rect: Option<Rect>,
    /// The room the frame took when the client was last fitted: a layout pass that finds another has the frame keep its place.
    fitted: Option<Inset>,
    /// Where the client is snapped, and the rectangle it floated at before.
    snap: Option<Snap>,
    /// The rectangles the client goes back to from maximised and fullscreen.
    rests: Rests,
    /// What the writes since the record was last kept ask of the workspace. Never read outside [`State::write_client_state`].
    dirty: Dirty,
}

impl ClientProps {
    /// Whether the plugin floated the client.
    pub(crate) fn floating(&self) -> bool {
        self.floating
    }

    /// Whether the client is kept above the others of its workspace: the user's choice when there is one, else the rule's word.
    pub(crate) fn keep_above(&self) -> bool {
        self.keep_above_choice.unwrap_or(self.keep_above_rule)
    }

    /// Whether a rule keeps the client above, whatever the user chose.
    pub(crate) fn keep_above_rule(&self) -> bool {
        self.keep_above_rule
    }

    /// The room the client's frame takes round its content.
    pub(crate) fn inset(&self) -> Inset {
        self.inset
    }

    /// The least the client may be resized to.
    pub(crate) fn min(&self) -> Option<(f64, f64)> {
        self.min
    }

    /// The most the client may be resized to.
    pub(crate) fn max(&self) -> Option<(f64, f64)> {
        self.max
    }

    /// The rectangle the client floats at.
    pub(crate) fn float_rect(&self) -> Option<Rect> {
        self.float_rect
    }

    /// The room the frame took when the client was last fitted.
    pub(crate) fn fitted(&self) -> Option<Inset> {
        self.fitted
    }

    /// Where the client is snapped.
    pub(crate) fn snap(&self) -> Option<Snap> {
        self.snap
    }

    /// The rectangles the client goes back to from maximised and fullscreen.
    pub(crate) fn rests(&self) -> Rests {
        self.rests
    }

    /// Whether the room the frame takes is not the one the client was last fitted for, so that `follow_frame` has something to do.
    pub(crate) fn fit_pending(&self) -> bool {
        self.fitted != Some(self.inset)
    }

    // ---- the plugin's writes ----

    /// Marks the client floating, or not. Its workspace is laid out again.
    pub(crate) fn set_floating(&mut self, floating: bool) {
        self.floating = floating;
        self.dirty.invalidate = true;
    }

    /// Records the user's choice to keep the client above the other windows of its workspace, or not. A rule's word no longer counts.
    pub(crate) fn choose_keep_above(&mut self, keep_above: bool) {
        self.keep_above_choice = Some(keep_above);
    }

    /// Records a rule's word that the client is kept above, or not. It counts only while the user made no choice.
    pub(crate) fn set_keep_above_rule(&mut self, keep_above: bool) {
        self.keep_above_rule = keep_above;
    }

    /// Sets the room the client's frame takes: four finite numbers of at least 0, as `owner`'s frame. A new inset lays the workspace out
    /// again, because a layout places the frame and the content moves with what the frame takes.
    pub(crate) fn set_inset(&mut self, inset: Inset, owner: abi::GnoblinCtx) -> Result<(), Fail> {
        let sides = [inset.top, inset.right, inset.bottom, inset.left];
        check_finite(&sides)?;
        if sides.iter().any(|n| *n < 0.0) {
            return Err(refusal());
        }
        self.dirty.rescan = true;
        if self.inset != inset {
            self.dirty.invalidate = true;
            self.inset = inset;
            self.inset_owner = (inset != Inset::default()).then_some(owner);
        }
        Ok(())
    }

    /// Takes away the room `owner`'s frame took: the plugin that drew the frame is gone. Whether there was any.
    fn drop_inset_of(&mut self, owner: abi::GnoblinCtx) -> bool {
        if self.inset_owner != Some(owner) {
            return false;
        }
        self.inset_owner = None;
        self.inset = Inset::default();
        self.dirty.rescan = true;
        self.dirty.invalidate = true;
        true
    }

    /// Sets the least the client may be resized to, or takes the limit away.
    pub(crate) fn set_min(&mut self, min: Option<(f64, f64)>) -> Result<(), Fail> {
        check_finite(&min.map_or([0.0; 2], |(width, height)| [width, height]))?;
        self.dirty.rescan = true;
        self.min = min;
        Ok(())
    }

    /// Sets the most the client may be resized to, or takes the limit away.
    pub(crate) fn set_max(&mut self, max: Option<(f64, f64)>) -> Result<(), Fail> {
        check_finite(&max.map_or([0.0; 2], |(width, height)| [width, height]))?;
        self.dirty.rescan = true;
        self.max = max;
        Ok(())
    }

    /// Sets the rectangle the client floats at, or forgets it.
    pub(crate) fn set_float_rect(&mut self, rect: Option<Rect>) -> Result<(), Fail> {
        check_finite(&rect.map_or([0.0; 4], |rect| [rect.x, rect.y, rect.width, rect.height]))?;
        self.dirty.rescan = true;
        self.float_rect = rect;
        Ok(())
    }

    /// Puts back the room the frame took when the client was last fitted, as the library told the plugin: the plugin only hands back
    /// what it read, so the value is the library's and is not checked.
    pub(crate) fn restore_fitted(&mut self, fitted: Option<Inset>) {
        self.dirty.rescan = true;
        self.fitted = fitted;
    }

    // ---- the library's writes ----

    /// Records where the user left the client: the rectangle it floats at.
    pub(crate) fn left_at(&mut self, rect: Rect) {
        self.float_rect = Some(rect);
    }

    /// Records where the client is snapped.
    pub(crate) fn put_snap(&mut self, snap: Snap) {
        self.snap = Some(snap);
    }

    /// Forgets where the client is snapped, and returns it.
    pub(crate) fn take_snap(&mut self) -> Option<Snap> {
        self.snap.take()
    }

    /// The rectangles the client goes back to, to keep one or take it.
    pub(crate) fn rests_mut(&mut self) -> &mut Rests {
        &mut self.rests
    }

    /// The rectangle a client that snaps now floated at: the one it first floated at when it is snapped already; when it is
    /// maximised, the one it floated at before it was (`own` when it kept none); else `own`.
    fn snaps_from(&self, maximised: bool, own: Rect) -> Rect {
        match self.snap {
            Some(snap) => snap.floating,
            None if maximised => self.float_rect.unwrap_or(own),
            None => own,
        }
    }

    /// Records that the client was fitted for the room `inset`; returns the room it was fitted for before.
    pub(crate) fn fit_to(&mut self, inset: Inset) -> Option<Inset> {
        self.fitted.replace(inset)
    }

    /// Moves the rectangle the client floats at, if it has one.
    pub(crate) fn map_float_rect(&mut self, moved: impl Fn(&Rect) -> Rect) {
        self.float_rect = self.float_rect.as_ref().map(moved);
    }

    /// The frame changed: the rectangles the client returns to (the one it floats at, the one it floated at before it snapped and the
    /// one it goes back to from maximised) move as the window did, so they do not bring the old offset back.
    pub(crate) fn follow(&mut self, moved: impl Fn(&Rect) -> Rect) {
        if let Some(snap) = self.snap.as_mut() {
            snap.floating = moved(&snap.floating);
        }
        self.rests.floating = self.rests.floating.as_ref().map(&moved);
        self.map_float_rect(moved);
    }

    // ---- what a reload carries ----

    /// What a reload carries to the next generation of the plugin: the rectangle the client floats at, where it is snapped, the room its
    /// frame had when it was last fitted and the rectangles it goes back to. The rest the new plugin says again. `None` when the client
    /// has none of them.
    pub(crate) fn carried(&self) -> Option<ClientProps> {
        let kept = ClientProps {
            float_rect: self.float_rect,
            snap: self.snap,
            fitted: self.fitted,
            rests: self.rests,
            ..ClientProps::default()
        };
        (kept.float_rect.is_some() || kept.snap.is_some() || kept.fitted.is_some() || !kept.rests.is_empty())
            .then_some(kept)
    }

    /// Takes what an earlier generation carried ([`ClientProps::carried`]): what it has, over what this one has. The frame the window
    /// was fitted with is the baseline this generation's frame moves the content from.
    pub(crate) fn adopt(&mut self, kept: &ClientProps) {
        if kept.float_rect.is_some() {
            self.float_rect = kept.float_rect;
        }
        if kept.snap.is_some() {
            self.snap = kept.snap;
        }
        if kept.fitted.is_some() {
            self.fitted = kept.fitted;
        }
        if kept.rests.floating.is_some() {
            self.rests.floating = kept.rests.floating;
        }
        if kept.rests.windowed.is_some() {
            self.rests.windowed = kept.rests.windowed;
        }
    }
}

impl State {
    /// The record of a client the library knows. A node that is not a client is refused.
    pub(crate) fn known_client(&self, client: NodeId) -> Result<&ClientRec, Fail> {
        self.rec.get(&client).ok_or_else(|| not_a_client(client))
    }

    /// The record of a client the library knows and whose node is in the tree. A node that is not, or is gone, is refused.
    pub(crate) fn live_client(&self, client: NodeId) -> Result<&ClientRec, Fail> {
        let rec = self.known_client(client)?;
        if nodes::alive(&self.g, client) {
            Ok(rec)
        } else {
            Err(not_a_client(client))
        }
    }

    /// What the plugin says about a client the library knows.
    pub(crate) fn client_state(&self, client: NodeId) -> Result<&ClientProps, Fail> {
        self.known_client(client).map(|rec| &rec.state)
    }

    /// Changes what the plugin says about a client: `change` edits a copy, which is kept only when it succeeds, and the client's
    /// workspace is then told what the writes ask of it. A node that is not a client is refused.
    pub(crate) fn write_client_state<R>(
        &mut self,
        client: NodeId,
        change: impl FnOnce(&mut ClientProps) -> Result<R, Fail>,
    ) -> Result<R, Fail> {
        let rec = self.rec.get_mut(&client).ok_or_else(|| not_a_client(client))?;
        let mut next = rec.state;
        let done = change(&mut next)?;
        let dirty = std::mem::take(&mut next.dirty);
        rec.state = next;
        if let Some(workspace) = rec.workspace.and_then(|id| self.ws.get_mut(&id)) {
            if dirty.rescan {
                workspace.rescan();
            }
            if dirty.invalidate {
                workspace.invalidate();
            }
        }
        Ok(done)
    }

    /// Whether the plugin gave `client` floating bounds.
    pub(crate) fn has_floating_bounds(&self, client: NodeId) -> bool {
        self.client_state(client)
            .is_ok_and(|state| state.float_rect().is_some())
    }

    /// The room the client's frame takes round its content.
    pub(crate) fn inset_of(&self, client: NodeId) -> Inset {
        self.client_state(client).map(ClientProps::inset).unwrap_or_default()
    }

    /// Where the client is snapped, if it is.
    pub(crate) fn snap_of(&self, client: NodeId) -> Option<Snap> {
        self.client_state(client).ok().and_then(ClientProps::snap)
    }

    /// Marks the client floating, or not: a layout leaves a floating client where it is. Its workspace is laid out again.
    pub(crate) fn set_floating(&mut self, client: NodeId, floating: bool) -> Result<(), Fail> {
        self.write_client_state(client, |state| {
            state.set_floating(floating);
            Ok(())
        })
    }

    /// `snapClient`: tiles the client to `zone` of `area` (less its frame) when edge tiling is on. A maximised client floats first,
    /// so unsnapping returns it to the rectangle it had before; a snapped client keeps the rectangle it first floated at.
    pub(crate) fn snap_client(&mut self, client: NodeId, zone: u32, area: &Rect, edge_tiling: bool) -> bool {
        self.snap_with(client, Tiling::Zone(zone), area, edge_tiling)
    }

    /// [`State::snap_client`] to `tiling`, the window written at its place at once.
    pub(crate) fn snap_with(&mut self, client: NodeId, tiling: Tiling, area: &Rect, edge_tiling: bool) -> bool {
        let Some(plan) = self.plan_snap(client, tiling, area, edge_tiling) else {
            return false;
        };
        nodes::write_rect(&self.g.clone(), client, &plan.target);
        true
    }

    /// Records the snap of `client` to `tiling` of `area` and tells the window its tiled edges, and leaves the window where it is: the
    /// caller writes the rectangle, at once or over the motion of a maximise. `None` when nothing was snapped (edge tiling is off, or the
    /// tiling has no rectangle in the area).
    pub(crate) fn plan_snap(
        &mut self,
        client: NodeId,
        tiling: Tiling,
        area: &Rect,
        edge_tiling: bool,
    ) -> Option<SnapPlan> {
        let rect = edge_tiling.then(|| tiling.rect(area)).flatten()?;
        let g = self.g.clone();
        let inset = self.inset_of(client);
        let maximised = nodes::flag(&g, client, "maximised");
        let own = nodes::rect_of(&g, client);
        let rec = self.rec.get_mut(&client)?;
        let floating = rec.state.snaps_from(maximised, own);
        rec.state.put_snap(Snap {
            zone: tiling.zone(),
            floating,
            region: tiling.region(),
        });
        if maximised {
            nodes::write_flag(&g, client, "maximised", false);
        }
        nodes::write_texts(&g, client, "tiled_edges", &snap_edges(&rect, area));
        Some(SnapPlan {
            from: own,
            target: shrink(&rect, &inset),
        })
    }

    /// Where the client's snap puts it now, in the work area of its output and less its frame's room: what a motion to its tile ends at.
    pub(crate) fn snap_target(&self, client: NodeId) -> Option<Rect> {
        let snap = self.snap_of(client)?;
        let area = self.work_area_of_client(client)?;
        snap.tiling()
            .rect(&area)
            .map(|rect| shrink(&rect, &self.inset_of(client)))
    }

    /// `snapClient` of a client in the tree: whether it was tiled. A node that is not a client, or is gone, is refused.
    pub(crate) fn snap_known(
        &mut self,
        client: NodeId,
        zone: u32,
        area: &Rect,
        edge_tiling: bool,
    ) -> Result<bool, Fail> {
        self.live_client(client)?;
        Ok(self.snap_client(client, zone, area, edge_tiling))
    }

    /// `unsnapClient`: puts a snapped client back where it floated. With `forget` the client is left where it is.
    pub(crate) fn unsnap_client(&mut self, client: NodeId, forget: bool) -> bool {
        let Some(snap) = self.rec.get_mut(&client).and_then(|rec| rec.state.take_snap()) else {
            return false;
        };
        nodes::write_texts(&self.g.clone(), client, "tiled_edges", &[]);
        if !forget {
            nodes::write_rect(&self.g.clone(), client, &snap.floating);
        }
        true
    }

    /// `unsnapClient` of a client the library knows: whether it was snapped. A node that is not a client is refused.
    pub(crate) fn unsnap_known(&mut self, client: NodeId, forget: bool) -> Result<bool, Fail> {
        self.known_client(client)?;
        Ok(self.unsnap_client(client, forget))
    }

    /// Puts back where a client was snapped and where it floated before (a reload of the plugin's own record). A node that is not a
    /// client is refused.
    pub(crate) fn restore_snap(&mut self, client: NodeId, snap: Snap) -> Result<(), Fail> {
        if snap.zone == STD_SNAP_REGION && snap.region.is_none() {
            return Err(Fail::type_error(
                "a snap to a region cannot be given back without its region",
            ));
        }
        self.rec
            .get_mut(&client)
            .ok_or_else(|| not_a_client(client))?
            .state
            .put_snap(snap);
        Ok(())
    }

    /// The generation `owner` retires: the room its frames took round the clients goes with it, and their workspaces are laid out
    /// again. A plugin's own retirement may write the room back to zero, or may not get to (a write refused while it retires, a crash);
    /// either way none of it outlives the plugin. Whether any client changed.
    pub(crate) fn drop_insets_of(&mut self, owner: abi::GnoblinCtx) -> bool {
        let owned: Vec<NodeId> = self
            .rec
            .iter()
            .filter(|(_, rec)| rec.state.inset_owner == Some(owner))
            .map(|(id, _)| *id)
            .collect();
        for client in &owned {
            let _ = self.write_client_state(*client, |state| {
                state.drop_inset_of(owner);
                Ok(())
            });
        }
        !owned.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inset(top: f64, right: f64, bottom: f64, left: f64) -> Inset {
        Inset {
            top,
            right,
            bottom,
            left,
        }
    }

    #[test]
    fn the_halves_are_whole_pixels_and_the_top_zone_takes_the_area() {
        let area = Rect::new(0.0, 0.0, 1001.0, 800.0);
        assert_eq!(tile_rect(STD_SNAP_LEFT, &area), Some(Rect::new(0.0, 0.0, 500.0, 800.0)));
        assert_eq!(
            tile_rect(STD_SNAP_RIGHT, &area),
            Some(Rect::new(500.0, 0.0, 501.0, 800.0))
        );
        assert_eq!(tile_rect(STD_SNAP_TOP, &area), Some(area));
        assert_eq!(tile_rect(gnoblin_std_abi::STD_SNAP_NONE, &area), None);
    }

    #[test]
    fn the_top_and_bottom_halves_and_the_quarters_are_whole_pixels_and_cover_the_area() {
        let area = Rect::new(10.0, 20.0, 1001.0, 801.0);
        let zones = [
            (STD_SNAP_TOP_HALF, Rect::new(10.0, 20.0, 1001.0, 400.0)),
            (STD_SNAP_BOTTOM_HALF, Rect::new(10.0, 420.0, 1001.0, 401.0)),
            (STD_SNAP_TOP_LEFT, Rect::new(10.0, 20.0, 500.0, 400.0)),
            (STD_SNAP_TOP_RIGHT, Rect::new(510.0, 20.0, 501.0, 400.0)),
            (STD_SNAP_BOTTOM_LEFT, Rect::new(10.0, 420.0, 500.0, 401.0)),
            (STD_SNAP_BOTTOM_RIGHT, Rect::new(510.0, 420.0, 501.0, 401.0)),
        ];
        for (zone, wanted) in zones {
            assert_eq!(tile_rect(zone, &area), Some(wanted), "zone {zone}");
        }
    }

    #[test]
    fn a_region_is_its_share_of_the_area_drawn_in_by_its_room_at_whole_pixels() {
        let area = Rect::new(0.0, 32.0, 1001.0, 700.0);
        let third = Region {
            x: 1.0 / 3.0,
            y: 0.0,
            width: 2.0 / 3.0,
            height: 1.0,
            left: 4.0,
            top: 8.0,
            right: 8.0,
            bottom: 8.0,
        };
        // 1001 / 3 + 4 = 337.67 and 1001 - 8 = 993: the sides land on whole pixels.
        assert_eq!(third.rect(&area), Rect::new(338.0, 40.0, 655.0, 684.0));
        assert!(third.is_valid());
        let whole = Region {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
        };
        assert_eq!(Tiling::Region(whole).rect(&area), Some(area));
        assert_eq!(Tiling::Zone(STD_SNAP_LEFT).zone(), STD_SNAP_LEFT);
        assert_eq!(Tiling::Region(whole).zone(), STD_SNAP_REGION);
        assert!(!Region { width: 0.0, ..whole }.is_valid());
        assert!(!Region { x: 0.5, ..whole }.is_valid(), "it must stay inside the area");
        assert!(!Region { left: -1.0, ..whole }.is_valid());
        assert!(!Region { y: f64::NAN, ..whole }.is_valid());
    }

    #[test]
    fn a_snap_to_a_region_is_tiled_to_its_region_and_one_to_a_zone_to_its_zone() {
        let whole = Region {
            x: 0.0,
            y: 0.0,
            width: 0.5,
            height: 1.0,
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
        };
        let rect = Rect::new(0.0, 0.0, 1.0, 1.0);
        let region = Snap {
            zone: STD_SNAP_REGION,
            floating: rect,
            region: Some(whole),
        };
        assert_eq!(region.tiling(), Tiling::Region(whole));
        let zone = Snap {
            zone: STD_SNAP_LEFT,
            floating: rect,
            region: None,
        };
        assert_eq!(zone.tiling(), Tiling::Zone(STD_SNAP_LEFT));
    }

    #[test]
    fn a_write_of_one_property_leaves_the_others() {
        let mut state = ClientProps::default();
        state.left_at(Rect::new(1.0, 2.0, 3.0, 4.0));
        state.fit_to(inset(5.0, 5.0, 5.0, 5.0));
        state.put_snap(Snap {
            zone: STD_SNAP_LEFT,
            floating: Rect::new(9.0, 9.0, 9.0, 9.0),
            region: None,
        });
        let before = (state.float_rect(), state.fitted(), state.snap());
        state.set_min(Some((10.0, 20.0))).unwrap();
        state.set_max(None).unwrap();
        state.set_inset(inset(30.0, 0.0, 0.0, 0.0), 1).unwrap();
        state.set_floating(true);
        assert_eq!((state.float_rect(), state.fitted(), state.snap()), before);
        assert_eq!((state.min(), state.max()), (Some((10.0, 20.0)), None));
    }

    #[test]
    fn a_value_the_record_cannot_hold_is_refused_and_changes_nothing() {
        let mut state = ClientProps::default();
        state.set_inset(inset(30.0, 2.0, 2.0, 2.0), 1).unwrap();
        assert!(state.set_inset(inset(-1.0, 0.0, 0.0, 0.0), 1).is_err());
        assert!(state.set_inset(inset(f64::NAN, 0.0, 0.0, 0.0), 1).is_err());
        assert!(state.set_min(Some((f64::INFINITY, 1.0))).is_err());
        assert!(state.set_max(Some((1.0, f64::NAN))).is_err());
        assert!(state.set_float_rect(Some(Rect::new(0.0, 0.0, f64::NAN, 1.0))).is_err());
        assert_eq!(state.inset(), inset(30.0, 2.0, 2.0, 2.0));
        assert_eq!((state.min(), state.max(), state.float_rect()), (None, None, None));
    }

    #[test]
    fn the_room_a_frame_took_goes_with_the_generation_that_set_it() {
        let mut state = ClientProps::default();
        state.set_inset(inset(28.0, 0.0, 0.0, 0.0), 7).unwrap();
        assert!(!state.drop_inset_of(8), "another generation's retirement leaves it");
        assert_eq!(state.inset(), inset(28.0, 0.0, 0.0, 0.0));
        // The same value written again by another plugin keeps the owner: only a change says whose frame it is.
        state.set_inset(inset(28.0, 0.0, 0.0, 0.0), 8).unwrap();
        assert!(state.drop_inset_of(7));
        assert_eq!(state.inset(), Inset::default());
        // Zero room belongs to nobody.
        state.set_inset(inset(5.0, 0.0, 0.0, 0.0), 7).unwrap();
        state.set_inset(Inset::default(), 7).unwrap();
        assert!(!state.drop_inset_of(7));
    }

    #[test]
    fn a_reload_carries_the_rectangles_and_nothing_the_plugin_says_again() {
        let mut old = ClientProps::default();
        assert!(old.carried().is_none());
        old.set_floating(true);
        old.set_min(Some((1.0, 1.0))).unwrap();
        assert!(old.carried().is_none());
        old.left_at(Rect::new(1.0, 2.0, 3.0, 4.0));
        old.fit_to(inset(1.0, 1.0, 1.0, 1.0));
        let kept = old.carried().expect("a rectangle to carry");
        let mut next = ClientProps::default();
        next.set_min(Some((5.0, 5.0))).unwrap();
        next.put_snap(Snap {
            zone: STD_SNAP_TOP,
            floating: Rect::new(0.0, 0.0, 1.0, 1.0),
            region: None,
        });
        next.adopt(&kept);
        assert_eq!(next.float_rect(), Some(Rect::new(1.0, 2.0, 3.0, 4.0)));
        assert_eq!(next.fitted(), Some(inset(1.0, 1.0, 1.0, 1.0)));
        assert_eq!(next.min(), Some((5.0, 5.0)));
        assert_eq!(next.snap().map(|snap| snap.zone), Some(STD_SNAP_TOP));
        assert!(!next.floating());
    }
}
