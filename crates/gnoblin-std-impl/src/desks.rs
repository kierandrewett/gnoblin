//! Desks: which workspace each output shows, and the policies that decide it.
//!
//! A *desk* is what an output shows: one workspace at a time. Every output that can show a workspace (it is on and mirrors nothing)
//! has a desk; a workspace is on one desk and may span several outputs. A desk whose output went waits *parked* for one to return; with
//! no outputs at all one unparked desk keeps a workspace shown. This is `host/desks.ts`, `show.ts` and `lifecycle.ts` of the
//! TypeScript library, with the display manager's mirror and span modes as an [`Policy`] of the library.

use gnoblin_core::host::{Rect, Value};
use gnoblin_std_abi as abi;

use crate::error::{Fail, Res};
use crate::floating::{DEFAULT_CASCADE_STEP, PlaceMode};
use crate::layout::LayoutObj;
use crate::nodes;
use crate::state::{Id, NodeId, Notice, State};
use crate::workspace::{Gaps, Spec};
use crate::workspace_objects::{NOTICE_HIDDEN, NOTICE_SHOWN};
use gnoblin_object::ErrorCode;

/// The workspace shown by an output, and how its windows are handled when outputs come and go.
#[derive(Clone, Debug)]
pub(crate) struct Desk {
    pub(crate) id: u64,
    /// The output using this desk, or `None` when it has none.
    pub(crate) output: Option<NodeId>,
    /// The workspace currently shown, or `None` when empty.
    pub(crate) shown: Option<Id>,
    /// The desk waits hidden for an output to return.
    pub(crate) parked: bool,
    /// The outputs this desk's one workspace is stretched over (its own first), or `None` for a desk of one output.
    pub(crate) spans: Option<Vec<NodeId>>,
    /// The desk whose workspace covers this desk's output too: such a desk shows no workspace of its own.
    pub(crate) spanned_by: Option<u64>,
}

/// A slide between workspaces that the next layout pass starts.
#[derive(Clone, Debug)]
pub(crate) struct Slide {
    pub(crate) from: Id,
    pub(crate) to: Id,
    /// 1 when `to` comes after `from`, so the windows move left.
    pub(crate) direction: f64,
    pub(crate) duration_ms: f64,
    pub(crate) progress: f64,
}

/// How the outputs share workspaces and where workspaces come from.
#[derive(Clone, Debug)]
pub(crate) struct Policy {
    pub(crate) outputs: u32,
    pub(crate) lead: NodeId,
    pub(crate) workspaces: u32,
    pub(crate) prefix: String,
    pub(crate) gaps: Gaps,
    pub(crate) placement: PlaceMode,
    pub(crate) step: f64,
    /// The outputs the library asked the compositor to mirror, so a change of policy can ask it to stop.
    pub(crate) mirrored: Vec<NodeId>,
}

impl Default for Policy {
    fn default() -> Policy {
        Policy {
            outputs: abi::STD_OUTPUTS_SEPARATE,
            lead: 0,
            workspaces: abi::STD_WORKSPACES_MANUAL,
            prefix: "workspace-".to_owned(),
            gaps: Gaps::NONE,
            placement: PlaceMode::FreeSpace,
            step: DEFAULT_CASCADE_STEP,
            mirrored: Vec::new(),
        }
    }
}

/// An output's rectangle in the compositor's coordinates, `None` for one with no size yet.
pub(crate) fn output_rect(g: &gnoblin_core::host::Host, output: NodeId) -> Option<Rect> {
    let pick = |own: &str, screen: &str| {
        let value = nodes::number(g, output, own);
        if value != 0.0 {
            value
        } else {
            nodes::number(g, output, screen)
        }
    };
    let width = pick("width", "screen_width");
    let height = pick("height", "screen_height");
    if !(width > 0.0 && height > 0.0) {
        return None;
    }
    Some(Rect::new(pick("x", "screen_x"), pick("y", "screen_y"), width, height))
}

/// The work area of an output of rectangle `output`: less `reserved` (top, right, bottom, left: what its layer surfaces reserve)
/// and less `bars` (top, bottom: the room the plugin's own bars take), each counted once. A side that is not a finite number of at
/// least 0 takes nothing, and the area keeps at least a pixel on each axis.
pub(crate) fn work_area(output: &Rect, reserved: [f64; 4], bars: (f64, f64)) -> Rect {
    let [top, right, bottom, left] = reserved.map(|side| if side.is_finite() { side.max(0.0) } else { 0.0 });
    let (top, bottom) = (top + bars.0, bottom + bars.1);
    Rect::new(
        output.x + left,
        output.y + top,
        (output.width - left - right).max(1.0),
        (output.height - top - bottom).max(1.0),
    )
}

