//! What the layout pass knows of one workspace: what it last saw, what its layout has not heard of yet, and whether it is due a
//! compute.
//!
//! The turn's at-rest optimisation (`turn.rs`) rests on one rule, and the rule lives here:
//!
//! - a change that affects where the windows go makes the workspace due a compute ([`Workspace::invalidate`]): a member joins,
//!   leaves or trades places, the gaps or the layout change, the workspace is shown or its area changes, a window's frame or its
//!   floating flag changes, a split moves;
//! - a change to a flag the pass reads of a window (`focused`, `fullscreen`, `maximised`) makes the next pass read the flags again
//!   ([`Workspace::rescan`]);
//! - a workspace that is neither, whose members, gaps, area and layout revision are as the last pass saw them, is at rest
//!   ([`Workspace::at_rest`]), and the pass leaves it alone.
//!
//! The workspace's own operations (membership, gaps, layout) keep this bookkeeping themselves, so a caller never sets it by hand.

use gnoblin_core::host::Rect;

use super::{Gaps, Workspace};
use crate::state::NodeId;

/// The pass's bookkeeping of a workspace.
pub(super) struct Pass {
    /// The clients that joined since the layout last heard of them.
    arrived: Vec<NodeId>,
    /// The clients that left since the layout last heard of them.
    departed: Vec<NodeId>,
    /// The pairs of clients that traded places since the layout last heard of it: it hears of them in its next pass, never inside the
    /// call that traded them.
    swapped: Vec<(NodeId, NodeId)>,
    /// The layout has to compute again the next time the workspace is shown.
    dirty: bool,
    /// The focused client the layout last computed for: a change of focus is a reason to compute again.
    focus_seen: Option<NodeId>,
    /// The fullscreen and maximised clients the layout last computed for.
    cover_seen: String,
    /// The layout's revision when the workspace was last looked at.
    revision: Option<u64>,
    /// The gaps the layout last saw.
    gaps_seen: Gaps,
    /// The area the layout last computed for.
    area: Option<Rect>,
    /// A flag the layout reads of one of the workspace's windows changed since the pass last read them: the next pass reads them
    /// again.
    scan_stale: bool,
    /// The members the flags were last read for, in order.
    scanned: Vec<NodeId>,
}

impl Pass {
    /// A workspace the pass has not seen: it is read and computed the first time it is shown.
    pub(super) fn new(gaps: Gaps) -> Pass {
        Pass {
            arrived: Vec::new(),
            departed: Vec::new(),
            swapped: Vec::new(),
            dirty: true,
            focus_seen: None,
            cover_seen: String::new(),
            revision: None,
            gaps_seen: gaps,
            area: None,
            scan_stale: true,
            scanned: Vec::new(),
        }
    }
}

/// What a workspace's layout is told before it computes: the clients that traded places, left and arrived since it last heard.
pub(crate) struct News {
    pub(crate) swapped: Vec<(NodeId, NodeId)>,
    pub(crate) departed: Vec<NodeId>,
    pub(crate) arrived: Vec<NodeId>,
}

impl Workspace {
    /// Something the layout computes from changed that the workspace does not see (an option of the layout, a divider, the room a
    /// window's frame takes, the area it is shown on): the layout computes again the next time the workspace is shown.
    pub(crate) fn invalidate(&mut self) {
        self.pass.dirty = true;
    }

    /// A flag the pass reads of one of the workspace's windows (`focused`, `fullscreen`, `maximised`, the room its frame takes) may
    /// have changed: the next pass reads them again.
    pub(crate) fn rescan(&mut self) {
        self.pass.scan_stale = true;
    }

    /// `client` joined; `arrived` says the layout hears of it as an arrival, which places it.
    pub(super) fn joined(&mut self, client: NodeId, arrived: bool) {
        self.clients.push(client);
        self.pass.dirty = true;
        if arrived {
            self.pass.arrived.push(client);
        }
    }

    /// `client` left: where it was in the order, when it was a member.
    pub(super) fn left(&mut self, client: NodeId) -> Option<usize> {
        let at = self.clients.iter().position(|one| *one == client);
        self.clients.retain(|one| *one != client);
        self.pass.dirty = true;
        at
    }

    /// `client`, already a member, is offered to the layout as an arrival.
    pub(super) fn offered(&mut self, client: NodeId) {
        self.pass.arrived.push(client);
        self.pass.dirty = true;
    }

