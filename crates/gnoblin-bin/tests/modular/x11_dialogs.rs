//! What the tree publishes of an X11 dialog, in a real session: the shipped binary with every bundled plugin, the session's own
//! Xwayland and X11 clients over a real connection.
//!
//! A plugin that attaches a dialog to its parent reads the node's `kind` and `parent_window`. An `xdg_toplevel` has both from its
//! protocol; an X11 window says them with `WM_TRANSIENT_FOR` and `_NET_WM_STATE_MODAL`, so the compositor has to read them.
//!
//! # Failure modes
//!
//! 1. **A transient X11 window has no parent.** It was a `dialog` with `parent_window` unset, so nothing could centre it in its
//!    parent or move the two together. Covered by `an_x11_dialog_names_its_parent`.
//! 2. **A modal X11 dialog is not modal.** `_NET_WM_STATE_MODAL` was never read, so the dialog was never `modal`. Covered by
//!    `an_x11_dialog_that_maps_modal_is_modal`.
//! 3. **A dialog that turns modal, or stops being modal, after it mapped keeps its kind.** A toolkit sets the state with a
//!    client message once the window is up. Covered by
//!    `an_x11_dialog_that_changes_its_modal_state_after_it_mapped_follows_it`.

use std::time::Duration;

use crate::client_dnd::x11_session;
use crate::support::native_plugin::Gnoblin;
use crate::support::snapshot;

use super::x11_decorations::Client;

/// How long a window must hold its kind to count as keeping it.
const QUIET: Duration = Duration::from_millis(1000);

/// The `kind` the tree publishes on the window of `app`; the default (`normal`) is not carried in a snapshot.
fn kind_of(session: &Gnoblin, app: &str) -> Option<String> {
    window(session, app).map(|node| {
        node.props
            .into_iter()
            .find(|prop| prop.key == "kind")
            .map_or_else(|| "normal".to_owned(), |prop| prop.value_text)
    })
}

/// The node of the window `app` names as its `parent_window` (zero for none), or `None` while `app` has no window.
fn parent_of(session: &Gnoblin, app: &str) -> Option<u64> {
    window(session, app).map(|node| {
        node.props
            .iter()
            .find(|prop| prop.key == "parent_window")
            .map_or(0, |prop| prop.value_node)
    })
}

/// The tree's window node of `app`.
fn window(session: &Gnoblin, app: &str) -> Option<gnoblin_proto::tree::snapshot_node::Properties> {
    snapshot(&session.ipc())
        .into_iter()
        .find(|node| node.class == "window" && node.app_id == app)
}

/// The node id of the window of `app`, once the tree holds it.
fn wait_node(session: &mut Gnoblin, app: &str) -> u64 {
    session.wait_for(&format!("the tree holds a window of {app}"), |session| {
        window(session, app).is_some()
    });
    window(session, app).expect("the window").id
}

/// Waits until `app` is `kind` and its parent is the node `parent`.
fn wait_dialog(session: &mut Gnoblin, app: &str, kind: &str, parent: u64) {
    session.wait_for(&format!("{app} is a `{kind}` of node {parent}"), |session| {
        kind_of(session, app).as_deref() == Some(kind) && parent_of(session, app) == Some(parent)
    });
}

#[test]
fn an_x11_dialog_names_its_parent() {
    let Some((_prefix, mut session, display)) = x11_session() else {
        return;
    };
    let main = Client::map(&display, "x11main", None);
    let main_node = wait_node(&mut session, "x11main");
    assert_eq!(kind_of(&session, "x11main").as_deref(), Some("normal"));
    assert_eq!(
        parent_of(&session, "x11main"),
        Some(0),
        "a window with no transient parent has none"
    );
    let _dialog = Client::map_dialog(&display, "x11dialog", &main, false);
    wait_dialog(&mut session, "x11dialog", "dialog", main_node);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn an_x11_dialog_that_maps_modal_is_modal() {
    let Some((_prefix, mut session, display)) = x11_session() else {
        return;
    };
    let main = Client::map(&display, "x11main", None);
    let main_node = wait_node(&mut session, "x11main");
    let _dialog = Client::map_dialog(&display, "x11modal", &main, true);
    wait_dialog(&mut session, "x11modal", "modal", main_node);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn an_x11_dialog_that_changes_its_modal_state_after_it_mapped_follows_it() {
    let Some((_prefix, mut session, display)) = x11_session() else {
        return;
    };
    let main = Client::map(&display, "x11main", None);
    let main_node = wait_node(&mut session, "x11main");
    let dialog = Client::map_dialog(&display, "x11late", &main, false);
    wait_dialog(&mut session, "x11late", "dialog", main_node);

    dialog.set_modal(true);
    wait_dialog(&mut session, "x11late", "modal", main_node);

    dialog.set_modal(false);
    wait_dialog(&mut session, "x11late", "dialog", main_node);

    // A window with no transient parent is never modal, whatever it sets.
    main.set_modal(true);
    std::thread::sleep(QUIET);
    assert_eq!(
        kind_of(&session, "x11main").as_deref(),
        Some("normal"),
        "a parentless window stays `normal`"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}
