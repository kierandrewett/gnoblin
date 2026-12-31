//! The turn: what the library does once after the listeners of a dispatch turn have run.
//!
//! Anything that changes a workspace (a client joins, a gap changes, an output appears) marks it dirty and posts one turn to the
//! plugin thread. The core runs posted work before the events of the next dispatch, so the turn sees the tree as the last batch
//! left it. It does what the TypeScript `layout_driver.ts` does after listeners: it tells the plugin's listeners what changed, and
//! computes the workspaces that are dirty and shown, writes their placements as tree writes (one transaction at the end of the
//! dispatch cycle, coalesced per property by the core), and shows and hides windows. A workspace that is not shown stays dirty
//! until it is.
//!
//! Refusal and resend are the core's: a transaction the compositor refuses `stale-base` is sent again by the core's gate. What the
//! core hands back as a lost write is not part of its table, so the driver finds a lost placement itself: a window that still holds
//! what it held before the pass wrote its rectangle was never moved, and its workspace is laid out again (at most three times in a
//! row, so a compositor that keeps refusing is not asked for ever). What the pass knows about the last rectangle it wrote to a window
//! is that window's [`PlacementWrite`], whose fields only this module reads: the plugin's record of the client (`plugin_state.rs`) is another.
//!
//! A pass reads the focus, fullscreen and maximised flags of a workspace's windows only when one may have changed: the handler of each
//! of those properties marks the workspace (`scan_again`), and a workspace that is not marked, whose members, gaps, area and layout
//! revision are as the last pass saw them, and that is not due a compute, is left alone (`workspace_at_rest`). A turn that only a title
//! changed therefore costs the same at any number of windows. Lost writes are looked for in the windows whose placement has not been
//! seen held (`unverified`), and a pass that reads staged values (`settle`) looks at everything.
//!
//! A flag a pass reads may be a write the compositor has not answered: the tree shows a write that was sent until the answer comes (the
//! library's own answer to a window's request is one), and a write the compositor refuses, or drops after the gate's resends, is
//! forgotten with no event, so the flag reads as it was and nothing says so. A pass that finds the windows that cover their workspace
//! (the fullscreen and maximised ones) other than it had noted them therefore reads the workspace again once the compositor has
//! answered everything sent (`reread_when_answered`). `focused` is read-only for a plugin, so no write of it is ever in flight.

use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use gnoblin_core::host::{Host, LogLevel, Rect};
use gnoblin_std_abi as abi;

use crate::animation::easing::Easing;
use crate::animation::staging::{Curve, Prop, Staged};
use crate::animation::transaction::Options;
use crate::floating::{grow, shrink, whole_pixels};
use crate::layout::{LayoutContext, Placement};
use crate::nodes;
use crate::state::{self, Id, NodeId, Notice, State, Std};
use crate::workspace::News;

/// What the layout pass knows about the last rectangle it wrote to one window, and whether the compositor took it: the record of one
/// window's write verification, private to the pass (the plugin never sees it and a reload does not carry it).
///
/// A write the compositor never took leaves the window at `before`, and the pass that finds it there lays the workspace out again
/// (at most [`LOST_RETRIES`] times in a row). Until the compositor has answered the transaction that carried the write, a window that
/// does not hold it may simply not have heard of the change, so the record is not looked at (`acknowledge`).
#[derive(Debug, Default)]
pub(crate) struct PlacementWrite {
    /// What the last pass wrote to the window's rectangle, and what the window held before it did.
    expected: Option<Rect>,
    before: Option<Rect>,
    /// How many passes in a row found the expected rectangle missing.
    lost: u8,
    /// The compositor answered the transaction that carried the expected rectangle.
    acked: bool,
    /// The layout pass that wrote the expected rectangle.
    pass: u64,
    /// The geometry changed since the listeners were last told.
    geometry_pending: bool,
}

/// Whether the record of a window's write can be checked yet.
enum WriteWatch {
    /// No write is expected: the last one changed nothing, was seen to hold, was given up on, or was another's to undo.
    Idle,
    /// The compositor has not answered the transaction that carries the write.
    Unanswered,
    /// The window's rectangle says whether the write was taken (`PlacementWrite::settle`).
    Answered,
}

/// What a window's rectangle says about the write the pass made to it.
#[derive(Debug, PartialEq, Eq)]
enum WriteVerdict {
    /// No write is expected.
    Idle,
    /// The window holds what the pass wrote.
    Held,
    /// The window still holds what it held before: the write was lost, and the workspace is laid out again.
    Lost,
    /// The write was lost [`LOST_RETRIES`] times in a row: the pass stops asking.
    GaveUp,
    /// Somebody else moved the window since: not a lost write, and not this pass's to undo.
    Moved,
}