    /// `client` left before the layout heard of its arrival, so it never was there for the layout; otherwise the layout hears that it
    /// left when `seen` says the layout knew it (it was offered, or was there before the plugin).
    pub(super) fn forget_arrival(&mut self, client: NodeId, seen: bool) {
        if let Some(at) = self.pass.arrived.iter().position(|one| *one == client) {
            self.pass.arrived.remove(at);
        } else if seen {
            self.pass.departed.push(client);
        }
    }

    /// The members at `first` and `second`, `a` and `b`, trade places; the layout hears of it in its next pass.
    pub(super) fn traded(&mut self, first: usize, second: usize, a: NodeId, b: NodeId) {
        self.clients.swap(first, second);
        self.pass.dirty = true;
        self.pass.swapped.push((a, b));
    }

    /// The workspace has another layout: it has seen none of its revisions.
    pub(super) fn layout_replaced(&mut self) {
        self.pass.revision = None;
        self.pass.dirty = true;
    }

    /// Whether the pass has nothing to do for the workspace at the layout's `revision`, laid out in `area` (none when there is nowhere
    /// to lay it out), `shown` when an output shows it. It holds when everything [`Workspace::note_layout`], [`Workspace::note_scan`]
    /// and [`Workspace::begin_compute`] look at is as the last pass saw it:
    ///
    /// - the layout's revision and the gaps;
    /// - the windows' flags, which are not read here: `rescan` says one changed;
    /// - the members and their order, compared with what was scanned, and no window that arrived, left or swapped that the layout is
    ///   to be told of;
    /// - a shown workspace is not due a compute and was computed for `area`.
    ///
    /// A workspace with no area is at rest when the revision and the gaps are as they were: the pass looks at no window of it.
    pub(crate) fn at_rest(&self, revision: u64, area: Option<Rect>, shown: bool) -> bool {
        let pass = &self.pass;
        if pass.revision != Some(revision) || self.gaps != pass.gaps_seen {
            return false;
        }
        let Some(area) = area else {
            return true;
        };
        if pass.scan_stale
            || !pass.arrived.is_empty()
            || !pass.departed.is_empty()
            || !pass.swapped.is_empty()
            || self.clients != pass.scanned
        {
            return false;
        }
        !shown || (!pass.dirty && pass.area == Some(area))
    }

    /// The pass looks at the workspace for the layout's `revision`: a revision or gaps other than it last saw make it due a compute.
    pub(crate) fn note_layout(&mut self, revision: u64) {
        let pass = &mut self.pass;
        if pass.revision != Some(revision) {
            pass.dirty = true;
            pass.revision = Some(revision);
        }
        if self.gaps != pass.gaps_seen {
            pass.gaps_seen = self.gaps;
            pass.dirty = true;
        }
    }

    /// The pass read the flags of the members: `focused` is the focused one, and `covering` names the fullscreen and maximised ones.
    /// A focus or covering windows other than it last computed for make the workspace due a compute. Whether the covering windows
    /// changed, which a write the compositor has not answered may have made.
    pub(crate) fn note_scan(&mut self, focused: Option<NodeId>, covering: String) -> bool {
        let pass = &mut self.pass;
        pass.scan_stale = false;
        pass.scanned.clone_from(&self.clients);
        if focused != pass.focus_seen {
            pass.focus_seen = focused;
            pass.dirty = true;
        }
        if covering == pass.cover_seen {
            return false;
        }
        pass.cover_seen = covering;
        pass.dirty = true;
        true
    }

    /// Hands the layout what it has not heard of, which it is told once.
    pub(crate) fn take_news(&mut self) -> News {
        News {
            swapped: std::mem::take(&mut self.pass.swapped),
            departed: std::mem::take(&mut self.pass.departed),
            arrived: std::mem::take(&mut self.pass.arrived),
        }
    }

    /// Starts a compute for `area` when the workspace is due one or its area moved: `None` when it is not; otherwise the area it last
    /// computed for, when that differs from `area`.
    pub(crate) fn begin_compute(&mut self, area: Rect) -> Option<Option<Rect>> {
        let pass = &mut self.pass;
        let before = pass.area;
        if !pass.dirty && before == Some(area) {
            return None;
        }
        pass.dirty = false;
        pass.area = Some(area);
        Some(before.filter(|before| *before != area))
    }

