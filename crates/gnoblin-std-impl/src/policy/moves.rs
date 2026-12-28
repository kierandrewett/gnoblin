//! The moves of windows, told to every plugin that holds `window_state`: `move_started`, `move_updated` and `move_ended`.
//!
//! Every pointer move of a window is one drag of the library's (`bindings/drags.rs`, a `DragRule::Move`): the `move_binding`, a drag of
//! a frame's titlebar, a window's own `move` request and `begin_move` all end up there, so that is the one place the signals come
//! from. They are told in each generation that shares the library's state, to every `window_state` object that generation holds, so a
//! plugin that shows where a drop will tile a window hears the drag with no binding of its own.

use gnoblin_core_abi::LOG_WARN;
use gnoblin_object::Val;

use crate::builtin::Pt;
use crate::generation::Kind;
use crate::object::with_lib;
use crate::state::{NodeId, Std};

/// What the signal says of the move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Move {
    /// The drag took hold of the window.
    Started,
    /// The pointer moved and the window followed.
    Updated,
    /// The drag ended: dropped (`true`) or cancelled.
    Ended { dropped: bool },
}

impl Move {
    fn signal(self) -> &'static str {
        match self {
            Move::Started => "move_started",
            Move::Updated => "move_updated",
            Move::Ended { .. } => "move_ended",
        }
    }
}

/// Tells each generation that holds `window_state` that `client` moved, with the pointer at `at`. Runs outside any borrow of the state.
pub(crate) fn announce(std: &Std, what: Move, client: NodeId, at: Pt) {
    for generation in crate::generation::sharing(std) {
        let ctx = generation.ctx();
        for obj in generation.objects.all(Kind::WindowState) {
            let _ = with_lib(|lib| {
                lib.with_cx(ctx, obj, |cx| {
                    let client = match crate::object::client::client_value(ctx, client) {
                        Ok(client) => client,
                        // A window that closed in the same turn has no object to tell of.
                        Err(fail) => {
                            cx.log(
                                LOG_WARN,
                                &format!("the signal `{}` was not told: {fail}", what.signal()),
                            );
                            return;
                        }
                    };
                    let mut fields = vec![client, Val::Double(at.x), Val::Double(at.y)];
                    if let Move::Ended { dropped } = what {
                        fields.push(Val::Bool(dropped));
                    }
                    cx.emit(what.signal(), fields);
                })
            });
        }
    }
}