impl PlacementWrite {
    /// The pass wrote `bounds` to the window, which held `before`, in pass `pass`. A write that changes nothing expects nothing.
    pub(crate) fn wrote(&mut self, before: Rect, bounds: Rect, pass: u64) {
        let changed = before != bounds;
        self.before = changed.then_some(before);
        self.expected = changed.then_some(bounds);
        self.lost = 0;
        self.acked = false;
        self.pass = pass;
    }

    /// Whether the window holds a rectangle the pass wrote that was not yet seen to be taken.
    pub(crate) fn expects(&self) -> bool {
        self.expected.is_some()
    }

    /// The compositor answered everything sent up to pass `pass`: a write of that pass or an earlier one can now be told lost.
    pub(crate) fn acknowledge(&mut self, pass: u64) {
        if self.pass <= pass {
            self.acked = true;
        }
    }

    /// The window's geometry changed: the listeners are told at the next turn.
    pub(crate) fn geometry_changed(&mut self) {
        self.geometry_pending = true;
    }

    /// Whether the geometry changed since the listeners were last told; they are told now.
    pub(crate) fn take_geometry_pending(&mut self) -> bool {
        std::mem::take(&mut self.geometry_pending)
    }

    fn watch(&self) -> WriteWatch {
        match self.expected.zip(self.before) {
            None => WriteWatch::Idle,
            Some(_) if !self.acked => WriteWatch::Unanswered,
            Some(_) => WriteWatch::Answered,
        }
    }

    /// Compares the window's rectangle `now` with what the pass wrote, once the compositor has answered.
    fn settle(&mut self, now: Rect) -> WriteVerdict {
        let Some((expected, before)) = self.expected.zip(self.before) else {
            return WriteVerdict::Idle;
        };
        if now == expected {
            self.lost = 0;
            WriteVerdict::Held
        } else if now == before {
            self.lost += 1;
            if self.lost > LOST_RETRIES {
                self.expected = None;
                self.before = None;
                WriteVerdict::GaveUp
            } else {
                WriteVerdict::Lost
            }
        } else {
            self.expected = None;
            self.before = None;
            self.lost = 0;
            WriteVerdict::Moved
        }
    }
}

/// How many passes in a row may find a placement missing before the driver stops asking.
const LOST_RETRIES: u8 = 3;

/// Posts a turn to the plugin thread, once: a turn that is posted and has not run is enough for any number of changes.
pub(crate) fn schedule(std: &Rc<Std>) {
    if std.scheduled.replace(true) {
        return;
    }
    let (g, ctx) = {
        let st = std.st.borrow();
        (st.g.clone(), st.ctx)
    };
    let posted = g.poster().post(move |_g| {
        if let Some(std) = state::find(ctx) {
            turn(&std);
        }
    });
    if posted.is_err() {
        std.scheduled.set(false);
    }
}

/// One turn: the first one gives the windows that waited a workspace; every one tells the listeners what changed, runs the layout
/// pass, and tells them what the pass changed.
pub(crate) fn turn(std: &Rc<Std>) {
    std.scheduled.set(false);
    let g = std.g();
    {
        let mut st = std.st.borrow_mut();
        if let Err(fail) = st.begin_desktop() {
            g.log_at(
                LogLevel::Warn,
                &format!("gnoblin-std: no default workspace: {}", fail.message),
            );
        }
        st.flush_geometry();
        st.anim_flush();
        if st.desktop {
            st.reflow_displays();
        }
    }
    std.drain();
    layout_pass(std, &g);
    std.st.borrow_mut().apply_styles(true);
    std.st.borrow_mut().publish_active_workspace();
    crate::display_objects::frame(std);
    let wrote = std::mem::take(&mut std.st.borrow_mut().placements_written);
    if wrote {
        acknowledge_writes(std, &g);
    }
    let unconfirmed = std::mem::take(&mut std.st.borrow_mut().cover_unconfirmed);
    if !unconfirmed.is_empty() {
        reread_when_answered(std, &g, unconfirmed);
    }
    std.drain();
    // The views of workspaces follow what the pass did.
    let ctx = std.st.borrow().ctx;
    if let Some(world) = crate::scene::registry::find(ctx) {
        world.mirror_turn();
    }
    // The objects of the transitions that settled hear it from the next turn.
    let settled = std.st.borrow_mut().anim_take_settled();
    if !settled.is_empty() {
        crate::animation::objects::announce(ctx, settled);
    }
    // The layout pass and the drains told of closed windows, and what is queued holds what it names: their `Client`s go now.
    crate::object::client::turn_over(ctx);
}

/// The passes of a turn that a staged transition runs against its staged state, so what they write is staged with the callback's:
/// the layout pass, then the style pass.
pub(crate) fn settle(std: &Rc<Std>) {
    let g = std.g();
    // What the pass reads of a window is what the transition staged, which the tree does not hold and says nothing of when it does
    // not take it (the callback failed, or the commit was refused). So `scan_all` is set twice, on purpose: before the pass, so that it
    // looks at every window against the staged state; and after it, because the pass has noted that staged state as read, and the
    // next turn has to look at every window again against the tree.
    std.st.borrow_mut().scan_all = true;
    layout_pass(std, &g);
    std.st.borrow_mut().scan_all = true;
    std.st.borrow_mut().apply_styles(false);
}

