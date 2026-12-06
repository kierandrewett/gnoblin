//! What the policy reads and writes of the windows as a stack: which are there, which are on the same workspace, who holds the keyboard,
//! and the moves that put a window on top of the others or under them.

use std::collections::HashSet;

use gnoblin_core::host::Rect;
use gnoblin_object::{Res, Val};

use crate::nodes;
use crate::object::record::{look, number_field, record};
use crate::runtime::Runtime;

/// Whether `client` is a window that is still there.
pub(super) fn alive(rt: &Runtime, client: u64) -> bool {
    let node = rt.node(client);
    node.is_alive() && node.class_name().is_ok_and(|class| class == "window")
}

/// The windows back to front: those under the root in tree order, then the ones the compositor made without a parent, by node number (the
/// order they were mapped in).
pub(super) fn stack(rt: &Runtime) -> Vec<u64> {
    let mut order: Vec<u64> =
        rt.g.root()
            .and_then(|root| root.children())
            .unwrap_or_default()
            .into_iter()
            .filter(|node| node.class_name().is_ok_and(|class| class == "window"))
            .map(|node| node.id().0)
            .collect();
    let seen: HashSet<u64> = order.iter().copied().collect();
    let mut orphans: Vec<u64> =
        rt.g.windows()
            .unwrap_or_default()
            .into_iter()
            .map(|window| window.id().0)
            .filter(|id| !seen.contains(id))
            .collect();
    orphans.sort_unstable();
    order.extend(orphans);
    order
}

/// The workspace `client` is on, if the library holds it on one.
fn workspace_of(rt: &Runtime, client: u64) -> Option<u64> {
    look(rt.ctx, |st| Ok(st.rec.get(&client).and_then(|rec| rec.workspace)))
        .ok()
        .flatten()
}

/// The windows on the workspace of `client` (the windows with no workspace, for one that has none), back to front.
pub(super) fn siblings(rt: &Runtime, client: u64) -> Vec<u64> {
    let own = workspace_of(rt, client);
    stack(rt)
        .into_iter()
        .filter(|other| workspace_of(rt, *other) == own)
        .collect()
}

/// Whether the workspace of `client` is the one on show. A window on no workspace is not.
pub(super) fn on_active_workspace(rt: &Runtime, client: u64) -> bool {
    workspace_of(rt, client)
        .and_then(|workspace| look(rt.ctx, |st| Ok(st.is_shown(workspace))).ok())
        .unwrap_or(false)
}

/// Gives every window the compositor made without a parent the root as its parent, in the order the tree stacks them: a parentless window
/// stacks after everything under the root, whatever the root holds.
fn adopt(rt: &Runtime, order: &[u64], skip: u64) {
    let Ok(root) = rt.g.root() else {
        return;
    };
    for id in order.iter().copied().filter(|id| *id != skip) {
        let node = rt.node(id);
        if node.parent().ok().flatten().is_none() {
            let _ = node.insert_into(&root, None);
        }
    }
}

/// Puts `client` on top of every other window, then puts back over it each window of its workspace that is kept above (unless `client`
/// is kept above itself) and each fullscreen one. A window that is on top already, last under the root, is left alone.
pub(super) fn raise(rt: &Runtime, client: u64) {
    to_top(rt, client);
    if nodes::flag(&rt.g, client, "fullscreen") {
        return;
    }
    let own = workspace_of(rt, client);
    if !kept_above(rt, client) {
        for other in stack(rt) {
            if other != client
                && kept_above(rt, other)
                && !nodes::flag(&rt.g, other, "fullscreen")
                && workspace_of(rt, other) == own
            {
                to_top(rt, other);
            }
        }
    }
    for other in stack(rt) {
        if other != client && nodes::flag(&rt.g, other, "fullscreen") && workspace_of(rt, other) == own {
            to_top(rt, other);
        }
    }
}

/// A window mapped over every other: the windows kept above go back over it, then each fullscreen window of their workspaces over them.
/// The new window's workspace may not be known yet, so every kept-above window goes; one on a hidden workspace is not seen either way.
pub(super) fn cover_new(rt: &Runtime, client: u64) {
    if kept_above(rt, client) {
        return;
    }
    let mut workspaces = Vec::new();
    for other in stack(rt) {
        if other != client && kept_above(rt, other) && !nodes::flag(&rt.g, other, "fullscreen") {
            to_top(rt, other);
            workspaces.push(workspace_of(rt, other));
        }
    }
    if workspaces.is_empty() {
        return;
    }
    for other in stack(rt) {
        if other != client && nodes::flag(&rt.g, other, "fullscreen") && workspaces.contains(&workspace_of(rt, other)) {
            to_top(rt, other);
        }
    }
}

/// Whether a plugin keeps `client` above the other windows of its workspace (`client.keep_above`).
fn kept_above(rt: &Runtime, client: u64) -> bool {
    look(rt.ctx, |st| {
        Ok(st.client_state(client).is_ok_and(|props| props.keep_above()))
    })
    .unwrap_or(false)
}

/// Makes `client` the last window under the root. A parentless window that stacks last is put there too, so it keeps its place when the
/// next parentless window maps over it and a later raise compares it with the others under one parent.
fn to_top(rt: &Runtime, client: u64) {
    let Ok(root) = rt.g.root() else {
        return;
    };
    let order = stack(rt);
    let node = rt.node(client);
    let under_root = node
        .parent()
        .ok()
        .flatten()
        .is_some_and(|parent| parent.id() == root.id());
    if order.last() == Some(&client) && under_root {
        return;
    }
    adopt(rt, &order, client);
    let _ = node.insert_into(&root, None);
}

/// Puts `client` under every other window. A window that is at the bottom already is left alone.
pub(super) fn lower(rt: &Runtime, client: u64) {
    let order = stack(rt);
    if order.first() == Some(&client) {
        return;
    }
    adopt(rt, &order, client);
    if let Ok(root) = rt.g.root() {
        let _ = rt.node(client).insert_into(&root, Some(0));
    }
}

/// The window that has the keyboard, or none.
pub(super) fn focused(rt: &Runtime) -> Option<u64> {
    let windows = stack(rt);
    nodes::focused_window(&rt.g, &windows)
}

/// Gives the keyboard to `client`, or takes it from every window. A tree with no seat has nobody to give it to.
pub(super) fn focus(rt: &Runtime, client: Option<u64>) {
    if nodes::seat(&rt.g).is_none() {
        return;
    }
    let _ = rt.set_focus(client.unwrap_or(0));
}

/// A `layout_rect` as a value.
pub(super) fn rect_val(rect: &Rect) -> Val {
    record(vec![
        Val::Double(rect.x),
        Val::Double(rect.y),
        Val::Double(rect.width),
        Val::Double(rect.height),
    ])
}

/// The rectangle a `layout_rect` value holds; a field left out is 0.
pub(super) fn rect_in(value: &Val) -> Res<Rect> {
    let fields = value.record()?;
    Ok(Rect::new(
        number_field(fields, 0, 0.0)?,
        number_field(fields, 1, 0.0)?,
        number_field(fields, 2, 0.0)?,
        number_field(fields, 3, 0.0)?,
    ))
}
