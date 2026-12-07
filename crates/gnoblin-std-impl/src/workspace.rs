//! Workspaces and the membership of clients in them.
//!
//! A workspace is a place windows are laid out in. The compositor does not know it: the library makes it, keeps its clients as a
//! collection the plugin may change, and calls its layout when it changes. Removing a workspace, or a window from one, never closes
//! the window. This is `host/workspace.ts`, `workspaces.ts` and `membership.ts` of the TypeScript library.
//!
//! [`Workspace`] keeps its fields to itself. What a caller may do is an operation that keeps the workspace's rules:
//!
//! - its options are held to the rules of [`options`] ([`Spec`], [`Gaps`]) by every adapter, the std table and the object classes
//!   alike;
//! - [`Workspace::rename`], [`Workspace::set_gaps`], [`State::set_layout`] and [`Workspace::invalidate`] change what it is laid
//!   out with, and each says whether the layout computes again;
//! - membership changes (a client joins, leaves, moves or trades places) and the list's (a workspace is added or removed) are the
//!   [`State`] operations of this module, which tell the layout pass ([`pass`]) what its layout has to hear;
//! - the pass's own bookkeeping (what it last saw, whether a workspace is due a compute) is private to [`pass`], and the turn reads it
//!   through [`Workspace::at_rest`] and the `note_*` calls.

use std::rc::Rc;

use gnoblin_core::host::Rect;
use gnoblin_std_abi as abi;

use crate::builtin::ActionEnv;
use crate::error::{Fail, Res};
use crate::floating::{DEFAULT_CASCADE_STEP, PlaceMode, grow};
use crate::layout::LayoutObj;
use crate::nodes;
use crate::state::{Id, NodeId, Notice, State};
use gnoblin_object::ErrorCode;

pub(crate) mod carry;
mod options;
mod pass;

pub(crate) use options::{Gaps, Spec};
pub(crate) use pass::News;

/// The id of the internal workspace (see [`State::ensure_default_workspace`]). The parentheses make it an id no `config.kdl` block
/// can name (a declared id is letters, digits, dots, underscores and dashes), so a declared `desktop` is an ordinary workspace.
pub(crate) const INTERNAL_ID: &str = "(desktop)";

/// A workspace.
pub(crate) struct Workspace {
    id: String,
    name: String,
    layout: Rc<LayoutObj>,
    gaps: Gaps,
    /// The workspace is in the added list.
    attached: bool,
    /// The clients on the workspace, in order.
    clients: Vec<NodeId>,
    /// The collection of `clients`.
    coll: Id,
    /// The library added this workspace for an output (the per-output policy), so it removes it when the output goes.
    auto: bool,
    /// The library made the workspace itself as the place windows go while no plugin declares one: mechanism only. It is never
    /// published (no `ext-workspace-v1` client, seat property or `gnoblinctl` names it), and the first workspace that is added
    /// replaces it.
    internal: bool,
    /// What the layout pass knows of the workspace.
    pass: pass::Pass,
}

/// What the workspaces had when a transition began staging: each one's layout, gaps and name.
pub(crate) struct WorkspaceSnapshot(Vec<(Id, KeptWorkspace)>);

/// What a transition puts back of one workspace.
struct KeptWorkspace {
    layout: Rc<LayoutObj>,
    gaps: Gaps,
    name: String,
}

impl Workspace {
    /// A workspace made from `spec`, laid out by `layout`, whose clients are the collection `coll`; `auto` says the library made it for
    /// an output. It is in no list and is computed the first time it is shown.
    fn new(spec: Spec, layout: Rc<LayoutObj>, coll: Id, auto: bool) -> Workspace {
        let Spec { id, name, gaps } = spec;
        Workspace {
            name: if name.is_empty() { id.clone() } else { name },
            id,
            layout,
            gaps,
            attached: false,
            clients: Vec::new(),
            coll,
            auto,
            internal: false,
            pass: pass::Pass::new(gaps),
        }
    }