/// A slide the pass started: the windows have been moved to where it begins, and these are the writes that carry them home.
struct Play {
    moves: Vec<(NodeId, f64)>,
    duration_ms: f64,
    from: Id,
    resting: Vec<(NodeId, f64)>,
}

/// The layout pass: recomputes the workspaces that changed and applies their placements.
fn layout_pass(std: &Rc<Std>, g: &Host) {
    {
        let mut st = std.st.borrow_mut();
        let all = std::mem::take(&mut st.scan_all);
        if all {
            for ws in st.ws.values_mut() {
                ws.rescan();
            }
        }
        st.relay_lost_writes(all);
        st.fill_desks();
        st.counters.layout_passes += 1;
    }
    let workspaces = std.st.borrow().workspaces.clone();
    for workspace in workspaces {
        pass_workspace(std, g, workspace);
    }
    let plays = {
        let mut st = std.st.borrow_mut();
        // The window that had the keyboard stays `last_focus` until another takes it: the compositor drops the keyboard the moment a
        // window closes, while the window's node is still in the tree (its picture fades out), so its close still hands the keyboard
        // on (`client_destroyed`).
        if let Some(focus) = nodes::focused_window(&st.g, &st.clients) {
            st.last_focus = Some(focus);
        }
        let plays = st.start_slides();
        st.sync_visibility();
        plays
    };
    for play in plays {
        play_slide(std, g, play);
    }
}

/// Once the compositor has answered the transaction that carries this pass's placements, a window that does not hold what the pass
/// wrote is one whose write was lost. Before it has, the tree may simply not have heard of the change yet.
fn acknowledge_writes(std: &Rc<Std>, g: &Host) {
    let (ctx, pass) = {
        let st = std.st.borrow();
        (st.ctx, st.counters.layout_passes)
    };
    let _ = g.flush(move |_serial| {
        if let Some(std) = state::find(ctx) {
            for rec in std.st.borrow_mut().rec.values_mut() {
                rec.writes.acknowledge(pass);
            }
        }
    });
}

/// A pass read the windows that cover `workspaces` (the fullscreen and maximised ones) other than it had noted them, and what it read may
/// be a write the compositor has not answered. Once it has answered everything sent, the workspaces' flags are read again: a write that
/// was refused, or dropped after its resends, is forgotten with no event, and the pass that finds the flags changed asks again, so this
/// ends when they hold.
fn reread_when_answered(std: &Rc<Std>, g: &Host, workspaces: BTreeSet<Id>) {
    let ctx = std.st.borrow().ctx;
    let _ = g.flush(move |_answer| {
        if let Some(std) = state::find(ctx) {
            {
                let mut st = std.st.borrow_mut();
                for workspace in &workspaces {
                    if let Some(ws) = st.ws.get_mut(workspace) {
                        ws.rescan();
                    }
                }
            }
            schedule(&std);
        }
    });
}

/// Everything the pass needs to know about one workspace before it calls the layout.
struct Plan {
    cx: LayoutContext,
    news: News,
}

/// What a workspace that has to be computed again is computed from.
struct Compute {
    /// The area the layout last computed for, when it differs from the area now.
    moved_from: Option<Rect>,
    tiled: Vec<NodeId>,
}