impl State {
    fn desk_index(&self, id: u64) -> Option<usize> {
        self.desks.iter().position(|desk| desk.id == id)
    }

    /// The desk with this id.
    pub(crate) fn desk(&self, id: u64) -> Option<&Desk> {
        self.desks.iter().find(|desk| desk.id == id)
    }

    /// The desk that decides what `desk` shows: itself, or the desk spanning over it.
    fn effective_desk(&self, desk: u64) -> u64 {
        self.desk(desk).and_then(|desk| desk.spanned_by).unwrap_or(desk)
    }

    /// The desk of `output`, if it has one.
    pub(crate) fn desk_of_output(&self, output: NodeId) -> Option<u64> {
        self.desks
            .iter()
            .find(|desk| desk.output == Some(output))
            .map(|desk| desk.id)
    }

    /// The desk that shows `workspace`.
    pub(crate) fn desk_showing(&self, workspace: Id) -> Option<u64> {
        self.desks
            .iter()
            .find(|desk| desk.shown == Some(workspace))
            .map(|desk| desk.id)
    }

    /// Whether an output (or the tree's one output-less desk) shows `workspace`. A parked desk shows nothing.
    pub(crate) fn is_shown(&self, workspace: Id) -> bool {
        self.desk_showing(workspace)
            .and_then(|id| self.desk(id))
            .is_some_and(|desk| !desk.parked)
    }

    /// The output that shows `workspace`, or `None`.
    pub(crate) fn output_showing(&self, workspace: Id) -> Option<NodeId> {
        self.desk_showing(workspace)
            .and_then(|id| self.desk(id))
            .filter(|desk| !desk.parked)
            .and_then(|desk| desk.output)
    }

    /// The outputs that have a desk, in the order the compositor made them.
    pub(crate) fn desk_outputs(&self) -> Vec<NodeId> {
        self.outputs
            .iter()
            .copied()
            .filter(|output| self.desk_of_output(*output).is_some())
            .collect()
    }

    /// The output flagged primary, or the first one.
    pub(crate) fn primary_output(&self) -> Option<NodeId> {
        let list = self.desk_outputs();
        list.iter()
            .copied()
            .find(|output| nodes::flag(&self.g, *output, "primary"))
            .or_else(|| list.first().copied())
    }

    /// The desk of the primary output; with no output, the desk a tree without one keeps.
    fn primary_desk(&self) -> Option<u64> {
        match self.primary_output() {
            Some(output) => self.desk_of_output(output),
            None => self.desks.iter().find(|desk| desk.output.is_none()).map(|desk| desk.id),
        }
    }

    /// The output the pointer is over, among those with a desk.
    fn pointer_screen(&self) -> Option<NodeId> {
        let seat = nodes::seat(&self.g)?;
        // The seat names the screen the pointer is on; its coordinates are the fallback for a tree whose seat does not.
        if let Ok(Some(screen)) = seat.get_node("screen") {
            return self.outputs.contains(&screen.id().0).then(|| screen.id().0);
        }
        let (x, y) = (seat.get_f64("pointer_x").ok()?, seat.get_f64("pointer_y").ok()?);
        self.outputs.iter().copied().find(|output| {
            output_rect(&self.g, *output)
                .is_some_and(|rect| x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height)
        })
    }

    /// The output with a desk whose rectangle holds (`x`, `y`), if any.
    pub(crate) fn desk_output_at(&self, x: f64, y: f64) -> Option<NodeId> {
        self.desk_outputs().into_iter().find(|output| {
            output_rect(&self.g, *output)
                .is_some_and(|rect| x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height)
        })
    }

    /// Whether the edge of `output` that the snap `zone` names (`STD_SNAP_LEFT`, `RIGHT` or `TOP`) is an outer edge of the layout: no
    /// other output with a desk touches it along that edge. A dragged window crosses an edge two outputs share; it tiles only at an
    /// outer one.
    pub(crate) fn outer_edge(&self, output: NodeId, zone: u32) -> bool {
        let Some(own) = output_rect(&self.g, output) else {
            return true;
        };
        let touches = |a: f64, b: f64| (a - b).abs() < 0.5;
        !self
            .desk_outputs()
            .into_iter()
            .filter(|other| *other != output)
            .filter_map(|other| output_rect(&self.g, other))
            .any(|other| {
                let beside = other.y < own.y + own.height && own.y < other.y + other.height;
                let above_below = other.x < own.x + own.width && own.x < other.x + other.width;
                match zone {
                    abi::STD_SNAP_LEFT => beside && touches(other.x + other.width, own.x),
                    abi::STD_SNAP_RIGHT => beside && touches(other.x, own.x + own.width),
                    abi::STD_SNAP_TOP => above_below && touches(other.y + other.height, own.y),
                    _ => false,
                }
            })
    }