    /// The id the plugin gave the workspace.
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    /// The workspace's name.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The layout that lays the workspace out.
    pub(crate) fn layout(&self) -> &Rc<LayoutObj> {
        &self.layout
    }

    /// The workspace's gaps.
    pub(crate) fn gaps(&self) -> Gaps {
        self.gaps
    }

    /// Whether the workspace is in the added list.
    pub(crate) fn attached(&self) -> bool {
        self.attached
    }

    /// The clients on the workspace, in order.
    pub(crate) fn clients(&self) -> &[NodeId] {
        &self.clients
    }

    /// The collection of the workspace's clients.
    pub(crate) fn collection(&self) -> Id {
        self.coll
    }

    /// Whether the library made the workspace for an output (the per-output policy).
    pub(crate) fn auto(&self) -> bool {
        self.auto
    }

    /// Whether the library made the workspace as the place windows go while no plugin declares one (never published).
    pub(crate) fn internal(&self) -> bool {
        self.internal
    }

    /// Gives the workspace another name. Nothing is laid out again: the name is not the layout's.
    pub(crate) fn rename(&mut self, name: String) {
        self.name = name;
    }

    /// Gives the workspace other gaps, which its layout lays the windows out with again.
    pub(crate) fn set_gaps(&mut self, gaps: Gaps) {
        self.gaps = gaps;
        self.invalidate();
    }

    /// Gives the workspace `layout`, which lays it out again, and hands back the layout it had.
    fn replace_layout(&mut self, layout: Rc<LayoutObj>) -> Rc<LayoutObj> {
        self.layout_replaced();
        std::mem::replace(&mut self.layout, layout)
    }

    /// What a transition puts back of the workspace.
    fn kept(&self) -> KeptWorkspace {
        KeptWorkspace {
            layout: Rc::clone(&self.layout),
            gaps: self.gaps,
            name: self.name.clone(),
        }
    }

    /// Puts back what [`Workspace::kept`] kept, and hands back the layout it gave up when it had another. A workspace whose layout or
    /// gaps change is laid out again; one whose name changes is not.
    fn restore(&mut self, kept: KeptWorkspace) -> Option<Rc<LayoutObj>> {
        let given = (!Rc::ptr_eq(&self.layout, &kept.layout)).then(|| self.replace_layout(kept.layout));
        if self.gaps != kept.gaps {
            self.set_gaps(kept.gaps);
        }
        self.name = kept.name;
        given
    }
}

impl State {
    /// The layout, the gaps and the name of every workspace, for a transition that may have to put them back.
    pub(crate) fn snapshot_workspaces(&self) -> WorkspaceSnapshot {
        WorkspaceSnapshot(self.ws.iter().map(|(id, ws)| (*id, ws.kept())).collect())
    }

    /// Puts back what [`State::snapshot_workspaces`] kept, for the workspaces that are still there: a layout a callback gave goes to
    /// the graveyard, and a workspace whose layout or gaps changed is laid out again. A workspace made or removed since is not
    /// touched.
    pub(crate) fn restore_workspaces(&mut self, snapshot: WorkspaceSnapshot) {
        for (id, kept) in snapshot.0 {
            let Some(ws) = self.ws.get_mut(&id) else { continue };
            if let Some(given) = ws.restore(kept) {
                self.graveyard.push(given);
            }
        }
    }

    /// What an action of a built-in layout needs to know about `workspace`: its clients, the one with the keyboard and that one's size
    /// with its shadow and border. The table's `workspace_layout_act` and the object classes gather it alike.
    pub(crate) fn action_env(&self, workspace: Id) -> Res<ActionEnv> {
        let clients = self.workspace(workspace)?.clients().to_vec();
        let focused = clients
            .iter()
            .copied()
            .find(|client| nodes::flag(&self.g, *client, "focused"));
        let focused_size = focused.and_then(|client| {
            let own = nodes::rect_of(&self.g, client);
            if !(own.width > 0.0 && own.height > 0.0) {
                return None;
            }
            let outer = grow(&Rect::new(0.0, 0.0, own.width, own.height), &self.inset_of(client));
            Some((outer.width, outer.height))
        });
        Ok(ActionEnv {
            clients,
            focused,
            focused_size,
        })
    }