fn pass_workspace(std: &Rc<Std>, g: &Host, workspace: Id) {
    // The layout and its revision first: asking for the revision calls into the plugin, which must not happen inside a borrow.
    let Some(layout) = std.st.borrow().ws.get(&workspace).map(|ws| Rc::clone(ws.layout())) else {
        return;
    };
    let revision = layout.revision();
    // A workspace whose windows, area, gaps and layout are as the last pass left them, and that is not due a compute, has nothing to
    // read and nothing to write: what it would read of every window is what `plan_workspace` read before (`workspace_at_rest`).
    if std.st.borrow().workspace_at_rest(workspace, revision) {
        return;
    }
    let Some(plan) = std.st.borrow_mut().plan_workspace(workspace, revision) else {
        return;
    };
    for (a, b) in &plan.news.swapped {
        layout.clients_swapped(*a, *b);
    }
    // A layout that hands the keyboard on (the strip) names the window that takes it; it takes it only while a plugin runs the
    // focus policy. The layout hears of the departure either way.
    for client in &plan.news.departed {
        if let Some(next) = layout.client_removed(&plan.cx, *client)
            && crate::policy::focus_runs(std.st.borrow().ctx)
        {
            let _ = g.window_handle(gnoblin_core::host::NodeId(next)).focus();
        }
    }
    let insets: HashMap<NodeId, crate::floating::Inset> = {
        let st = std.st.borrow();
        plan.cx
            .children
            .iter()
            .map(|child| (*child, st.inset_of(*child)))
            .collect()
    };
    // A window the plugin gave floating bounds is where the user wants it: the floating layout leaves it alone.
    let floated: std::collections::HashSet<NodeId> = {
        let st = std.st.borrow();
        plan.news
            .arrived
            .iter()
            .copied()
            .filter(|client| st.has_floating_bounds(*client))
            .collect()
    };
    // A toplevel that maps again goes back where it floated when it unmapped.
    let returning: HashMap<NodeId, (f64, f64)> = {
        let st = std.st.borrow();
        plan.news
            .arrived
            .iter()
            .filter_map(|client| Some((*client, st.rec.get(client)?.returns_to?)))
            .collect()
    };
    for client in &plan.news.arrived {
        // A window that asked for fullscreen before the layout heard of it already covers its output; the layout's placement is for the
        // window it goes back to, not for the output it covers.
        let covering = nodes::flag(g, *client, "fullscreen").then(|| nodes::rect_of(g, *client));
        layout.client_added(
            g,
            &plan.cx,
            *client,
            &crate::layout::Known {
                insets: &insets,
                floated: &floated,
                returning: &returning,
            },
        );
        if let Some(cover) = covering {
            std.st.borrow_mut().keep_covering(*client, &cover);
        }
    }
    {
        // Refit changed frames before placing their windows; new arrivals keep their current frame.
        let mut st = std.st.borrow_mut();
        let mut moved = false;
        for client in &plan.cx.children {
            if st.fit_pending(*client) && nodes::alive(&st.g, *client) && st.follow_frame(*client, &plan.cx.area) {
                moved = true;
            }
        }
        if moved {
            st.invalidate_workspace(workspace);
        }
    }
    let run = std.st.borrow_mut().begin_compute(workspace, &plan);
    if let Some(run) = run {
        if let Some(before) = &run.moved_from {
            layout.area_changed(before, &plan.cx.area);
        }
        let mut cx = plan.cx.clone();
        cx.children.clone_from(&run.tiled);
        if layout.wants_pointer() {
            cx.pointer = nodes::pointer(g);
        }
        std.st.borrow_mut().counters.computes += 1;
        match layout.compute(&cx) {
            Ok(placements) => std
                .st
                .borrow_mut()
                .apply_placements(&run.tiled, &placements, &plan.cx.area),
            Err(fail) if fail.code == gnoblin_core_abi::E_BUSY => {
                // The layout has no answer yet (a program plugin's, which the host waits a bounded time for): the windows stay
                // where they are, and the workspace computes again on the next turn, as it does when the layout's options change.
                std.st.borrow_mut().invalidate_workspace(workspace);
                schedule(std);
            }
            Err(fail) => {
                std.st.borrow_mut().compute_failed = Some(fail.message.clone());
                // A transition that is committing answers the failure to the plugin that asked for it (`transaction::commit`), so it is
                // not also a notice of the turn.
                if !std.stage.is_open() {
                    g.log_at(
                        crate::object::failure_level(fail.code),
                        &format!(
                            "gnoblin-std: workspace {workspace}: the layout's compute failed: {}",
                            fail.message
                        ),
                    );
                }
            }
        }
    }
    // Hooks and compute may have changed the layout's own options: record them so they do not trigger another pass.
    let after = layout.revision();
    if let Some(ws) = std.st.borrow_mut().ws.get_mut(&workspace) {
        ws.note_revision(after);
    }
}

impl State {
    /// The windows whose geometry changed since the listeners were last told: one event each. Nothing is looked at while no window's
    /// `geometry_pending` is set, which `geometry_waiting` says (`client_changed` sets both).
    pub(crate) fn flush_geometry(&mut self) {
        if !std::mem::take(&mut self.geometry_waiting) {
            return;
        }
        for client in self.clients.clone() {
            let pending = self
                .rec
                .get_mut(&client)
                .is_some_and(|rec| rec.writes.take_geometry_pending());
            if !pending || !nodes::alive(&self.g, client) {
                continue;
            }
            let mut notice = Notice::new(
                abi::STD_EVENT_GEOMETRY_CHANGED,
                client,
                self.holders(abi::STD_COLLECTION_CLIENTS, client),
            );
            notice.rect = nodes::rect_of(&self.g, client);
            self.notices.push(notice);
        }
    }

    /// Whether the pass has nothing to do for `workspace` ([`crate::workspace::Workspace::at_rest`]). The layout's revision, the
    /// area and whether a desk shows the workspace are read again here, as they are cheap; the windows' `focused`, `fullscreen` and
    /// `maximised` flags are not: the workspace is told to read them again when one changed (`scan_again`, called by the handler of
    /// each of those properties), when a pass read staged values (`scan_all`), and when a pass read the windows that cover the
    /// workspace other than it had noted them, which a write the compositor has not answered may have made (`cover_unconfirmed`, read
    /// again once it has).
    pub(crate) fn workspace_at_rest(&self, workspace: Id, revision: u64) -> bool {
        let Some(ws) = self.ws.get(&workspace) else {
            return false;
        };
        let desk = self.desk_showing(workspace);
        let area = match desk {
            Some(desk) => self.area_of_desk(desk),
            None => self.screen_area(),
        };
        ws.at_rest(revision, area, desk.is_some())
    }