    /// The layout's revision after the pass's hooks and compute: an option they changed is not a reason for another pass.
    pub(crate) fn note_revision(&mut self, revision: u64) {
        self.pass.revision = Some(revision);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::floating::{DEFAULT_CASCADE_STEP, PlaceMode};
    use crate::layout::LayoutObj;
    use crate::workspace::Spec;

    const AREA: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 800.0,
        height: 600.0,
    };

    fn workspace() -> Workspace {
        let spec = Spec::new("w".to_owned()).unwrap();
        Workspace::new(
            spec,
            LayoutObj::floating(PlaceMode::FreeSpace, DEFAULT_CASCADE_STEP),
            1,
            false,
        )
    }

    /// One pass over a shown workspace at revision 0: what the turn does when it is not at rest.
    fn pass(ws: &mut Workspace) {
        ws.note_layout(0);
        ws.note_scan(None, String::new());
        let _ = ws.take_news();
        let _ = ws.begin_compute(AREA);
        ws.note_revision(0);
    }

    #[test]
    fn a_workspace_is_at_rest_after_a_pass_until_something_it_lays_out_from_changes() {
        let mut ws = workspace();
        assert!(
            !ws.at_rest(0, Some(AREA), true),
            "a new workspace is due its first compute"
        );
        pass(&mut ws);
        assert!(ws.at_rest(0, Some(AREA), true), "nothing changed since the pass");
        assert!(!ws.at_rest(1, Some(AREA), true), "the layout's revision moved");
        assert!(
            !ws.at_rest(0, Some(Rect { width: 640.0, ..AREA }), true),
            "the area moved"
        );
        ws.rename("other".to_owned());
        assert!(ws.at_rest(0, Some(AREA), true), "a name is not the layout's");
    }

    #[test]
    fn a_gap_change_lays_the_workspace_out_again() {
        let mut ws = workspace();
        pass(&mut ws);
        ws.set_gaps(Gaps::new(4.0, 8.0, "gaps").unwrap());
        assert!(!ws.at_rest(0, Some(AREA), true));
        pass(&mut ws);
        assert!(ws.at_rest(0, Some(AREA), true));
    }

    #[test]
    fn a_member_that_joins_is_news_and_one_that_leaves_before_the_layout_heard_is_not() {
        let mut ws = workspace();
        pass(&mut ws);
        ws.joined(7, true);
        ws.joined(8, true);
        assert!(!ws.at_rest(0, Some(AREA), true));
        ws.forget_arrival(8, true);
        assert_eq!(ws.left(8), Some(1));
        let news = ws.take_news();
        assert_eq!((news.arrived, news.departed), (vec![7], Vec::new()));
        ws.note_scan(None, String::new());
        assert_eq!(ws.begin_compute(AREA), Some(None), "due a compute, on the area it had");
        ws.forget_arrival(7, true);
        assert_eq!(
            ws.take_news().departed,
            vec![7],
            "a member the layout placed is told that it left"
        );
    }

    #[test]
    fn a_flag_change_is_read_again_and_a_covering_change_says_so() {
        let mut ws = workspace();
        pass(&mut ws);
        ws.rescan();
        assert!(!ws.at_rest(0, Some(AREA), true), "the flags are read again");
        assert!(ws.note_scan(None, "3".to_owned()), "a window covers the workspace now");
        assert!(!ws.note_scan(None, "3".to_owned()), "as it was noted");
        assert_eq!(ws.begin_compute(AREA), Some(None), "a covering change is due a compute");
        assert_eq!(ws.begin_compute(AREA), None, "and once");
    }

    #[test]
    fn a_workspace_that_is_not_shown_stays_due_until_it_is() {
        let mut ws = workspace();
        pass(&mut ws);
        ws.invalidate();
        assert!(
            ws.at_rest(0, Some(AREA), false),
            "nothing to read while it is not shown"
        );
        assert!(!ws.at_rest(0, Some(AREA), true), "and a compute once it is");
        drop(ws.replace_layout(LayoutObj::floating(PlaceMode::FreeSpace, DEFAULT_CASCADE_STEP)));
        assert!(
            !ws.at_rest(0, None, false),
            "a new layout's revision is not one the workspace saw"
        );
    }
}