    /// A floating layout with the default options.
    pub(crate) fn default_layout() -> Rc<LayoutObj> {
        LayoutObj::floating(PlaceMode::FreeSpace, DEFAULT_CASCADE_STEP)
    }

    /// Makes a workspace that is not in the added list yet. `auto` says the library made it for an output (the per-output policy).
    pub(crate) fn new_workspace(&mut self, spec: Spec, layout: Rc<LayoutObj>, auto: bool) -> Id {
        let handle = crate::state::next_id();
        let coll = self.new_root(
            abi::STD_COLLECTION_CLIENTS,
            crate::collection::Source::WorkspaceClients(handle),
        );
        self.ws.insert(handle, Workspace::new(spec, layout, coll, auto));
        handle
    }

    /// Gives the workspace `layout`. The layout it had goes to the graveyard, dropped at the next turn outside every borrow (dropping a
    /// foreign one runs the plugin's `drop_user`), and the workspace is laid out again by the new one.
    pub(crate) fn set_layout(&mut self, workspace: Id, layout: Rc<LayoutObj>) -> Res<()> {
        let old = self.workspace_mut(workspace)?.replace_layout(layout);
        self.graveyard.push(old);
        Ok(())
    }

    /// The workspace's layout lays it out again the next time it is shown (it was just shown, or the area it is shown on changed). A
    /// workspace that is gone is not.
    pub(crate) fn invalidate_workspace(&mut self, workspace: Id) {
        if let Some(ws) = self.ws.get_mut(&workspace) {
            ws.invalidate();
        }
    }

    /// The workspace in the added list with the id `id`.
    pub(crate) fn workspace_with_id(&self, id: &str) -> Option<Id> {
        self.workspaces
            .iter()
            .copied()
            .find(|workspace| self.ws.get(workspace).is_some_and(|ws| ws.id == id))
    }

    /// Where the workspace is in the added list, if it is in it.
    pub(crate) fn workspace_index(&self, workspace: Id) -> Option<usize> {
        self.workspaces.iter().position(|one| *one == workspace)
    }

    /// The clients on the workspace, in order: none for a workspace that is gone.
    pub(crate) fn workspace_clients(&self, workspace: Id) -> Vec<NodeId> {
        self.ws.get(&workspace).map(|ws| ws.clients.clone()).unwrap_or_default()
    }

    /// The layout of the workspace, for a caller that calls it outside the library's borrow.
    pub(crate) fn workspace_layout(&self, workspace: Id) -> Res<Rc<LayoutObj>> {
        self.workspace(workspace).map(|ws| Rc::clone(&ws.layout))
    }

    pub(crate) fn workspace(&self, id: Id) -> Res<&Workspace> {
        self.ws
            .get(&id)
            .ok_or_else(|| Fail::stale(format!("workspace {id} does not exist")))
    }

    pub(crate) fn workspace_mut(&mut self, id: Id) -> Res<&mut Workspace> {
        self.ws
            .get_mut(&id)
            .ok_or_else(|| Fail::stale(format!("workspace {id} does not exist")))
    }

    /// Puts `client`, which is on no workspace, on `workspace`.
    fn link(&mut self, workspace: Id, client: NodeId, arrived: bool) {
        let Some(ws) = self.ws.get_mut(&workspace) else {
            return;
        };
        ws.joined(client, arrived);
        let coll = ws.coll;
        if let Some(rec) = self.rec.get_mut(&client) {
            rec.workspace = Some(workspace);
            if arrived {
                rec.offered = true;
            }
        }
        self.notify_one(abi::STD_EVENT_ADDED, client, coll);
        self.recompute(abi::STD_COLLECTION_CLIENTS, client);
    }