    /// The desk a new window, a key and a plain `show` act on: the one under the pointer, else the primary one.
    pub(crate) fn current_desk(&self) -> Option<u64> {
        let under = self.pointer_screen().and_then(|output| self.desk_of_output(output));
        under
            .or_else(|| self.primary_desk())
            .map(|desk| self.effective_desk(desk))
    }

    /// A desk for a tree that has no output, so the first workspace is on show whatever the compositor has.
    pub(crate) fn ensure_desk(&mut self) {
        if self.desks.is_empty() {
            self.push_desk(None);
        }
    }

    fn push_desk(&mut self, output: Option<NodeId>) -> u64 {
        let id = crate::state::next_id();
        self.desks.push(Desk {
            id,
            output,
            shown: None,
            parked: false,
            spans: None,
            spanned_by: None,
        });
        id
    }

    /// Gives each desk that shows nothing the first workspace no desk shows.
    pub(crate) fn fill_desks(&mut self) {
        let ids: Vec<u64> = self.desks.iter().map(|desk| desk.id).collect();
        for id in ids {
            let Some(desk) = self.desk(id) else {
                continue;
            };
            if desk.shown.is_some() || desk.spanned_by.is_some() {
                continue;
            }
            let free = self
                .workspaces
                .iter()
                .copied()
                .find(|workspace| self.desk_showing(*workspace).is_none());
            if let Some(free) = free {
                self.set_shown(id, Some(free));
            }
        }
    }

    /// Makes `next` the workspace `desk` shows.
    pub(crate) fn set_shown(&mut self, desk: u64, next: Option<Id>) {
        let Some(at) = self.desk_index(desk) else {
            return;
        };
        let before = self.desks[at].shown;
        if before == next {
            return;
        }
        self.desks[at].shown = next;
        // The objects of the object protocol hear which workspace stopped being shown and which started, on which output.
        let output = self.desks[at].output.unwrap_or(0);
        for (kind, workspace) in [(NOTICE_HIDDEN, before), (NOTICE_SHOWN, next)] {
            if let Some(workspace) = workspace {
                let mut notice = Notice::new(kind, workspace, Vec::new());
                notice.output = output;
                self.notices.push(notice);
            }
        }
        if let Some(workspace) = next {
            self.invalidate_workspace(workspace);
        }
        for changed in [before, next].into_iter().flatten() {
            if self.ws.get(&changed).is_some_and(|ws| ws.attached()) {
                self.recompute(abi::STD_COLLECTION_WORKSPACES, changed);
            }
        }
    }

    /// The id of the workspace the primary output shows, which is the one the desktop shows now.
    pub(crate) fn primary_workspace_id(&self) -> Option<String> {
        let desk = self.primary_desk()?;
        let shown = self.desk(self.effective_desk(desk))?.shown?;
        self.ws.get(&shown).map(|ws| ws.id().to_owned())
    }

    /// Writes the workspaces of the list, one `id:name` item each, to the seat's `desktop_workspaces`, which workspace each output
    /// shows, one `connector:id` item each, to its `shown_workspaces`, and the id of the workspace the primary output shows to its
    /// `active_workspace`; the compositor serves the list and the active id to a client of `ext-workspace-v1`, and publishes all three
    /// as the `gnoblin.workspace` objects `gnoblinctl workspace list` shows. Each is written when it changes, and once a plugin uses
    /// the workspace classes; a seat without the properties, or none, is left alone. The internal workspace is never written: while it
    /// is the only workspace the list is empty, no output shows one and the active id is empty.
    pub(crate) fn publish_active_workspace(&mut self) {
        if !self.desktop || !self.publish_active {
            return;
        }
        let Some(seat) = nodes::seat(&self.g) else {
            return;
        };
        let listed: Vec<String> = self
            .workspaces
            .iter()
            .filter_map(|handle| self.ws.get(handle))
            .filter(|ws| !ws.internal())
            .map(|ws| {
                let name = if ws.name().is_empty() { ws.id() } else { ws.name() };
                format!("{}:{name}", ws.id())
            })
            .collect();
        if self.list_written.as_ref() != Some(&listed)
            && seat.set("desktop_workspaces", Value::Texts(listed.clone())).is_ok()
        {
            self.list_written = Some(listed);
        }
        // An output whose desk is parked, or spanned by another desk's workspace, shows no workspace of its own.
        let shown: Vec<String> = self
            .desks
            .iter()
            .filter(|desk| !desk.parked && desk.spanned_by.is_none())
            .filter_map(|desk| {
                let output = desk.output?;
                let ws = self.ws.get(&desk.shown?).filter(|ws| !ws.internal())?;
                Some(format!("{}:{}", nodes::text(&self.g, output, "connector"), ws.id()))
            })
            .collect();
        if self.shown_written.as_ref() != Some(&shown)
            && seat.set("shown_workspaces", Value::Texts(shown.clone())).is_ok()
        {
            self.shown_written = Some(shown);
        }
        let Some(shown) = self
            .primary_desk()
            .and_then(|desk| self.desk(self.effective_desk(desk))?.shown)
        else {
            return;
        };
        let id = match self.ws.get(&shown) {
            Some(ws) if !ws.internal() => ws.id().to_owned(),
            Some(_) => String::new(),
            None => return,
        };
        if self.active_written.as_deref() == Some(id.as_str()) {
            return;
        }
        if seat.set("active_workspace", id.clone()).is_ok() {
            self.active_written = Some(id);
        }
    }

