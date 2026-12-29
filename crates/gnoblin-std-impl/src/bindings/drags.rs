//! The pointer bindings the library runs itself: move, resize, tile swap and split resize.
//!
//! The rules are `steps.rs`'s state machines, which read and write nothing; this adapter is what makes one a binding of the library's
//! own (`binding_builtin`): it reads the window the press landed on from the compositor's tree and the library's client records,
//! gives the machine each step, and writes what the machine answers back to them (the window's rectangle, the rectangle it floats at,
//! its snap, the order of its workspace, the ratio of a layout's divider). A plugin that matches its own drags writes the same answers
//! to its own objects (`drag_step`).

use std::rc::Rc;

use gnoblin_std_abi::{
    STD_DRAG_CANCEL, STD_DRAG_CLIENT_DIALOG, STD_DRAG_CLIENT_FLOATING, STD_DRAG_CLIENT_FULLSCREEN,
    STD_DRAG_CLIENT_HIDDEN, STD_DRAG_CLIENT_MAXIMISED, STD_DRAG_CLIENT_MINIMISED, STD_DRAG_CLIENT_ON_WORKSPACE,
    STD_DRAG_CLIENT_TILED, STD_DRAG_END, STD_DRAG_START, STD_DRAG_UPDATE,
};

use gnoblin_core::host::Rect;

use super::steps::{ClientView, DragAnswer, DragInput, DragRule, Sides, SizeHints, SplitView, Tile};
use super::{DragCtx, DragHandler, with_state};
use crate::builtin::Pt;
use crate::nodes;
use crate::plugin_state::Tiling;
use crate::policy::{Move, announce_move};
use crate::state::{ASKED_KEPT, NodeId, ResizeAnchor, State, Std};

/// The `STD_DRAG_CLIENT_*` flags of a client, as the library knows it.
fn flags_of(st: &State, client: NodeId) -> u32 {
    let rec = st.rec.get(&client);
    let mut flags = 0;
    let mut set = |on: bool, flag: u32| {
        if on {
            flags |= flag;
        }
    };
    set(nodes::flag(&st.g, client, "fullscreen"), STD_DRAG_CLIENT_FULLSCREEN);
    set(nodes::flag(&st.g, client, "maximised"), STD_DRAG_CLIENT_MAXIMISED);
    set(nodes::flag(&st.g, client, "tiled"), STD_DRAG_CLIENT_TILED);
    set(rec.is_some_and(|rec| rec.state.floating()), STD_DRAG_CLIENT_FLOATING);
    set(
        nodes::node_ref(&st.g, client, "parent_window").is_some(),
        STD_DRAG_CLIENT_DIALOG,
    );
    set(nodes::flag(&st.g, client, "minimised"), STD_DRAG_CLIENT_MINIMISED);
    set(!nodes::visible(&st.g, client), STD_DRAG_CLIENT_HIDDEN);
    set(
        rec.is_some_and(|rec| rec.workspace.is_some()),
        STD_DRAG_CLIENT_ON_WORKSPACE,
    );
    flags
}

/// What the library knows of a client for a step.
fn view_of(std: &Std, client: NodeId) -> ClientView {
    let st = std.st.borrow();
    let rec = st.rec.get(&client);
    ClientView {
        flags: flags_of(&st, client),
        bounds: nodes::rect_of(&st.g, client),
        inset: st.inset_of(client),
        min: rec.and_then(|rec| rec.state.min()),
        max: rec.and_then(|rec| rec.state.max()),
        hints: SizeHints::of(&nodes::numbers(&st.g, client, "size_hints")),
    }
}

/// The tiles of a workspace, in its order.
fn tiles_of(std: &Std, workspace: u64) -> Vec<Tile> {
    let st = std.st.borrow();
    let Some(ws) = st.ws.get(&workspace) else {
        return Vec::new();
    };
    ws.clients()
        .iter()
        .map(|client| Tile {
            id: *client,
            flags: flags_of(&st, *client),
            rect: nodes::rect_of(&st.g, *client),
        })
        .collect()
}

fn layout_of(std: &Std, workspace: u64) -> Option<Rc<crate::layout::LayoutObj>> {
    std.st.borrow().ws.get(&workspace).map(|ws| Rc::clone(ws.layout()))
}

/// What a drag in flight keeps from its start, which the rule is given back with every step.
struct HeldDrag {
    /// The pressed window, and the workspace it was on.
    client: NodeId,
    workspace: Option<u64>,
    /// The window's rectangle when the drag started.
    start: Rect,
    /// A resize: the sides it moves.
    sides: Sides,
    /// A split resize: the divider the layout found, and the token that names its dividers to the layout.
    split: Option<SplitView>,
}

/// One of the library's drags as a binding: a rule, and what the drag in flight kept.
pub(crate) struct RuleDrag {
    rule: DragRule,
    held: Option<HeldDrag>,
}

impl RuleDrag {
    pub(crate) fn new(rule: DragRule) -> RuleDrag {
        RuleDrag { rule, held: None }
    }