    /// Takes `client` out of `workspace`.
    fn unlink(&mut self, workspace: Id, client: NodeId) {
        if !self.ws.contains_key(&workspace) {
            return;
        }
        if let Some(rec) = self.rec.get_mut(&client) {
            rec.workspace = None;
        }
        self.drop_member(workspace, client);
        self.recompute(abi::STD_COLLECTION_CLIENTS, client);
    }

    /// Takes `client` out of the members of `workspace`, whose layout hears that it left unless it never heard that it arrived, and
    /// queues the notice of the workspace's clients: their listeners hear it before the selections do, as the TypeScript library
    /// queues it. The client's record is not touched (a window that closed is forgotten by its caller). Where it was in the order.
    pub(crate) fn drop_member(&mut self, workspace: Id, client: NodeId) -> Option<usize> {
        let seen = self.rec.get(&client).is_some_and(|rec| rec.offered || rec.preexisting);
        let ws = self.ws.get_mut(&workspace)?;
        let at = ws.left(client);
        ws.forget_arrival(client, seen);
        let coll = ws.coll;
        self.notices
            .push(Notice::new(abi::STD_EVENT_REMOVED, client, vec![coll]));
        at
    }

    /// Moves `client` to `target` (or out of every workspace when it is `None`). `arrived` says a layout may place it.
    pub(crate) fn move_client(&mut self, client: NodeId, target: Option<Id>, arrived: bool) {
        let from = self.rec.get(&client).and_then(|rec| rec.workspace);
        if from == target {
            return;
        }
        if let Some(from) = from {
            self.unlink(from, client);
        }
        if let Some(target) = target {
            self.link(target, client, arrived);
        }
        // A window a slide was carrying off its output with the workspace it left (a sticky window that goes with the one shown now)
        // stays where it rested.
        if let Some(rest) = self.slide_rest.remove(&client) {
            nodes::write_num(&self.g, client, "x", rest);
        }
        // A dialog stays with its parent: it goes wherever the parent goes.
        for dialog in self.dialogs_of(client) {
            self.move_client(dialog, target, false);
        }
    }

    /// The live clients that are dialogs of `parent`.
    pub(crate) fn dialogs_of(&self, parent: NodeId) -> Vec<NodeId> {
        self.clients
            .iter()
            .copied()
            .filter(|client| {
                *client != parent
                    && nodes::alive(&self.g, *client)
                    && nodes::node_ref(&self.g, *client, "parent_window") == Some(parent)
            })
            .collect()
    }

    /// Puts a dialog where its parent is, and centres it in the parent the first time. Returns whether it did: a dialog whose parent
    /// is on no workspace is placed as any other window.
    pub(crate) fn place_dialog(&mut self, client: NodeId) -> bool {
        let Some(parent) = nodes::node_ref(&self.g, client, "parent_window") else {
            return false;
        };
        let Some(workspace) = self.rec.get(&parent).and_then(|rec| rec.workspace) else {
            return false;
        };
        if self.rec.get(&client).and_then(|rec| rec.workspace) != Some(workspace) {
            self.move_client(client, Some(workspace), false);
        }
        let centred = self.rec.get(&client).is_some_and(|rec| rec.centred);
        if !centred {
            if let Some(rec) = self.rec.get_mut(&client) {
                rec.centred = true;
            }
            let (own, around) = (nodes::rect_of(&self.g, client), nodes::rect_of(&self.g, parent));
            nodes::write_num(
                &self.g,
                client,
                "x",
                around.x + ((around.width - own.width) / 2.0).floor(),
            );
            nodes::write_num(
                &self.g,
                client,
                "y",
                around.y + ((around.height - own.height) / 2.0).floor(),
            );
        }
        true
    }