    // ---- work areas -----------------------------------------------------------------------------------------------------

    /// What a layout tiles in on `output`: its rectangle less the strips its layer surfaces reserve (the compositor's `reserved`,
    /// a bar's exclusive zone) and the room the plugin's own bars take from the top and the bottom (`desks.set_insets`; the panels
    /// themselves are the plugin's UI, not this library's). Every placement, maximise, snap, refit and drag constraint reads it.
    pub(crate) fn area_of(&self, output: NodeId) -> Option<Rect> {
        let rect = output_rect(&self.g, output)?;
        let bars = self.insets.get(&output).copied().unwrap_or((0.0, 0.0));
        Some(work_area(&rect, nodes::sides(&self.g, output, "reserved"), bars))
    }

    /// The one area a spanning desk's workspace is laid out in: the bounding box of the work areas of the outputs it covers.
    fn span_area(&self, outputs: &[NodeId]) -> Option<Rect> {
        let areas: Vec<Rect> = outputs.iter().filter_map(|output| self.area_of(*output)).collect();
        if areas.is_empty() {
            return None;
        }
        let left = areas.iter().map(|a| a.x).fold(f64::INFINITY, f64::min);
        let top = areas.iter().map(|a| a.y).fold(f64::INFINITY, f64::min);
        let right = areas.iter().map(|a| a.x + a.width).fold(f64::NEG_INFINITY, f64::max);
        let bottom = areas.iter().map(|a| a.y + a.height).fold(f64::NEG_INFINITY, f64::max);
        Some(Rect::new(left, top, right - left, bottom - top))
    }

    /// The area of the output a desk shows on: `None` for a desk with no output, a parked one, or an output with no size.
    pub(crate) fn area_of_desk(&self, desk: u64) -> Option<Rect> {
        let desk = self.desk(desk)?;
        let output = desk.output?;
        if desk.parked {
            return None;
        }
        match &desk.spans {
            None => self.area_of(output),
            Some(spans) => self.span_area(spans),
        }
    }

    /// The area windows are laid out in on the primary output.
    pub(crate) fn screen_area(&self) -> Option<Rect> {
        self.primary_output().and_then(|output| self.area_of(output))
    }

    /// The work area of the output that shows `workspace` (all of a span), or the primary output's when none does.
    pub(crate) fn work_area_of_workspace(&self, workspace: Id) -> Option<Rect> {
        match self.desk_showing(workspace).and_then(|id| self.desk(id)) {
            Some(desk) if desk.output.is_some() && !desk.parked => self.area_of_desk(desk.id),
            _ => self.screen_area(),
        }
    }

    // ---- outputs come and go -------------------------------------------------------------------------------------------

    /// Whether an output can show a workspace: it is on and mirrors nothing.
    pub(crate) fn desk_capable(&self, output: NodeId) -> bool {
        let g = &self.g;
        nodes::flag_or(g, output, "enabled", true) && nodes::text(g, output, "mirror_of").is_empty()
    }

    /// Gives an output a desk, reusing one without an output or creating one. Returns whether the reused desk was parked.
    pub(crate) fn give_desk(&mut self, output: NodeId) -> bool {
        let desk = match self.desks.iter().find(|desk| desk.output.is_none()).map(|desk| desk.id) {
            Some(desk) => desk,
            None => self.push_desk(None),
        };
        let Some(at) = self.desk_index(desk) else {
            return false;
        };
        let was_parked = self.desks[at].parked;
        self.desks[at].output = Some(output);
        self.desks[at].parked = false;
        self.fill_desks();
        if let Some(workspace) = self.desks[at].shown {
            self.invalidate_workspace(workspace);
        }
        was_parked
    }