    /// A flag of `client` that `plan_workspace` reads changed (`focused`, `fullscreen`, `maximised`): the next pass over its workspace
    /// reads the flags of every window again.
    pub(crate) fn scan_again(&mut self, client: NodeId) {
        if let Some(ws) = self
            .rec
            .get(&client)
            .and_then(|rec| rec.workspace)
            .and_then(|workspace| self.ws.get_mut(&workspace))
        {
            ws.rescan();
        }
    }

    /// Whether the room the client's frame takes is not the one it was last fitted for, so that `follow_frame` has something to do.
    /// It has nothing otherwise, whatever the window's flags are: it returns before it changes anything when the two are equal.
    fn fit_pending(&self, client: NodeId) -> bool {
        self.rec.get(&client).is_some_and(|rec| rec.state.fit_pending())
    }

    /// Finds the windows whose placement the compositor never took: a window that still holds what it held before the last pass
    /// wrote its rectangle. Its workspace is laid out again, and what the pass last wrote to its visibility is forgotten.
    ///
    /// Only the windows in `unverified` are read: one whose rectangle was last seen to be the one written stays where it is until an
    /// event of its geometry says otherwise (`client_changed`), and a window whose placement has not been answered yet waits in the
    /// set. `all` reads every window that holds a written rectangle: a pass that reads staged values, and the turn after it.
    fn relay_lost_writes(&mut self, all: bool) {
        let watched: Vec<NodeId> = if all {
            self.clients.clone()
        } else {
            self.unverified.iter().copied().collect()
        };
        for client in watched {
            let Some(rec) = self.rec.get(&client) else {
                self.unverified.remove(&client);
                continue;
            };
            match rec.writes.watch() {
                WriteWatch::Idle => {
                    self.unverified.remove(&client);
                    continue;
                }
                WriteWatch::Unanswered => continue,
                WriteWatch::Answered => {}
            }
            if !nodes::alive(&self.g, client) {
                continue;
            }
            let now = nodes::rect_of(&self.g, client);
            let Some(rec) = self.rec.get_mut(&client) else {
                continue;
            };
            match rec.writes.settle(now) {
                WriteVerdict::Lost => {
                    rec.written_visible = None;
                    if let Some(workspace) = rec.workspace.and_then(|id| self.ws.get_mut(&id)) {
                        workspace.invalidate();
                    }
                }
                WriteVerdict::Held | WriteVerdict::Moved | WriteVerdict::GaveUp | WriteVerdict::Idle => {
                    self.unverified.remove(&client);
                }
            }
        }
    }

    /// Decides what a workspace needs: marks it due a compute when its layout's options, its gaps, its focus or its covering windows
    /// changed, and gathers what the layout is told. `None` when the workspace is gone or has no area to be laid out in.
    fn plan_workspace(&mut self, workspace: Id, revision: u64) -> Option<Plan> {
        let desk = self.desk_showing(workspace);
        let area = match desk {
            Some(desk) => self.area_of_desk(desk),
            None => self.screen_area(),
        };
        let ws = self.ws.get_mut(&workspace)?;
        ws.note_layout(revision);
        let area = area?;
        // The windows are read only for a workspace with an area to be laid out in, and what is read is what `workspace_at_rest` takes
        // as known until a flag changes or the members do.
        let children = ws.clients().to_vec();
        let focused = children
            .iter()
            .copied()
            .find(|client| nodes::flag(&self.g, *client, "focused"));
        let covering = children
            .iter()
            .filter(|client| {
                nodes::flag(&self.g, **client, "fullscreen") || nodes::flag(&self.g, **client, "maximised")
            })
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        if ws.note_scan(focused, covering) {
            self.cover_unconfirmed.insert(workspace);
        }
        let gaps = ws.gaps();
        let mut news = ws.take_news();
        news.arrived.retain(|client| {
            nodes::alive(&self.g, *client) && self.rec.get(client).and_then(|rec| rec.workspace) == Some(workspace)
        });
        let cx = LayoutContext {
            workspace,
            children,
            area,
            gap_inner: gaps.inner(),
            gap_outer: gaps.outer(),
            focused,
            pointer: None,
        };
        Some(Plan { cx, news })
    }