    /// The workspace a window that has none joins: the one the output under the pointer shows, else the first that is shown, else the
    /// first.
    pub(crate) fn new_window_workspace(&self) -> Option<Id> {
        self.current_desk()
            .and_then(|desk| self.desks.iter().find(|candidate| candidate.id == desk))
            .and_then(|desk| desk.shown)
            .or_else(|| self.initial_workspace())
    }

    /// The active workspace, or the first when none is.
    fn initial_workspace(&self) -> Option<Id> {
        self.workspaces
            .iter()
            .copied()
            .find(|workspace| self.is_shown(*workspace))
            .or_else(|| self.workspaces.first().copied())
    }

    /// Gives each window that has no workspace the one the initial-workspace rule names.
    pub(crate) fn adopt_orphans(&mut self) {
        if !self.opened {
            return;
        }
        for client in self.clients.clone() {
            if self.rec.get(&client).is_none_or(|rec| rec.workspace.is_some()) {
                continue;
            }
            if self.place_dialog(client) {
                continue;
            }
            let Some(target) = self.new_window_workspace() else {
                return;
            };
            let arrived = self.rec.get(&client).is_some_and(|rec| !rec.preexisting);
            self.move_client(client, Some(target), arrived);
        }
    }

    /// A plugin that declared no workspace gets one floating workspace, so there is always somewhere for a window to go. It is
    /// internal: its id is [`INTERNAL_ID`], it is never published, and the first workspace added replaces it.
    pub(crate) fn ensure_default_workspace(&mut self) -> Res<()> {
        if !self.workspaces.is_empty() {
            return Ok(());
        }
        let spec = Spec::new(INTERNAL_ID.to_owned())?;
        let workspace = self.new_workspace(spec, Self::default_layout(), false);
        self.workspace_mut(workspace)?.internal = true;
        self.add_workspace(workspace)
    }

    /// The desktop begins: a plugin that declared no workspace gets its internal workspace, the windows that wait for a workspace join
    /// one, and what a reload handed over (`carry`) is given back. It happens once, when the engine of a script plugin says its entry has
    /// loaded (the table's `begin_desktop`) or at the first turn, whichever comes first; a library that is not a desktop does nothing.
    /// A failure to make the default workspace is returned after the windows were given what workspaces there are.
    pub(crate) fn begin_desktop(&mut self) -> Res<()> {
        if !self.desktop || self.opened {
            return Ok(());
        }
        self.opened = true;
        let made = self.ensure_default_workspace();
        self.adopt_orphans();
        if let Some(places) = self.carried.take() {
            self.apply_places(&places);
        }
        made
    }

    /// Adds a workspace to the list and gives it the windows that wait for one. The first one added that is not internal replaces the
    /// internal workspace: its windows move to it, and it is shown where the internal one was.
    pub(crate) fn add_workspace(&mut self, workspace: Id) -> Res<()> {
        let id = self.workspace(workspace)?.id.clone();
        let internal = self.workspace(workspace)?.internal;
        if self.workspace(workspace)?.attached {
            return Ok(());
        }
        if self
            .workspace_with_id(&id)
            .is_some_and(|known| self.ws.get(&known).is_some_and(|ws| !ws.internal))
        {
            return Err(Fail::busy(format!("there is already a workspace with id \"{id}\""))
                .with_code(ErrorCode::AlreadyExists));
        }
        let ws = self.workspace_mut(workspace)?;
        ws.attached = true;
        ws.invalidate();
        self.workspaces.push(workspace);
        let root = self.roots[(abi::STD_COLLECTION_WORKSPACES - 1) as usize];
        self.notify_one(abi::STD_EVENT_ADDED, workspace, root);
        self.recompute(abi::STD_COLLECTION_WORKSPACES, workspace);
        // Before the desks are filled, so the new workspace takes the internal one's place (its output and its windows) rather
        // than an output of its own.
        if !internal {
            let replaced: Vec<Id> = self
                .workspaces
                .iter()
                .copied()
                .filter(|one| self.ws.get(one).is_some_and(|ws| ws.internal))
                .collect();
            for one in replaced {
                self.remove_workspace(one);
            }
        }
        self.ensure_desk();
        self.fill_desks();
        self.adopt_orphans();
        Ok(())
    }