    /// Takes an output's desk away: its windows move to another output's workspace, or the desk parks.
    pub(crate) fn take_desk(&mut self, output: NodeId) {
        let Some(id) = self.desk_of_output(output) else {
            return;
        };
        let Some(at) = self.desk_index(id) else {
            return;
        };
        self.desks[at].output = None;
        let survivor = self
            .desks
            .iter()
            .find(|candidate| candidate.id != id && candidate.output.is_some())
            .map(|candidate| candidate.id);
        let shown = self.desks[at].shown;
        if let Some(survivor) = survivor {
            self.desks.retain(|desk| desk.id != id);
            let target = self
                .desk(survivor)
                .and_then(|desk| desk.shown)
                .or_else(|| self.workspaces.first().copied());
            if let (Some(shown), Some(target)) = (shown, target)
                && shown != target
            {
                let area = self.area_of_desk(survivor);
                for client in self.workspace_clients(shown) {
                    if nodes::node_ref(&self.g, client, "parent_window").is_none() {
                        self.move_client(client, Some(target), true);
                        if let Some(area) = &area {
                            self.refit_client(client, area);
                        }
                    }
                }
            }
            if let Some(workspace) = shown {
                self.invalidate_workspace(workspace);
            }
        } else {
            self.desks[at].parked = true;
            let holder = nodes::seat(&self.g).and_then(|_| nodes::focused_window(&self.g, &self.clients));
            let held_here = holder
                .is_some_and(|holder| shown.is_some() && self.rec.get(&holder).and_then(|rec| rec.workspace) == shown);
            if held_here
                && crate::policy::focus_runs(self.ctx)
                && let Some(seat) = nodes::seat(&self.g)
            {
                // No output can hold the focus any more. Only while a plugin runs the focus policy: with none, the keyboard stays
                // where it is.
                let _ = seat.set("focus", gnoblin_core::host::NodeId::NIL);
            }
        }
        for desk in &mut self.desks {
            if desk.spanned_by == Some(id) {
                desk.spanned_by = None;
            }
        }
    }

    /// An output appeared (or became one that can show a workspace).
    pub(crate) fn output_added(&mut self, output: NodeId) -> bool {
        let mut returned = false;
        if self.desk_capable(output) && self.desk_of_output(output).is_none() {
            returned = self.give_desk(output);
        }
        self.apply_policies();
        returned
    }

    /// An output that came back to a parked desk was announced: restore the windows that waited hidden by focusing one, if a seat
    /// exists, none has the keyboard and a plugin started the focus policy (with none, the keyboard stays where it is).
    pub(crate) fn focus_returned(&mut self, output: NodeId) {
        if !crate::policy::focus_runs(self.ctx) {
            return;
        }
        let Some(seat) = nodes::seat(&self.g) else {
            return;
        };
        if nodes::focused_window(&self.g, &self.clients).is_some() {
            return;
        }
        let first = self
            .desk_of_output(output)
            .and_then(|desk| self.desk(desk))
            .and_then(|desk| desk.shown)
            .and_then(|workspace| self.ws.get(&workspace))
            .and_then(|ws| {
                ws.clients()
                    .iter()
                    .copied()
                    .find(|client| nodes::alive(&self.g, *client) && !nodes::flag(&self.g, *client, "minimised"))
            });
        if let Some(first) = first {
            let _ = seat.set("focus", gnoblin_core::host::NodeId(first));
        }
    }

    /// An output is gone, or can no longer show a workspace.
    pub(crate) fn output_left(&mut self, output: NodeId) {
        self.take_desk(output);
        self.policy.mirrored.retain(|one| *one != output);
        self.apply_policies();
        self.prune_policy_workspaces();
    }

    /// An output's `enabled` or `mirror_of` changed: it gains or loses its desk.
    pub(crate) fn output_changed(&mut self, output: NodeId) {
        let capable = self.desk_capable(output);
        let has = self.desk_of_output(output).is_some();
        if capable && !has {
            self.give_desk(output);
            self.apply_policies();
        } else if !capable && has {
            self.take_desk(output);
            self.prune_policy_workspaces();
        }
    }

    // ---- showing ---------------------------------------------------------------------------------------------------------

