//! What a reload carries from one generation of the shell to the next, whichever language the shell is written in.
//!
//! The workspaces are the library's and a reload makes new ones, so the library hands over what the old generation knew that the compositor
//! does not: which window is on which workspace, which workspace each output shows, the rectangles a window goes back to, where the user
//! left it, where it is snapped and the room its frame had when it was last fitted. The retiring generation's record collects it
//! ([`collect`]) before its toolkit ends, and gives it ([`give`]) to the generations that are open: a reload stages the new generation and
//! runs its `init` before the old one's shutdown hooks run, so the new one is open in the library by then (`generation/`).
//!
//! - what belongs to a window (its floating bounds, its snap, its fitted frame, the rectangles `window_state` keeps) is given at once;
//! - where the windows are and what the outputs show are given by workspace id once the successor's desktop has begun (`begin_desktop`),
//!   because the workspaces they name are the ones the new shell declares. A window on the workspace of the same id stays there and is
//!   not an arrival, so a floating window keeps its place; a workspace the new shell does not declare sends its windows to the first one,
//!   where a layout places them as arrivals; each output shows what it showed, and the primary output the workspace it showed.
//!
//! A generation hands over only when it began its desktop (or holds what an earlier one handed it): a generation that was staged for a
//! reload and failed never did, so it hands the running generation nothing.

use std::rc::Rc;

use gnoblin_core::host::Rect;

use crate::client_state::Snap;
use crate::floating::Inset;
use crate::nodes;
use crate::policy::RestRect;
use crate::state::{Id, NodeId, State, Std};
use crate::ui::Ui;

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

/// What a retiring generation hands on: what it kept, and the rectangles its toolkit's policy holds.
pub(crate) struct HandOver {
    carry: Carry,
    rests: Vec<RestRect>,
}

/// What the generation `retiring` hands on, read while its toolkit `ui` still holds the policy: `None` when it never began its desktop
/// and holds nothing an earlier one handed it.
pub(crate) fn collect(retiring: &Std, ui: Option<&Ui>) -> Option<HandOver> {
    let carry = retiring.st.borrow_mut().carry_out()?;
    let rests = ui.map(|ui| ui.policy.borrow().rests()).unwrap_or_default();
    Some(HandOver { carry, rests })
}

/// Gives `handed` to `successors` (the generations still open).
pub(crate) fn give(handed: &HandOver, successors: &[Rc<Std>]) {
    for next in successors {
        let (ctx, g) = {
            let mut st = next.st.borrow_mut();
            st.take_carry(&handed.carry);
            (st.ctx, st.g.clone())
        };
        if let Some(ui) = crate::ui::find(ctx) {
            let live: Vec<RestRect> = handed
                .rests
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
