//! What a reload carries from one generation of the shell to the next, whichever language the shell is written in.
//!
//! The workspaces are the library's and a reload makes new ones, so the library hands over what the old generation knew that the compositor
//! does not: which window is on which workspace, which workspace each output shows, the rectangles a window goes back to, where the user
//! left it, where it is snapped and the room its frame had when it was last fitted. It is the pattern of the styles (`state::retire`): a
//! reload commits the new generation before the old one retires, so the retiring generation finds its successors among the generations
//! that are open and gives each what it kept.
//!
//! - what belongs to a window (its floating bounds, its snap, its fitted frame, the rectangles `window_state` keeps) is given at once;
//! - where the windows are and what the outputs show are given by workspace id once the successor's desktop has begun (`begin_desktop`),
//!   because the workspaces they name are the ones the new shell declares. A window on the workspace of the same id stays there and is
//!   not an arrival, so a floating window keeps its place; a workspace the new shell does not declare sends its windows to the first one,
//!   where a layout places them as arrivals; each output shows what it showed, and the primary output the workspace it showed.
//!
//! A generation hands over only when it began its desktop (or holds what an earlier one handed it): a generation that was staged for a
//! reload and failed never did, so it hands the running generation nothing.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gnoblin_core::host::Rect;
use gnoblin_core_abi::GnoblinCtx;

use crate::client_state::Snap;
use crate::floating::Inset;
use crate::nodes;
use crate::policy::RestRect;
use crate::state::{Id, NodeId, State, Std};
use crate::ui::Ui;

thread_local! {
    /// The rectangles the toolkit of an ending generation held, by generation, read when its hook ran before the library's own
    /// retirement (the hooks run in the order they were registered, and either may be first).
    static STASH: RefCell<HashMap<GnoblinCtx, Vec<RestRect>>> = RefCell::new(HashMap::new());
}

/// Where the windows were and what each output showed, by workspace id.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Places {
    /// The workspaces in their order, each with its windows in theirs.
    pub(crate) workspaces: Vec<(String, Vec<NodeId>)>,
    /// The id of the workspace the primary output showed.
    pub(crate) active: Option<String>,
    /// What each output showed: the output's name and the workspace's id.
    pub(crate) outputs: Vec<(String, String)>,
}

/// What the library kept about one window beyond where it is.
#[derive(Clone, Copy, Debug, Default)]
struct Kept {
    /// The rectangle the shell said the window floats at: where the user left it.
    left_at: Option<Rect>,
    snap: Option<Snap>,
    /// The room the window's frame took when the library last fitted it.
    fitted: Option<Inset>,
}

/// Everything a generation hands to the next.
struct Carry {
    places: Places,
    windows: Vec<(NodeId, Kept)>,
}

/// The toolkit of generation `ui.ctx` is ending: when the library is still open for it, what the policy keeps is put aside for
/// [`hand_over`], which may run after this.
pub(crate) fn toolkit_ends(ui: &Ui) {
    if crate::state::find(ui.ctx).is_none() {
        return;
    }
    let rests = ui.policy.borrow().rests();
    if !rests.is_empty() {
        STASH.with(|stash| stash.borrow_mut().insert(ui.ctx, rests));
    }
}

/// The generation `retiring` ends while `successors` (the generations still open) go on: they are given what it kept.
pub(crate) fn hand_over(retiring: &Rc<Std>, successors: &[Rc<Std>]) {
    let ctx = retiring.st.borrow().ctx;
    let stashed = STASH.with(|stash| stash.borrow_mut().remove(&ctx));
    let carry = retiring.st.borrow_mut().carry_out();
    let Some(carry) = carry else {
        return;
    };
    if successors.is_empty() {
        return;
    }
    let rests = stashed.unwrap_or_else(|| {
        crate::ui::find(ctx)
            .map(|ui| ui.policy.borrow().rests())
            .unwrap_or_default()
    });
    for next in successors {
        let (ctx, g) = {
            let mut st = next.st.borrow_mut();
            st.take_carry(&carry);
            (st.ctx, st.g.clone())
        };
        if let Some(ui) = crate::ui::find(ctx) {
            let live: Vec<RestRect> = rests
                .iter()
                .filter(|(client, ..)| nodes::alive(&g, *client))
                .copied()
                .collect();
            if !live.is_empty() {
                ui.policy.borrow_mut().restore_rests(&live);
            }
        }
        crate::turn::schedule(next);
    }
}