    /// Runs one step of the rule over what the library knows now.
    fn run(&self, std: &Rc<Std>, phase: u32, event: &DragCtx, tiles: &[Tile]) -> DragAnswer {
        let client = event.client.map(|client| view_of(std, client));
        let held = self.held.as_ref();
        self.rule.step(
            phase,
            &DragInput {
                event,
                client,
                start: held.map_or_else(
                    || client.map_or(Rect::new(0.0, 0.0, 0.0, 0.0), |view| view.bounds),
                    |held| held.start,
                ),
                sides: held.map_or(Sides::from_flags(0), |held| held.sides),
                split: held.and_then(|held| held.split),
                tiles,
            },
        )
    }

    /// Writes what the rule asked for.
    fn apply(&self, std: &Rc<Std>, event: &DragCtx, outcome: &DragAnswer) {
        let Some(held) = &self.held else {
            return;
        };
        let (client, workspace) = (held.client, held.workspace);
        let resizes = matches!(self.rule, DragRule::Resize { .. });
        let sides = held.sides;
        let mut tile = None;
        with_state(std, |st| {
            if outcome.forget_snap {
                st.unsnap_client(client, true, false);
            }
            if let Some(bounds) = outcome.bounds {
                let holds = resizes && (sides.moves_left() || sides.moves_top());
                let kept = st.rec.get(&client).and_then(|rec| rec.anchor).filter(|_| holds);
                // The sizes asked for so far, this one first.
                let mut asked = kept.map_or([(f64::NAN, f64::NAN); ASKED_KEPT], |anchor| anchor.asked);
                asked.rotate_right(1);
                asked[0] = (bounds.width, bounds.height);
                let (right, bottom) = (bounds.x + bounds.width, bounds.y + bounds.height);
                // The rectangle the drag asks for, its held sides where they were: a Wayland client that draws its own size (whole
                // character cells) is placed by the compositor so they stay, in the frame that draws it. A move of a modal dialog takes
                // the window it is attached to along.
                if resizes {
                    nodes::write_rect(&st.g, client, &bounds);
                } else {
                    st.place_moved(client, &bounds);
                }
                // The sides the drag does not move stay where it put them, whatever size the client draws.
                if holds && let Some(rec) = st.rec.get_mut(&client) {
                    rec.anchor = Some(ResizeAnchor {
                        right: sides.moves_left().then_some(right),
                        bottom: sides.moves_top().then_some(bottom),
                        at: (bounds.x, bounds.y),
                        ended: false,
                        asked,
                    });
                }
            }
            if let Some(floating) = outcome.floating
                && let Some(rec) = st.rec.get_mut(&client)
            {
                rec.state.left_at(floating);
            }
            // A drop tiles only at an outer edge of the layout: an edge the output under the pointer shares with another is crossed.
            // A modal dialog is not tiled: it stays with the window it is attached to.
            if let (Some(zone), Some(area)) = (outcome.snap_zone, event.work_area)
                && st.attached_parent(client).is_none()
                && st
                    .desk_output_at(event.position.x, event.position.y)
                    .is_none_or(|output| st.outer_edge(output, zone))
            {
                tile = Some((zone, area));
            }
        });
        // The window goes to its tile outside the library's borrow of its state, with the motion of a maximise when that is on.
        if let Some((zone, area)) = tile {
            let ctx = std.st.borrow().ctx;
            if let Ok(rt) = crate::runtime::runtime_for(ctx) {
                let _ = crate::policy::tile_client(&rt, client, Tiling::Zone(zone), &area, true);
            }
        }
        let Some(workspace) = workspace else {
            return;
        };
        if outcome.ratio.is_some() || outcome.reset_split {
            let token = held.split.map_or(0, |split| split.token);
            if let Some(layout) = layout_of(std, workspace) {
                if let Some(ratio) = outcome.ratio {
                    layout.set_split(token, ratio, outcome.cross_ratio.unwrap_or(f64::NAN));
                } else {
                    layout.reset_split(token);
                }
                with_state(std, |st| {
                    st.invalidate_workspace(workspace);
                });
            }
        }
    }

    /// The step a move is given: the window is kept in the work area of the output the pointer is over rather than the one the press
    /// was on, so it follows the pointer to another output. Other rules, and a pointer over no output, keep the event's area.
    fn followed(&self, std: &Std, event: &DragCtx) -> DragCtx {
        let mut event = event.clone();
        if matches!(self.rule, DragRule::Move { .. }) {
            let st = std.st.borrow();
            if let Some(area) = st
                .desk_output_at(event.position.x, event.position.y)
                .and_then(|output| st.area_of(output))
            {
                event.work_area = Some(area);
            }
        }
        event
    }

    /// A move dropped on another output: the window joins the workspace that output shows, where it now is. A modal dialog goes with the
    /// window it is attached to, which is the one that has the workspace.
    fn rehome(&self, std: &Rc<Std>, event: &DragCtx) {
        let (Some(held), DragRule::Move { .. }) = (&self.held, &self.rule) else {
            return;
        };
        let dropped = held.client;
        with_state(std, |st| {
            let client = st.attachment_root(dropped);
            let target = st
                .desk_output_at(event.position.x, event.position.y)
                .and_then(|output| st.shown_on(output));
            let from = st.rec.get(&client).and_then(|rec| rec.workspace);
            if let (Some(target), Some(from)) = (target, from)
                && target != from
            {
                st.move_client(client, Some(target), false);
            }
        });
    }