    /// Takes the workspace out of the list. Its windows move to the neighbour before it (the one after it, for the first), and that
    /// neighbour is shown where the removed one was; none is closed.
    pub(crate) fn remove_workspace(&mut self, workspace: Id) {
        let Some(ws) = self.ws.get_mut(&workspace) else {
            return;
        };
        if !ws.attached {
            return;
        }
        ws.attached = false;
        let at = self.workspaces.iter().position(|one| *one == workspace).unwrap_or(0);
        let neighbour = at
            .checked_sub(1)
            .and_then(|before| self.workspaces.get(before))
            .or_else(|| self.workspaces.get(at + 1))
            .copied();
        self.workspaces.retain(|one| *one != workspace);
        let root = self.roots[(abi::STD_COLLECTION_WORKSPACES - 1) as usize];
        self.notify_one(abi::STD_EVENT_REMOVED, workspace, root);
        self.recompute(abi::STD_COLLECTION_WORKSPACES, workspace);
        for desk in 0..self.desks.len() {
            if self.desks[desk].shown != Some(workspace) {
                continue;
            }
            self.desks[desk].shown = None;
            // The neighbour takes its place, unless another output shows it already: then the first workspace no output shows.
            let free = match neighbour {
                Some(next) if self.desk_showing(next).is_none() => Some(next),
                _ => self
                    .workspaces
                    .iter()
                    .copied()
                    .find(|candidate| self.desk_showing(*candidate).is_none()),
            };
            let id = self.desks[desk].id;
            self.set_shown(id, free);
        }
        for client in self.workspace_clients(workspace) {
            self.move_client(client, neighbour, true);
        }
    }

    /// Takes the workspace out of the list unless it is the last one: a plugin with nowhere to put a window is unusable. Whether it was
    /// taken: a workspace that is not in the list is not.
    pub(crate) fn remove_workspace_checked(&mut self, workspace: Id) -> Res<bool> {
        let attached = self.workspace(workspace)?.attached;
        if !attached || self.workspaces.len() < 2 {
            return Ok(false);
        }
        self.remove_workspace(workspace);
        Ok(true)
    }

    /// Takes every workspace out of the list, closing no window. The last one goes too, which a plugin that clears the list is about to
    /// fill again.
    pub(crate) fn clear_workspaces(&mut self) {
        for workspace in self.workspaces.clone() {
            self.remove_workspace(workspace);
        }
    }

    /// `client.moveToWorkspace(workspace)`: 1 when it moved, 0 when it is refused. A workspace another output shows takes the window to
    /// that output, at the place it had on its own (then fitted into the work area there); one no output shows hides it.
    pub(crate) fn move_client_to(&mut self, client: NodeId, workspace: Id) -> Res<bool> {
        let attached = self.workspace(workspace)?.attached;
        let from = self.rec.get(&client).and_then(|rec| rec.workspace);
        if !self.rec.contains_key(&client)
            || !nodes::alive(&self.g, client)
            || !attached
            || nodes::flag(&self.g, client, "fullscreen")
            || nodes::node_ref(&self.g, client, "parent_window").is_some()
            || from == Some(workspace)
        {
            return Ok(false);
        }
        let was_focused = nodes::focused_window(&self.g, &self.clients) == Some(client);
        let was_on = from.and_then(|from| self.output_showing(from));
        self.move_client(client, Some(workspace), true);
        let now_on = self.output_showing(workspace);
        // The window left the output it was shown on (for another, or for none), so the focus passes to a window that stays. A window
        // that no output showed passes nothing: the windows it leaves are hidden.
        if was_focused && was_on.is_some() && now_on != was_on {
            self.pass_focus_from(from, client);
        }
        self.take_back_focus(client, workspace);
        if let (Some(was), Some(now)) = (was_on, now_on)
            && was != now
            && let (Some(old), Some(new)) = (
                crate::desks::output_rect(&self.g, was),
                crate::desks::output_rect(&self.g, now),
            )
        {
            self.shift_client(client, new.x - old.x, new.y - old.y);
        }
        if let Some(area) = self.work_area_of_workspace(workspace) {
            self.refit_client(client, &area);
        }
        Ok(true)
    }

