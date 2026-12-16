//! What the runtime hears from the compositor: the `tree` class's `event` signal. A request a client made of a window goes to the policy's
//! router (a `workspace` request moves the window), a key on the keyboard mode's node goes to the mode, and a pointer edge on a window goes
//! to the focus policy.

use std::rc::Rc;

use gnoblin_core::host::{PluginValue, SignalEvent};
use gnoblin_object::Res;

use super::{Runtime, core_fail, find};
use crate::object::record::edit;

/// An event of the `tree` class's `event` signal, as the compositor sent it.
pub(crate) struct TreeSignal {
    pub(crate) node: u64,
    pub(crate) kind: String,
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) button: u64,
    pub(crate) key: String,
    pub(crate) text: String,
    pub(crate) request: String,
    pub(crate) pressed: bool,
    /// The side or corner a `resize` request names, empty for none.
    pub(crate) edge: String,
}

impl TreeSignal {
    /// Reads the fields of the signal in the schema's order: frame, seq, node, kind, x, y, button, key, text, dx, dy, request, pressed,
    /// edge.
    pub(crate) fn read(event: &SignalEvent<'_>) -> Option<TreeSignal> {
        if event.len() < 13 {
            return None;
        }
        let text = |index: usize| match event.value(index) {
            Some(PluginValue::Text(text)) => text.to_owned(),
            _ => String::new(),
        };
        let number = |index: usize| match event.value(index) {
            Some(PluginValue::Double(value)) => value,
            _ => 0.0,
        };
        Some(TreeSignal {
            node: event.node().0,
            kind: text(3),
            x: number(4),
            y: number(5),
            button: match event.value(6) {
                Some(PluginValue::Uint(value)) => value,
                _ => 0,
            },
            key: text(7),
            text: text(8),
            request: text(11),
            pressed: matches!(event.value(12), Some(PluginValue::Bool(true))),
            edge: text(13),
        })
    }
}

/// Subscribes the runtime to the tree's events.
///
/// # Errors
///
/// The core refuses the subscription.
pub(crate) fn subscribe(rt: &Rc<Runtime>) -> Res<()> {
    let ctx = rt.ctx;
    rt.g.on_signal_named("tree", "event", move |_, event| {
        if let (Some(rt), Some(raw)) = (find(ctx), TreeSignal::read(event)) {
            rt.on_event(&raw);
        }
    })
    .map_err(core_fail)?;
    Ok(())
}

impl Runtime {
    /// An event the compositor sent: a request made of a window, a key for the node that holds the keyboard, or a pointer edge.
    fn on_event(self: &Rc<Self>, raw: &TreeSignal) {
        match raw.kind.as_str() {
            "request" => self.request(raw),
            "key" => {
                crate::policy::on_key(self, raw);
            }
            _ => crate::policy::on_window_event(self, raw),
        }
    }

    /// A request made of a window.
    fn request(self: &Rc<Self>, raw: &TreeSignal) {
        // A `workspace` request (`window.set_workspace` naming one of the desktop's workspaces, its id in `text`) moves the window as
        // `client.moveToWorkspace` does: to the output that shows the workspace, or hidden with one no output shows, and the keyboard
        // passes to a window that stays.
        if raw.request == "workspace" {
            let _ = edit(self.ctx, |st| {
                if let Some(workspace) = st.workspace_with_id(&raw.text) {
                    let _ = st.move_client_to(raw.node, workspace);
                }
                Ok(())
            });
            return;
        }
        crate::policy::on_request(self, raw);
    }
}
