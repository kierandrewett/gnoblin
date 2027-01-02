//! Attached modal dialogs: a modal dialog and the window it blocks are one thing to move.
//!
//! A dialog goes where its parent goes (`events.rs`, `State::dialogs_follow`). The rule here is the other direction, for a dialog
//! that is modal (`kind` is `modal`: `xdg_dialog_v1.set_modal`, or an X11 window's `_NET_WM_STATE_MODAL`): the user takes hold of
//! the dialog to move it, and its parent goes by the same distance, so the pair stays as the client placed it. A modal that
//! blocks a window is not somewhere else than that window.
//!
//! One rule for every move the user makes of a window: a pointer drag (Super+drag, a client's `xdg_toplevel.move` or
//! `_NET_WM_MOVERESIZE`, a drag on a frame's titlebar) and the keyboard mode both place the window with
//! [`State::place_moved`], and both ask [`State::attachments_hold`] first and limit the move with the windows it takes along
//! (`policy::limit_move_attached`). What an application does to its own windows (a client that configures itself) and what the
//! library does (a workspace's slide, a layout, a snap) is not a move by the user and is not routed here: a modal and its parent
//! slide as the windows of one workspace.
//!
//! The windows a modal is attached to are its parent, and the parent's parent while that is a modal too. A window that cannot be
//! moved (tiled, fullscreen or maximised) holds its modal where it is: the modal is not taken away from it.

use gnoblin_core::host::Rect;

use crate::nodes;
use crate::state::{NodeId, State};

/// The states in which a window is not moved by the user, and so holds the modals attached to it.
const HOLDING: [&str; 3] = ["tiled", "fullscreen", "maximised"];

impl State {
    /// The window `client` is attached to: its parent, when `client` is a modal dialog of a window the library knows.
    pub(crate) fn attached_parent(&self, client: NodeId) -> Option<NodeId> {
        let parent = nodes::node_ref(&self.g, client, "parent_window")?;
        let modal = nodes::text(&self.g, client, "kind") == "modal";
        (modal && self.rec.contains_key(&parent) && nodes::alive(&self.g, parent)).then_some(parent)
    }

    /// The windows `client` is attached to, nearest first: its parent, then the parent's parent when that is a modal too, and so on.
    /// Empty for a window that is not an attached modal.
    pub(crate) fn attachments_of(&self, client: NodeId) -> Vec<NodeId> {
        let mut chain: Vec<NodeId> = Vec::new();
        let mut at = client;
        while let Some(parent) = self.attached_parent(at) {
            // Parents form no loop, but a window the client names must not be able to hang the library.
            if parent == client || chain.contains(&parent) {
                break;
            }
            chain.push(parent);
            at = parent;
        }
        chain
    }

    /// The window at the end of `client`'s attachments: the last of [`State::attachments_of`], or `client` itself when it is attached
    /// to nothing. It is the window that belongs to a workspace and an output, with the modals attached to it.
    pub(crate) fn attachment_root(&self, client: NodeId) -> NodeId {
        self.attachments_of(client).pop().unwrap_or(client)
    }

    /// Whether every window `client` is attached to can be moved. A window that is tiled, fullscreen or maximised holds its modals
    /// where they are, so a modal of one is not taken by a move.
    pub(crate) fn attachments_hold(&self, client: NodeId) -> bool {
        self.attachments_of(client)
            .into_iter()
            .all(|parent| !HOLDING.iter().any(|flag| nodes::flag(&self.g, parent, flag)))
    }

    /// Writes `rect` as the place the user's move puts `client`. When `client` is an attached modal, the windows it is attached to
    /// go by the same distance, with the other dialogs of each, and a window that was snapped is not any more: the pair is where the
    /// user put it. The dialogs of `client` go with it as they always do, by what its own move says.
    ///
    /// The moved window's `last_pos` is left alone: its own change, when the compositor reports it, takes its dialogs along. The
    /// windows moved here have it set to where they are now, so the change that reports it is not taken for a second move of their
    /// dialogs, which already went.
    pub(crate) fn place_moved(&mut self, client: NodeId, rect: &Rect) {
        let at = nodes::rect_of(&self.g, client);
        nodes::write_rect(&self.g, client, rect);
        let (dx, dy) = (rect.x - at.x, rect.y - at.y);
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        let mut carried = client;
        for parent in self.attachments_of(client) {
            self.unsnap_client(parent, true, false);
            for dialog in self.dialogs_of(parent) {
                if dialog != carried {
                    self.shift(dialog, dx, dy);
                }
            }
            let now = self.shift(parent, dx, dy);
            if let Some(rec) = self.rec.get_mut(&parent) {
                rec.last_pos = now;
            }
            carried = parent;
        }
    }

    /// Moves `client` by `dx` and `dy`, and the rectangle it floats at with it. Returns where it is now.
    fn shift(&mut self, client: NodeId, dx: f64, dy: f64) -> (f64, f64) {
        let own = nodes::rect_of(&self.g, client);
        let now = (own.x + dx, own.y + dy);
        nodes::write_num(&self.g, client, "x", now.0);
        nodes::write_num(&self.g, client, "y", now.1);
        if let Some(rec) = self.rec.get_mut(&client) {
            rec.state
                .map_float_rect(|rect| Rect::new(rect.x + dx, rect.y + dy, rect.width, rect.height));
        }
        now
    }
}