    /// `client` came to `workspace`. When it is the window the last `show_workspace` took the keyboard from (`State::show_handoff`), the
    /// workspace shows, and the keyboard is still where that show put it, the window takes it back: a sticky window that another plugin
    /// moves to the workspace an output shows now, or the window a "move and follow" key moves, keeps the keyboard. Only while a plugin
    /// runs the focus policy.
    fn take_back_focus(&mut self, client: NodeId, workspace: Id) {
        let Some((left, given)) = self.show_handoff else {
            return;
        };
        if left != client {
            return;
        }
        self.show_handoff = None;
        let Some(seat) = nodes::seat(&self.g) else {
            return;
        };
        let holder = seat.get_node("focus").ok().flatten().map(|node| node.id().0);
        if self.is_shown(workspace)
            && (holder == given || holder == Some(client))
            && crate::policy::focus_runs(self.ctx)
        {
            let _ = seat.set("focus", gnoblin_core::host::NodeId(client));
        }
    }

    /// Moves `client`, and the rectangles it returns to (the one it floats at, the one it floated at before it snapped), by (`dx`,
    /// `dy`): the same place on another output.
    pub(crate) fn shift_client(&mut self, client: NodeId, dx: f64, dy: f64) {
        let shifted = |rect: &Rect| Rect::new(rect.x + dx, rect.y + dy, rect.width, rect.height);
        let own = nodes::rect_of(&self.g, client);
        nodes::write_rect(&self.g, client, &shifted(&own));
        if let Some(rec) = self.rec.get_mut(&client) {
            rec.state.follow(shifted);
        }
    }

    /// A reload gives `client` back to `workspace`: it moves, with its dialogs, but is not refitted. `arrived` says a layout may place
    /// it. 1 when it moved, 0 when it is refused.
    pub(crate) fn restore_client(&mut self, workspace: Id, client: NodeId, arrived: bool) -> Res<bool> {
        let attached = self.workspace(workspace)?.attached;
        let from = self.rec.get(&client).and_then(|rec| rec.workspace);
        if !attached || !self.rec.contains_key(&client) || !nodes::alive(&self.g, client) {
            return Ok(false);
        }
        if from == Some(workspace) {
            // The window joined this workspace before the reload was restored (the entry's end gave the windows that waited one): a
            // workspace that was dropped from the config still offers it to the layout as an arrival.
            let offered = self.rec.get(&client).is_some_and(|rec| rec.offered);
            if arrived && !offered {
                if let Some(ws) = self.ws.get_mut(&workspace) {
                    ws.offered(client);
                }
                if let Some(rec) = self.rec.get_mut(&client) {
                    rec.offered = true;
                }
                return Ok(true);
            }
            return Ok(false);
        }
        self.move_client(client, Some(workspace), arrived);
        Ok(true)
    }