    /// Starts a compute when the workspace is shown and due one or its area moved: records the area, refits the windows to a new
    /// one, and says which clients the layout places. Floating, fullscreen and maximised windows keep their own placement, and
    /// dialogs stay with their parent and are never tiled.
    fn begin_compute(&mut self, workspace: Id, plan: &Plan) -> Option<Compute> {
        self.desk_showing(workspace)?;
        let area = plan.cx.area;
        let moved_from = self.ws.get_mut(&workspace)?.begin_compute(area)?;
        if let Some(before) = moved_from {
            // An area that only moved (its output moved, or the workspace went to an output of the same size) takes its windows with
            // it, so they keep their place on the output and come back to it when the output moves back. Then, when the work area
            // changes, maximised windows fill it and floating windows move inside it.
            let moved = (before.width, before.height) == (area.width, area.height);
            for client in plan.cx.children.clone() {
                if nodes::alive(&self.g, client) {
                    if moved {
                        self.shift_client(client, area.x - before.x, area.y - before.y);
                    }
                    self.refit_client(client, &area);
                }
            }
        }
        let tiled = plan
            .cx
            .children
            .iter()
            .copied()
            .filter(|client| {
                !self.rec.get(client).is_some_and(|rec| rec.state.floating())
                    && !nodes::flag(&self.g, *client, "fullscreen")
                    && !nodes::flag(&self.g, *client, "maximised")
                    && nodes::node_ref(&self.g, *client, "parent_window").is_none()
            })
            .collect();
        Some(Compute { moved_from, tiled })
    }

    /// The rectangle a placement gives `client`: the content inside the frame the placement's bounds describe, moved by the offset of
    /// its transform's position, to whole pixels. A placement places the FRAME (the content with the room its frame takes on each
    /// side), so the content is what is left of the bounds. With no bounds the frame is the window's own size, frame included,
    /// centred in `area`. A layout may answer fractions (the carousel's ring does, and so may a plugin's own layout); the compositor
    /// takes a window's size in whole pixels and refuses the whole transaction over a fraction, so every edge is rounded here
    /// ([`whole_pixels`]).
    fn placement_bounds(&self, client: NodeId, placement: &Placement, area: &Rect) -> Option<Rect> {
        let inset = self.inset_of(client);
        let Some((dx, dy)) = placement.offset else {
            return placement.bounds.map(|bounds| whole_pixels(&shrink(&bounds, &inset)));
        };
        let own = nodes::rect_of(&self.g, client);
        let room = grow(&Rect::new(0.0, 0.0, own.width, own.height), &inset);
        let base = placement.bounds.unwrap_or_else(|| {
            Rect::new(
                area.x + (area.width - room.width) / 2.0,
                area.y + (area.height - room.height) / 2.0,
                room.width,
                room.height,
            )
        });
        Some(whole_pixels(&shrink(
            &Rect::new(base.x + dx, base.y + dy, base.width, base.height),
            &inset,
        )))
    }

    /// Writes what a layout's placements say: the rectangle, whether the window is tiled, hidden, and where it is in depth. A
    /// client the layout gave no placement is as if placed with the defaults, so a window that leaves a tiled layout for a floating
    /// one stops being tiled. Only what differs from the client's value is written.
    fn apply_placements(&mut self, tiled: &[NodeId], placements: &[Placement], area: &Rect) {
        let g = self.g.clone();
        let placed: HashMap<NodeId, &Placement> =
            placements.iter().map(|placement| (placement.node, placement)).collect();
        for client in tiled {
            let placement = placed.get(client).copied();
            let bounds = placement.and_then(|placement| self.placement_bounds(*client, placement, area));
            if let Some(bounds) = bounds {
                let before = nodes::rect_of(&g, *client);
                nodes::write_rect(&g, *client, &bounds);
                let pass = self.counters.layout_passes;
                if let Some(rec) = self.rec.get_mut(client) {
                    rec.writes.wrote(before, bounds, pass);
                }
                if before != bounds {
                    self.placements_written = true;
                    // Whether the compositor took it is told when it has answered (`relay_lost_writes`).
                    self.unverified.insert(*client);
                } else {
                    self.unverified.remove(client);
                }
            }
            nodes::write_flag(&g, *client, "tiled", placement.is_some_and(|placement| placement.tiled));
            let wanted = placement.is_none_or(|placement| placement.visible);
            if let Some(rec) = self.rec.get_mut(client) {
                rec.shown_by_layout = Some(wanted);
            }
            nodes::write_num(&g, *client, "z", placement.map_or(0.0, |placement| placement.z));
            nodes::write_triple(
                &g,
                *client,
                "rotation",
                placement.map_or([0.0; 3], |placement| placement.rotation),
                [0.0; 3],
            );
            // A window that minimises or is restored owns its scale until the motion ends: a plain write of it here would end the
            // compositor's motion of it, and the window would show at its own size for the rest of the time.
            if !self.rec.get(client).is_some_and(|rec| rec.tuck.is_some()) {
                nodes::write_triple(
                    &g,
                    *client,
                    "scale",
                    placement.map_or([1.0; 3], |placement| placement.scale),
                    [1.0; 3],
                );
            }
        }
    }