    /// Tells every plugin that holds `window_state` of a move: the signals of `policy/moves.rs`. Other drags tell nothing.
    fn tell(&self, std: &Std, what: Move, at: Pt) {
        if let (DragRule::Move { .. }, Some(held)) = (&self.rule, &self.held) {
            announce_move(std, what, held.client, at);
        }
    }

    /// The drag is over: the edges it holds are held once more, for the size the client draws for its last step, and the
    /// window's `resize_edges` is cleared (the compositor holds them for that step too).
    fn let_go_of_edges(&self, std: &Rc<Std>) {
        let Some(held) = &self.held else {
            return;
        };
        with_state(std, |st| {
            if matches!(self.rule, DragRule::Resize { .. }) {
                nodes::write_texts(&st.g, held.client, "resize_edges", &[]);
            }
            if let Some(anchor) = st.rec.get_mut(&held.client).and_then(|rec| rec.anchor.as_mut()) {
                anchor.ended = true;
            }
        });
    }
}

impl DragHandler for RuleDrag {
    fn start(&mut self, std: &Rc<Std>, event: &DragCtx) -> bool {
        let Some(client) = event.client else {
            return false;
        };
        // A modal dialog whose parent cannot be moved is not taken by a move: the parent holds it.
        if matches!(self.rule, DragRule::Move { .. }) && !std.st.borrow().attachments_hold(client) {
            return false;
        }
        let workspace = std.st.borrow().rec.get(&client).and_then(|rec| rec.workspace);
        // The layout answers outside the library's borrow of its state.
        let split = self
            .rule
            .wants_split()
            .then(|| {
                workspace.and_then(|workspace| {
                    layout_of(std, workspace)
                        .and_then(|layout| layout.find_split(client, event.position.x, event.position.y))
                })
            })
            .flatten();
        self.held = Some(HeldDrag {
            client,
            workspace,
            start: nodes::rect_of(&std.st.borrow().g, client),
            sides: Sides::from_flags(0),
            split: split.as_ref().map(SplitView::of),
        });
        with_state(std, |st| {
            if let Some(rec) = st.rec.get_mut(&client) {
                rec.anchor = None;
            }
        });
        let outcome = self.run(std, STD_DRAG_START, event, &[]);
        if !outcome.took {
            self.held = None;
            return false;
        }
        if let (Some(held), Some(sides)) = (&mut self.held, outcome.sides) {
            held.sides = sides;
            // The compositor keeps the sides the drag does not move where they are, whatever size the client draws.
            if matches!(self.rule, DragRule::Resize { .. }) {
                nodes::write_texts(&std.st.borrow().g, client, "resize_edges", &sides.names());
            }
        }
        self.apply(std, event, &outcome);
        self.tell(std, Move::Started, event.position);
        true
    }

    fn update(&mut self, std: &Rc<Std>, event: &DragCtx) {
        let event = self.followed(std, event);
        let mut outcome = self.run(std, STD_DRAG_UPDATE, &event, &[]);
        // Where a move may go is a plugin's to say (`window_state.move_limit`); asked outside the library's borrow of its state.
        if let (DragRule::Move { .. }, Some(held), Some(bounds)) = (&self.rule, &self.held, outcome.bounds) {
            let ctx = std.st.borrow().ctx;
            outcome.bounds = Some(crate::policy::limit_move_attached(ctx, held.client, "drag", bounds));
        }
        self.apply(std, &event, &outcome);
        self.tell(std, Move::Updated, event.position);
    }

    fn end(&mut self, std: &Rc<Std>, event: &DragCtx) {
        let tiles = self
            .held
            .as_ref()
            .and_then(|held| held.workspace)
            .map(|workspace| tiles_of(std, workspace))
            .unwrap_or_default();
        let event = self.followed(std, event);
        let outcome = self.run(std, STD_DRAG_END, &event, &tiles);
        self.apply(std, &event, &outcome);
        self.rehome(std, &event);
        self.let_go_of_edges(std);
        // The release trades places with the tile it was dropped on, when the dragged window is still on the workspace it started on.
        if let (Some(held), Some(over)) = (&self.held, outcome.swap)
            && let Some(workspace) = held.workspace
        {
            let client = held.client;
            with_state(std, |st| {
                if st.rec.get(&client).and_then(|rec| rec.workspace) == Some(workspace) {
                    let _ = st.swap_clients(workspace, client, over);
                }
            });
        }
        self.tell(std, Move::Ended { dropped: true }, event.position);
        self.held = None;
    }

    fn cancel(&mut self, std: &Rc<Std>, event: &DragCtx) {
        let outcome = self.run(std, STD_DRAG_CANCEL, event, &[]);
        self.apply(std, event, &outcome);
        self.let_go_of_edges(std);
        self.tell(std, Move::Ended { dropped: false }, event.position);
        self.held = None;
    }
}