impl State {
    /// What this generation hands to the next when it ends. `None` when it never began its desktop and holds nothing an earlier one
    /// handed it: it has nothing the successor does not, and a generation staged for a reload that failed must not give the running one
    /// its own first impressions.
    fn carry_out(&mut self) -> Option<Carry> {
        let places = if self.opened {
            self.places_now()
        } else {
            self.carried.take()?
        };
        let windows = self
            .clients
            .iter()
            .filter(|client| nodes::alive(&self.g, **client))
            .filter_map(|client| {
                let rec = self.rec.get(client)?;
                let kept = Kept {
                    left_at: rec.float_rect,
                    snap: rec.snap,
                    fitted: rec.fitted,
                };
                (kept.left_at.is_some() || kept.snap.is_some() || kept.fitted.is_some()).then_some((*client, kept))
            })
            .collect();
        Some(Carry { places, windows })
    }

    /// Where the windows are and what each output shows.
    fn places_now(&self) -> Places {
        let workspaces = self
            .workspaces
            .iter()
            .filter_map(|id| self.ws.get(id))
            .map(|ws| (ws.id.clone(), ws.clients.clone()))
            .collect();
        let outputs = self
            .desk_outputs()
            .into_iter()
            .filter_map(|output| {
                let desk = self.desk(self.desk_of_output(output)?)?;
                let desk = desk.spanned_by.and_then(|lead| self.desk(lead)).unwrap_or(desk);
                let shown = self.ws.get(&desk.shown?)?;
                Some((nodes::text(&self.g, output, "name"), shown.id.clone()))
            })
            .collect();
        Places {
            workspaces,
            active: self.primary_workspace_id(),
            outputs,
        }
    }

    /// Takes what an earlier generation handed over: what belongs to a window now, and where the windows go when the desktop has begun
    /// (now when it has).
    fn take_carry(&mut self, carry: &Carry) {
        for (client, kept) in &carry.windows {
            if !nodes::alive(&self.g, *client) {
                continue;
            }
            let Some(rec) = self.rec.get_mut(client) else {
                continue;
            };
            if kept.left_at.is_some() {
                rec.float_rect = kept.left_at;
            }
            if kept.snap.is_some() {
                rec.snap = kept.snap;
            }
            // The frame the window was fitted with is the baseline this generation's frame moves the content from.
            if kept.fitted.is_some() {
                rec.fitted = kept.fitted;
            }
        }
        if self.opened {
            self.apply_places(&carry.places);
        } else {
            self.carried = Some(carry.places.clone());
        }
    }

    /// The workspace in the list with this id.
    fn workspace_with_id(&self, id: &str) -> Option<Id> {
        self.workspaces
            .iter()
            .copied()
            .find(|workspace| self.ws.get(workspace).is_some_and(|ws| ws.id == id))
    }

    /// Gives each window back to the workspace of its id (the first one when this generation has no such workspace, where a layout
    /// places it as an arrival) and each output the workspace it showed.
    pub(crate) fn apply_places(&mut self, places: &Places) {
        for (id, members) in &places.workspaces {
            let same = self.workspace_with_id(id);
            let Some(target) = same.or_else(|| self.workspaces.first().copied()) else {
                continue;
            };
            for client in members {
                // A window that is gone, or a workspace the list lost since, is refused and the rest go on.
                let _ = self.restore_client(target, *client, same.is_none());
            }
        }
        let mut wanted: Vec<(Id, Option<NodeId>)> = Vec::new();
        for (name, id) in &places.outputs {
            let output = self
                .desk_outputs()
                .into_iter()
                .find(|output| nodes::text(&self.g, *output, "name") == *name);
            if let (Some(output), Some(workspace)) = (output, self.workspace_with_id(id)) {
                wanted.push((workspace, Some(output)));
            }
        }
        // The primary output shows the workspace that was active, unless an output of the same name already says what it shows.
        let primary = self.primary_output();
        if let Some(active) = places.active.as_deref().and_then(|id| self.workspace_with_id(id))
            && !wanted.iter().any(|(_, output)| output.is_some() && *output == primary)
        {
            wanted.push((active, primary));
        }
        for (workspace, output) in wanted {
            // A workspace the list lost, or an output that went, is refused: it keeps what it shows.
            let _ = self.show_workspace(workspace, output, 0.0, 0.0);
        }
    }
}