    /// Records the intended visibility and writes it only when the value changes.
    pub(crate) fn write_shown(&mut self, client: NodeId, shown: bool) {
        if let Some(rec) = self.rec.get_mut(&client) {
            rec.written_visible = Some(shown);
        }
        nodes::write_flag(&self.g, client, "visible", shown);
    }

    /// Shows the windows of the shown workspace (and of a workspace a slide is leaving) that their layout shows and that are not
    /// minimised, and hides the rest: a minimised window is not drawn and takes no input. A window is written only when what it should
    /// be differs from what this library last wrote.
    fn sync_visibility(&mut self) {
        for workspace in self.workspaces.clone() {
            let shown = self.is_shown(workspace) || self.holding.contains_key(&workspace);
            for client in self.workspace_clients(workspace) {
                let Some(rec) = self.rec.get(&client) else {
                    continue;
                };
                let want = shown && rec.shown_by_layout.unwrap_or(true) && !nodes::flag(&self.g, client, "minimised");
                if rec.written_visible.unwrap_or(true) != want && nodes::alive(&self.g, client) {
                    self.write_shown(client, want);
                }
            }
        }
    }

    /// Starts the slides `show` asked for, once the layout has put every window at rest: the windows of the workspace that comes in
    /// start a screen's width away on the side it comes from, and the windows of the one that leaves move a screen's width the other
    /// way. Returns the writes that carry them to where they rest.
    ///
    /// Where a window rests is its `x` now, unless a slide that has not ended is carrying it off its output: its `x` is then the place
    /// that slide takes it to, and its rest is the one that slide noted (`slide_rest`). A workspace shown again before the slide away
    /// from it ends gets its windows back where they were, not a screen's width away.
    fn start_slides(&mut self) -> Vec<Play> {
        let mut plays = Vec::new();
        for slide in std::mem::take(&mut self.slides) {
            // The slide is as long as the output the incoming workspace is on is wide.
            let Some(area) = self.work_area_of_workspace(slide.to) else {
                continue;
            };
            let travel = slide.direction * area.width;
            let mut moves = Vec::new();
            for client in self.workspace_clients(slide.to) {
                // A window that was still leaving is on screen part of the way: it turns round from where it is drawn, with no
                // jump to the far side. Any other starts a screen's width away, or where the swipe left it.
                let leaving = self.slide_rest.remove(&client);
                let rest = leaving.unwrap_or_else(|| nodes::number(&self.g, client, "x"));
                if leaving.is_none() || slide.progress > 0.0 {
                    nodes::write_num(&self.g, client, "x", rest + travel * (1.0 - slide.progress));
                }
                moves.push((client, rest));
            }
            let mut resting = Vec::new();
            for client in self.workspace_clients(slide.from) {
                let rest = *self
                    .slide_rest
                    .entry(client)
                    .or_insert_with(|| nodes::number(&self.g, client, "x"));
                resting.push((client, rest));
                if slide.progress > 0.0 {
                    nodes::write_num(&self.g, client, "x", rest - travel * slide.progress);
                }
                moves.push((client, rest - travel));
            }
            *self.holding.entry(slide.from).or_insert(0) += 1;
            plays.push(Play {
                moves,
                duration_ms: slide.duration_ms,
                from: slide.from,
                resting,
            });
        }
        plays
    }
}