    /// `workspace.clients.add(client)`: the client leaves its workspace and joins this one.
    pub(crate) fn transfer_client(&mut self, workspace: Id, client: NodeId) -> Res<()> {
        if !self.workspace(workspace)?.attached {
            return Err(Fail::refused(
                ErrorCode::InvalidState,
                "add the workspace to the list first",
            ));
        }
        if !self.rec.contains_key(&client) || !nodes::alive(&self.g, client) {
            return Err(Fail::no_such("the client is gone or is not a client of the compositor"));
        }
        self.move_client(client, Some(workspace), true);
        Ok(())
    }

    /// `workspace.clients.remove(client)`: the client has no workspace until it is given one. 1 when it was there.
    pub(crate) fn detach_client(&mut self, workspace: Id, client: NodeId) -> bool {
        if self.rec.get(&client).and_then(|rec| rec.workspace) == Some(workspace) {
            self.move_client(client, None, false);
            true
        } else {
            false
        }
    }

    /// Removes every client from a workspace without closing the windows.
    pub(crate) fn clear_clients(&mut self, workspace: Id) {
        for client in self.workspace_clients(workspace) {
            self.detach_client(workspace, client);
        }
    }

    /// Trades the places of two clients in a workspace's order; its layout hears of it.
    pub(crate) fn swap_clients(&mut self, workspace: Id, a: NodeId, b: NodeId) -> Res<()> {
        let ws = self.workspace_mut(workspace)?;
        let (Some(first), Some(second)) = (
            ws.clients.iter().position(|one| *one == a),
            ws.clients.iter().position(|one| *one == b),
        ) else {
            return Err(Fail::err("both members must be in the collection").with_code(ErrorCode::InvalidArgument));
        };
        if first == second {
            return Ok(());
        }
        ws.traded(first, second, a, b);
        Ok(())
    }

    /// Hands the keyboard to the first window still showing on `workspace`, or to nobody. A tree with no seat has none. Only while a
    /// plugin runs the focus policy: with none, the keyboard stays where it is.
    pub(crate) fn pass_focus_from(&mut self, workspace: Option<Id>, leaving: NodeId) {
        if !crate::policy::focus_runs(self.ctx) {
            return;
        }
        let Some(seat) = nodes::seat(&self.g) else {
            return;
        };
        let next = workspace.and_then(|workspace| self.ws.get(&workspace)).and_then(|ws| {
            ws.clients
                .iter()
                .copied()
                .find(|one| *one != leaving && nodes::alive(&self.g, *one) && !nodes::flag(&self.g, *one, "minimised"))
        });
        match next {
            Some(next) => {
                let _ = seat.set("focus", gnoblin_core::host::NodeId(next));
            }
            None => {
                let _ = seat.set("focus", gnoblin_core::host::NodeId::NIL);
            }
        }
    }

    /// A window closed: hands the keyboard to the neighbour of a focused window, as every layout does. The window after it in the
    /// workspace, else the one before; a dialog hands it back to its parent. Nothing moves while the workspace is not shown, a
    /// minimised window is skipped, and a window the compositor has already focused is left alone. Only while a plugin runs the
    /// focus policy: with none, the keyboard stays with nobody.
    pub(crate) fn hand_off_focus(&mut self, workspace: Id, index: usize, parent: Option<NodeId>) {
        if !crate::policy::focus_runs(self.ctx) {
            return;
        }
        let Some(seat) = nodes::seat(&self.g) else {
            return;
        };
        if !self.is_shown(workspace) || nodes::focused_window(&self.g, &self.clients).is_some() {
            return;
        }
        let Some(ws) = self.ws.get(&workspace) else {
            return;
        };
        let usable = |client: Option<NodeId>| {
            client.filter(|c| nodes::alive(&self.g, *c) && !nodes::flag(&self.g, *c, "minimised"))
        };
        let next = [
            parent,
            ws.clients.get(index).copied(),
            index.checked_sub(1).and_then(|i| ws.clients.get(i).copied()),
        ]
        .into_iter()
        .find_map(usable);
        if let Some(next) = next {
            let _ = seat.set("focus", gnoblin_core::host::NodeId(next));
        }
    }
}