    /// Shows a workspace on an output, swapping it with the one that output showed; the windows slide when `duration_ms` asks. Asked for no
    /// output in particular (a key, a gesture), a workspace another output already shows stays there and that output takes the keyboard
    /// instead (while a plugin runs the focus policy), as sway focuses it: nothing is swapped. The one the output under the pointer shows
    /// already takes the keyboard back from another output's window. A swap that hides the window with the keyboard, or that happens while
    /// no window has it, gives it to the shown workspace (`focus_workspace`).
    pub(crate) fn show_workspace(
        &mut self,
        workspace: Id,
        output: Option<NodeId>,
        duration_ms: f64,
        progress: f64,
    ) -> Res<()> {
        if !self.workspace(workspace)?.attached() {
            return Err(Fail::refused(
                ErrorCode::InvalidState,
                "add the workspace to the list first",
            ));
        }
        if !duration_ms.is_finite() || duration_ms < 0.0 {
            return Err(Fail::type_error(
                "duration must be a finite number of milliseconds of at least 0",
            ));
        }
        if !(0.0..=1.0).contains(&progress) {
            return Err(Fail::type_error("progress must be a number from 0 to 1"));
        }
        if let Some(output) = output
            && !nodes::alive(&self.g, output)
        {
            return Err(Fail::refused(ErrorCode::NotFound, format!("output {output} is gone")));
        }
        self.ensure_desk();
        let own = match output {
            None => self.current_desk(),
            Some(output) => self.desk_of_output(output),
        };
        let Some(desk) = own.map(|desk| self.effective_desk(desk)) else {
            return Err(Fail::refused(
                ErrorCode::Unavailable,
                "there is no output to show a workspace on",
            ));
        };
        let from = self.desk(desk).and_then(|desk| desk.shown);
        let other = self
            .desks
            .iter()
            .find(|candidate| candidate.id != desk && candidate.shown == Some(workspace))
            .map(|candidate| candidate.id);
        if output.is_none() && other.is_some() {
            self.focus_workspace(workspace, None);
            return Ok(());
        }
        // The output under the pointer shows it already: the keyboard, when it is on another output's window, comes back to it.
        if output.is_none() && from == Some(workspace) {
            let focused = nodes::focused_window(&self.g, &self.clients);
            if focused
                .and_then(|client| self.rec.get(&client))
                .and_then(|rec| rec.workspace)
                != Some(workspace)
            {
                self.focus_workspace(workspace, None);
            }
            return Ok(());
        }
        // A workspace can appear on only one desk, so swap the two desks' shown workspaces.
        self.set_shown(desk, Some(workspace));
        if let Some(other) = other {
            self.set_shown(other, from);
        }
        // The seat that asks for reduced motion gets the switch at once: nothing slides and nothing is held over.
        let duration_ms = crate::animation::engine::motion(&self.g, duration_ms);
        if let Some(from) = from
            && from != workspace
            && duration_ms > 0.0
        {
            let order = |id: Id| self.workspaces.iter().position(|one| *one == id);
            self.slides.push(Slide {
                from,
                to: workspace,
                direction: if order(workspace) > order(from) { 1.0 } else { -1.0 },
                duration_ms,
                progress,
            });
        }
        // The keyboard never stays on a window that no output shows any more (Super+N and a click on an overview card left it on the
        // hidden workspace), and the keyboard of nobody goes to the shown workspace. A window that has no workspace is never hidden by
        // one, so it keeps the keyboard, and so does anything else that holds it (a panel, the lock screen).
        let focused = nodes::focused_window(&self.g, &self.clients);
        let hidden = focused.filter(|client| {
            self.rec
                .get(client)
                .and_then(|rec| rec.workspace)
                .is_some_and(|on| !self.is_shown(on))
        });
        let nobody = nodes::seat(&self.g).is_some_and(|seat| seat.get_node("focus").ok().flatten().is_none());
        self.show_handoff = None;
        if nobody || hidden.is_some() {
            self.focus_workspace(workspace, hidden);
        }
        Ok(())
    }

    /// Gives the keyboard to the window of `workspace` that had it last, or to its topmost window when none of them has had it, among
    /// the ones that show (not minimised); to nobody when it has none. The keyboard goes to the output that shows it. `left` is the window
    /// the keyboard leaves on a workspace no output shows any more: it takes the keyboard back if it comes to the shown workspace before
    /// another window takes it (`State::show_handoff`). Only while a plugin runs the focus policy: with none, the keyboard stays where it
    /// is.
    fn focus_workspace(&mut self, workspace: Id, left: Option<NodeId>) {
        if !crate::policy::focus_runs(self.ctx) {
            return;
        }
        let Some(seat) = nodes::seat(&self.g) else {
            return;
        };
        let clients: Vec<NodeId> = self
            .ws
            .get(&workspace)
            .map(|ws| ws.clients().to_vec())
            .unwrap_or_default();
        // Back to front: the windows under the root in tree order, then those the compositor made without a parent, by node number.
        let under_root: Vec<NodeId> = self
            .g
            .root()
            .and_then(|root| root.children())
            .unwrap_or_default()
            .into_iter()
            .map(|node| node.id().0)
            .collect();
        let place = |client: &NodeId| match under_root.iter().position(|node| node == client) {
            Some(at) => (0, at, 0),
            None => (1, 0, *client),
        };
        let focused_at = |client: &NodeId| self.rec.get(client).map_or(0, |rec| rec.focused_at);
        let next = clients
            .iter()
            .copied()
            .filter(|client| nodes::alive(&self.g, *client) && !nodes::flag(&self.g, *client, "minimised"))
            .max_by_key(|client| (focused_at(client), place(client)));
        let _ = seat.set("focus", gnoblin_core::host::NodeId(next.unwrap_or(0)));
        self.show_handoff = left.map(|left| (left, next));
    }