/// Carries a slide's windows to where they rest, with the compositor's own tween, and hides the ones that left once it is over.
fn play_slide(std: &Rc<Std>, g: &Host, play: Play) {
    let ctx = std.st.borrow().ctx;
    let duration = play.duration_ms;
    let moves = play.moves;
    let leaving: BTreeSet<NodeId> = play.resting.iter().map(|(client, _)| *client).collect();
    // The offsets were written this turn; the timed writes start from them once they have been sent: each window's `x` goes to where
    // it rests along the CSS `ease-out` curve, all of them as one transition. A window that is no longer leaving by then (it went to
    // another workspace, as a sticky window goes with the one shown, or a later slide brings it back) has its place already.
    let started = g.flush(move |_serial| {
        if let Some(std) = state::find(ctx) {
            let samples = Easing::EaseOut.samples();
            {
                let mut st = std.st.borrow_mut();
                let entries: Vec<Staged> = moves
                    .iter()
                    .filter(|(client, _)| {
                        nodes::alive(&st.g, *client)
                            && (!leaving.contains(client) || st.slide_rest.contains_key(client))
                    })
                    .map(|(client, target)| Staged {
                        node: *client,
                        key: "x".to_owned(),
                        value: Prop::Number(*target),
                        curve: Some(Curve {
                            duration_ms: duration,
                            samples: samples.clone(),
                        }),
                    })
                    .collect();
                let options = Options {
                    duration_ms: duration,
                    delay_ms: 0.0,
                    samples: samples.clone(),
                    autoplay: true,
                };
                let _ = st.transition_commit(entries, &options);
            }
            std.drain();
        }
    });
    if let Err(error) = started {
        g.log_at(
            LogLevel::Warn,
            &format!("gnoblin-std: a workspace slide could not start: {error}"),
        );
    }
    let (from, resting) = (play.from, play.resting);
    let ms = play.duration_ms.round().clamp(1.0, f64::from(u32::MAX)) as u32;
    let ended = g.after(ms, move |_| {
        let Some(std) = state::find(ctx) else {
            return;
        };
        {
            let mut st = std.st.borrow_mut();
            let left = st.holding.get(&from).copied().unwrap_or(1).saturating_sub(1);
            if left > 0 {
                st.holding.insert(from, left);
                return;
            }
            st.holding.remove(&from);
            for (client, rest) in &resting {
                // A window a later slide brought back, or that went to another workspace meanwhile, has its place back already.
                if st.slide_rest.remove(client).is_none() || !nodes::alive(&st.g, *client) {
                    continue;
                }
                let here = st.rec.get(client).and_then(|rec| rec.workspace) == Some(from);
                if here && !st.is_shown(from) {
                    st.write_shown(*client, false);
                }
                nodes::write_num(&st.g, *client, "x", *rest);
            }
        }
        std.drain();
    });
    if let Err(error) = ended {
        g.log_at(
            LogLevel::Warn,
            &format!("gnoblin-std: a workspace slide cannot end: {error}"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::{PlacementWrite as Writes, WriteVerdict as Verdict, WriteWatch as Watch};

    const BEFORE: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 100.0,
        height: 100.0,
    };
    const WROTE: Rect = Rect {
        x: 10.0,
        y: 10.0,
        width: 200.0,
        height: 100.0,
    };

    fn written(pass: u64) -> Writes {
        let mut writes = Writes::default();
        writes.wrote(BEFORE, WROTE, pass);
        writes
    }

    #[test]
    fn a_write_that_changed_nothing_expects_nothing() {
        let mut writes = Writes::default();
        writes.wrote(BEFORE, BEFORE, 1);
        assert!(!writes.expects());
        assert!(matches!(writes.watch(), Watch::Idle));
    }

    #[test]
    fn a_write_is_looked_at_only_after_the_compositor_answered_its_pass() {
        let mut writes = written(5);
        assert!(writes.expects());
        assert!(matches!(writes.watch(), Watch::Unanswered));
        writes.acknowledge(4);
        assert!(matches!(writes.watch(), Watch::Unanswered));
        writes.acknowledge(5);
        assert!(matches!(writes.watch(), Watch::Answered));
    }

    #[test]
    fn a_window_that_holds_the_write_is_settled() {
        let mut writes = written(1);
        writes.acknowledge(1);
        assert_eq!(writes.settle(WROTE), Verdict::Held);
        assert!(writes.expects(), "a held write is read again when the geometry changes");
    }

    #[test]
    fn a_lost_write_is_asked_again_a_few_times_and_then_given_up() {
        let mut writes = written(1);
        writes.acknowledge(1);
        for _ in 0..LOST_RETRIES {
            assert_eq!(writes.settle(BEFORE), Verdict::Lost);
        }
        assert_eq!(writes.settle(BEFORE), Verdict::GaveUp);
        assert!(!writes.expects());
        assert!(matches!(writes.watch(), Watch::Idle));
    }

    #[test]
    fn a_window_somebody_else_moved_is_not_a_lost_write() {
        let mut writes = written(1);
        writes.acknowledge(1);
        assert_eq!(writes.settle(BEFORE), Verdict::Lost);
        assert_eq!(writes.settle(Rect::new(5.0, 5.0, 50.0, 50.0)), Verdict::Moved);
        assert!(!writes.expects());
        // A write seen to hold forgets the passes that missed it.
        let mut writes = written(2);
        writes.acknowledge(2);
        assert_eq!(writes.settle(BEFORE), Verdict::Lost);
        assert_eq!(writes.settle(WROTE), Verdict::Held);
        for _ in 0..LOST_RETRIES {
            assert_eq!(writes.settle(BEFORE), Verdict::Lost);
        }
    }

    #[test]
    fn a_new_write_starts_again() {
        let mut writes = written(1);
        writes.acknowledge(1);
        assert_eq!(writes.settle(BEFORE), Verdict::Lost);
        writes.wrote(BEFORE, WROTE, 2);
        assert!(matches!(writes.watch(), Watch::Unanswered));
        writes.acknowledge(2);
        for _ in 0..LOST_RETRIES {
            assert_eq!(writes.settle(BEFORE), Verdict::Lost);
        }
    }

    #[test]
    fn geometry_is_told_once() {
        let mut writes = Writes::default();
        assert!(!writes.take_geometry_pending());
        writes.geometry_changed();
        assert!(writes.take_geometry_pending());
        assert!(!writes.take_geometry_pending());
    }
}
