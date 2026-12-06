//! The classes of `workspace.toml`: workspaces and the list of them, the desks and their policies, the clients a workspace holds and
//! what the library remembers about each, the `layout` interface a plugin implements, the floating layout and the built-in ones.
//!
//! The removed TypeScript library's workspaces, desks, membership and client state were the reference. The
//! object model behind them was ported before the object protocol existed (`workspace.rs`, `desks.rs`, `collection.rs`,
//! `plugin_state.rs`, `client_state.rs`, `layout.rs`, `builtin/`), so the std table's `workspace_*`, `collection_*`, `client_*` and `policy_*` functions
//! and these classes see one set of workspaces, one list of clients and one layout pass.
//! What this module adds is the objects: a name for each of them that a plugin holds, and the signals the library tells them.
//!
//! A workspace object is a name for a workspace the library keeps; the library keeps the workspaces of the list whether a plugin holds
//! them or not. Asking again for the same workspace gives the same object. A layout is an object of its own that a workspace holds:
//! a layout of the library's (the floating one, or a built-in kind) is an object of a class that extends the interface `layout`, and
//! one a plugin implements is an object of the interface itself, which the library calls from its layout pass (`plugin_layout.rs`).
//!
//! The library starts the desktop when one of these classes is used (`events::open`): a workspace is where its windows are, so the
//! default workspace, the adoption of windows and the window policy come with the first call, as they come with `open` of the table.

pub(crate) mod clients;
pub(crate) mod layouts;
pub(crate) mod plugin_layout;
mod stock;
mod values;
mod workspaces;

use gnoblin_core_abi::GnoblinCtx;
use gnoblin_object::Res;
use gnoblin_object::server::{Builder, Cx};

use crate::error::Res as StdRes;
use crate::generation::Kind;
use crate::object::with_lib;
use crate::state::{Id, Notice, State, Std};

pub(crate) use clients::{
    client_floating, client_floating_bounds, client_keep_above, client_keep_above_rule, set_client_floating,
    set_client_floating_bounds, set_client_keep_above, set_client_keep_above_rule,
};
pub(crate) use values::{NOTICE_HIDDEN, NOTICE_SHOWN};
pub(crate) use workspaces::{
    client_frame_inset, client_output, client_workspace, find_workspaces, move_client, move_client_to_output,
    output_area, output_workspace, show_on_output, show_workspace,
};

// The object of each workspace, of each collection of clients and of the list of workspaces a plugin was given is kept in the
// generation's record (`generation/`): one for each, so asking again gives the one object, and the signals reach it.

/// Runs `work` over the library's state as its desktop, for a change.
pub(super) fn edit<R>(ctx: GnoblinCtx, work: impl FnOnce(&mut State) -> StdRes<R>) -> Res<R> {
    crate::events::open(ctx).map_err(gnoblin_object::Fail::from)?;
    crate::table::mutate(ctx, work).map_err(gnoblin_object::Fail::from)
}

/// Runs `work` over the library's state as its desktop, to read.
pub(super) fn look<R>(ctx: GnoblinCtx, work: impl FnOnce(&State) -> StdRes<R>) -> Res<R> {
    crate::events::open(ctx).map_err(gnoblin_object::Fail::from)?;
    crate::table::read(ctx, work).map_err(gnoblin_object::Fail::from)
}

/// Tells the objects of the library what a notice says happened, from the next turn: a client joined or left a collection or a workspace,
/// a workspace joined or left the list, a workspace was shown on an output or stopped being shown. Every generation that shares the
/// library's state and holds an object for it hears it, with its own handle of each client. It runs outside any borrow of the state, as
/// the delivery of the notice to the table's listeners does.
pub(crate) fn announce(std: &Std, notice: &Notice) {
    let told = values::told_by(&std.st.borrow(), notice);
    if told.is_empty() {
        return;
    }
    for generation in crate::generation::sharing(std) {
        let ctx = generation.ctx();
        for (home, signal, fields) in &told {
            let obj = match home {
                values::SignalHome::Workspace(id) => generation.objects.get(Kind::Workspace, *id),
                values::SignalHome::Collection(id) => generation.objects.get(Kind::Collection, *id),
                values::SignalHome::List => generation.objects.get(Kind::WorkspaceList, 0),
            };
            let Some(obj) = obj else { continue };
            let _ = with_lib(|lib| {
                lib.with_cx(ctx, obj, |cx| {
                    let fields: Res<Vec<_>> = fields
                        .iter()
                        .map(|field| match field {
                            values::SignalField::Plain(value) => Ok(value.clone()),
                            values::SignalField::Client(node) => values::client_val(ctx, *node),
                            values::SignalField::Workspace(id) => Ok(workspaces::plain_workspace(cx, *id)),
                        })
                        .collect();
                    match fields {
                        Ok(fields) => cx.emit(signal, fields),
                        Err(fail) => cx.log(
                            gnoblin_core_abi::LOG_WARN,
                            &format!("the signal `{signal}` was not told: {fail}"),
                        ),
                    }
                })
            });
        }
    }
}

/// The id of the workspace an object of the class `workspace` stands for, for a class of another module that takes one.
///
/// # Errors
///
/// The value is not a workspace of this generation.
pub(crate) fn workspace_id(cx: &Cx<'_>, value: &gnoblin_object::Val) -> Res<String> {
    let handle = cx.with_state(value.object()?, |held: &mut workspaces::WorkspaceRef| held.id())?;
    look(cx.ctx(), |st| st.workspace(handle).map(|ws| ws.id().to_owned()))
}

/// The library's handle of the workspace an object of the class `workspace` stands for.
///
/// # Errors
///
/// The value is not a workspace of this generation.
pub(crate) fn workspace_handle(cx: &Cx<'_>, value: &gnoblin_object::Val) -> Res<Id> {
    cx.with_state(value.object()?, |held: &mut workspaces::WorkspaceRef| held.id())
}

/// The object of the workspace the library calls `handle`, as a value to hand out.
///
/// # Errors
///
/// The library has no such workspace.
pub(crate) fn workspace_value(cx: &mut Cx<'_>, handle: Id) -> Res<gnoblin_object::Val> {
    workspaces::workspace_val(cx, handle)
}

/// Implements the classes of the workspace module.
pub(crate) fn register(builder: &mut Builder) {
    workspaces::register(builder);
    clients::register(builder);
    layouts::register(builder);
    stock::register(builder);
}