    /// Moves the keyboard `step` windows along the workspace's windows: nothing moves past either end.
    pub(crate) fn walk(&mut self, workspace: Id, step: i64) -> Res<()> {
        let list = self.workspace(workspace)?.clients().to_vec();
        let focused = nodes::focused_window(&self.g, &self.clients);
        let Some(at) = list.iter().position(|client| Some(*client) == focused) else {
            return Ok(());
        };
        let Some(next) = i64::try_from(at)
            .ok()
            .and_then(|at| usize::try_from(at + step).ok())
            .and_then(|i| list.get(i))
        else {
            return Ok(());
        };
        if nodes::alive(&self.g, *next)
            && let Some(seat) = nodes::seat(&self.g)
        {
            let _ = seat.set("focus", gnoblin_core::host::NodeId(*next));
        }
        Ok(())
    }

    // ---- policies -------------------------------------------------------------------------------------------------------

    /// Makes the desk of `lead` show one workspace over `members` (the desks of the other members show nothing of their own and
    /// cover the same workspace), or ends the span with `None`. Asking for the span that holds changes nothing.
    pub(crate) fn span_desks(&mut self, lead: NodeId, members: Option<&[NodeId]>) {
        let Some(desk) = self.desk_of_output(lead) else {
            return;
        };
        let covered: Vec<NodeId> = members
            .unwrap_or(&[])
            .iter()
            .copied()
            .filter(|output| self.desk_of_output(*output).is_some())
            .collect();
        let next = (covered.len() > 1).then_some(covered);
        let Some(at) = self.desk_index(desk) else {
            return;
        };
        if self.desks[at].spans == next {
            return;
        }
        for other in &mut self.desks {
            if other.spanned_by == Some(desk) {
                other.spanned_by = None;
            }
        }
        self.desks[at].spans.clone_from(&next);
        for output in next.unwrap_or_default() {
            if let Some(under) = self.desk_of_output(output)
                && under != desk
                && let Some(index) = self.desk_index(under)
            {
                self.desks[index].spanned_by = Some(desk);
                self.set_shown(under, None);
            }
        }
        if let Some(workspace) = self.desks[at].shown {
            self.invalidate_workspace(workspace);
        }
        self.fill_desks();
    }

    /// Asks the compositor to make `output` a copy of the output called `connector` (an empty name ends the copy).
    fn request_mirror(&self, output: NodeId, connector: &str) {
        let target = self.g.node(gnoblin_core::host::NodeId(output));
        let _ = target.call("apply", &[Value::Text(format!("mirror_of={connector}"))]);
    }

    /// The output the other outputs copy or the span starts from: the policy's lead if it still has a desk, else the primary one.
    fn policy_lead(&self) -> Option<NodeId> {
        if self.policy.lead != 0 && self.desk_of_output(self.policy.lead).is_some() {
            return Some(self.policy.lead);
        }
        self.primary_output()
    }

    /// Brings the outputs and the desks to what the output and workspace policies say.
    pub(crate) fn apply_policies(&mut self) {
        match self.policy.outputs {
            abi::STD_OUTPUTS_DUPLICATE => {
                self.span_desks_end();
                if let Some(lead) = self.policy_lead() {
                    let connector = nodes::text(&self.g, lead, "connector");
                    for output in self.outputs.clone() {
                        if output == lead {
                            continue;
                        }
                        let copies = nodes::text(&self.g, output, "mirror_of");
                        if copies != connector && !connector.is_empty() {
                            self.request_mirror(output, &connector);
                            if !self.policy.mirrored.contains(&output) {
                                self.policy.mirrored.push(output);
                            }
                        }
                    }
                }
            }
            abi::STD_OUTPUTS_EXTEND => {
                self.release_mirrors();
                if let Some(lead) = self.policy_lead() {
                    let members = self.desk_outputs();
                    // The lead's desk spans the rest: put it first in its own span.
                    let mut ordered = vec![lead];
                    ordered.extend(members.into_iter().filter(|output| *output != lead));
                    self.span_desks(lead, Some(&ordered));
                }
            }
            _ => {
                self.release_mirrors();
                self.span_desks_end();
            }
        }
        if self.policy.workspaces == abi::STD_WORKSPACES_PER_OUTPUT {
            self.ensure_policy_workspaces();
        }
        self.fill_desks();
    }

    /// Ends every span.
    fn span_desks_end(&mut self) {
        let leads: Vec<NodeId> = self
            .desks
            .iter()
            .filter(|desk| desk.spans.is_some())
            .filter_map(|desk| desk.output)
            .collect();
        for lead in leads {
            self.span_desks(lead, None);
        }
    }

    /// Asks the compositor to stop the mirrors this library asked for.
    fn release_mirrors(&mut self) {
        for output in std::mem::take(&mut self.policy.mirrored) {
            if self.outputs.contains(&output) && !nodes::text(&self.g, output, "mirror_of").is_empty() {
                self.request_mirror(output, "");
            }
        }
    }

    /// One workspace for every output that can show one: adds the ones that are missing.
    pub(crate) fn ensure_policy_workspaces(&mut self) {
        let wanted = self
            .desks
            .iter()
            .filter(|desk| desk.output.is_some() && desk.spanned_by.is_none())
            .count();
        let mut counter = 1;
        while self.workspaces.len() < wanted {
            let id = loop {
                let candidate = format!("{}{counter}", self.policy.prefix);
                counter += 1;
                if self.workspace_with_id(&candidate).is_none() {
                    break candidate;
                }
            };
            // Never refused: the id ends in the counter.
            let Ok(spec) = Spec::new(id) else {
                break;
            };
            let spec = spec.with_gaps(self.policy.gaps);
            let layout = LayoutObj::floating(self.policy.placement, self.policy.step);
            let workspace = self.new_workspace(spec, layout, true);
            let _ = self.add_workspace(workspace);
        }
    }

    /// An output went: removes the workspaces the policy added that no output needs any more, their windows moving to a workspace
    /// that stays.
    pub(crate) fn prune_policy_workspaces(&mut self) {
        if self.policy.workspaces != abi::STD_WORKSPACES_PER_OUTPUT {
            return;
        }
        let wanted = self
            .desks
            .iter()
            .filter(|desk| desk.output.is_some() && desk.spanned_by.is_none())
            .count()
            .max(1);
        while self.workspaces.len() > wanted {
            let spare = self
                .workspaces
                .iter()
                .rev()
                .copied()
                .find(|workspace| self.ws.get(workspace).is_some_and(|ws| ws.auto()) && !self.is_shown(*workspace));
            let Some(spare) = spare else {
                break;
            };
            self.remove_workspace(spare);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::work_area;
    use gnoblin_core::host::Rect;

    fn sides(rect: &Rect) -> (f64, f64, f64, f64) {
        (rect.x, rect.y, rect.width, rect.height)
    }

    #[test]
    fn a_bar_that_reserves_the_top_moves_the_work_area_below_it() {
        let output = Rect::new(0.0, 0.0, 1024.0, 768.0);
        let area = work_area(&output, [40.0, 0.0, 0.0, 0.0], (0.0, 0.0));
        assert_eq!(sides(&area), (0.0, 40.0, 1024.0, 728.0));
    }

    #[test]
    fn every_edge_a_layer_surface_reserves_is_taken_on_an_output_away_from_the_origin() {
        let output = Rect::new(1920.0, 100.0, 1000.0, 800.0);
        let area = work_area(&output, [10.0, 20.0, 30.0, 40.0], (0.0, 0.0));
        assert_eq!(sides(&area), (1960.0, 110.0, 940.0, 760.0));
    }

    #[test]
    fn the_plugins_own_bars_and_a_layer_bar_each_count_once() {
        let output = Rect::new(0.0, 0.0, 1024.0, 768.0);
        let area = work_area(&output, [40.0, 0.0, 12.0, 0.0], (30.0, 8.0));
        assert_eq!(sides(&area), (0.0, 70.0, 1024.0, 678.0));
    }

    #[test]
    fn a_reservation_that_is_not_a_finite_number_of_at_least_0_takes_nothing_and_a_pixel_is_left() {
        let output = Rect::new(0.0, 0.0, 100.0, 100.0);
        let odd = work_area(&output, [f64::NAN, -5.0, f64::INFINITY, 0.0], (0.0, 0.0));
        assert_eq!(sides(&odd), (0.0, 0.0, 100.0, 100.0));
        let full = work_area(&output, [400.0, 0.0, 0.0, 400.0], (0.0, 0.0));
        assert_eq!((full.width, full.height), (1.0, 1.0));
    }
}
