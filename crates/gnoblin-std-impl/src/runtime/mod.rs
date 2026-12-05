//! What the library keeps per generation to hear the compositor and run the window policy on time. It draws nothing.
//!
//! - `mod.rs`: the [`Runtime`] of a generation, made on the first use, and what the policy asks of it (the nodes, the seat's keyboard,
//!   the log, calls about objects, a turn);
//! - `turn`: the turn, the clocks, and the wake that runs the next one;
//! - `input`: the `tree.event` signal: the requests of windows, the pointer's edges on windows and the keys of the keyboard mode;
//! - `session`: whether the session is locked, and where the pointer is.
//!
//! Nothing here runs a plugin's closure inside a call of the object protocol: a handler runs when the compositor sends an event, and a
//! timer's work runs from the turn.

mod input;
mod session;
pub(crate) mod turn;

pub(crate) use input::TreeSignal;

#[cfg(any(test, feature = "testing"))]
pub mod testing;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gnoblin_core::Timers;
use gnoblin_core::host::{Host, LogLevel, Node, NodeId, Subscription, Value};
use gnoblin_core_abi::{self as abi, GnoblinCtx};
use gnoblin_object::server::Cx;
use gnoblin_object::{ErrorCode, Fail, Obj, Res};

use crate::object::with_lib;

/// What the library keeps of one generation to run the window policy.
pub(crate) struct Runtime {
    pub(crate) ctx: GnoblinCtx,
    pub(crate) g: Host,
    /// A turn is posted and has not run.
    pub(crate) pending: Cell<bool>,
    /// The timer that asks for the next turn of a time-based part.
    pub(crate) timer: RefCell<Option<Subscription>>,
    /// The core's timers, held from the first read of the core's clock (see `Runtime::core_now`).
    pub(crate) core_timers: RefCell<Option<Rc<Timers>>>,
    /// The window policy: focus, the requests of windows and the keyboard move and resize (`crate::policy`).
    pub(crate) policy: RefCell<crate::policy::PolicyWorld>,
}

/// The runtime of the generation `ctx`, if it has one: it is kept in the generation's record (`generation/`).
pub(crate) fn find(ctx: GnoblinCtx) -> Option<Rc<Runtime>> {
    crate::generation::find(ctx)?.runtime()
}

/// Every runtime of this thread, for a test that changes them all.
#[cfg(any(test, feature = "testing"))]
pub(crate) fn all() -> Vec<Rc<Runtime>> {
    crate::generation::runtimes().into_iter().map(|(_, rt)| rt).collect()
}

/// The generation ended (`generation/`): the node a keyboard mode holds the keyboard with goes.
pub(crate) fn end(rt: &Runtime) {
    crate::policy::end(rt);
}

/// The runtime of the generation `ctx`, made on the first use: it attaches the generation to the tree and subscribes to what it needs
/// of the compositor.
///
/// # Errors
///
/// The core refuses the ABI, the tree cannot be attached, or a subscription is refused.
pub(crate) fn runtime_for(ctx: GnoblinCtx) -> Res<Rc<Runtime>> {
    if let Some(rt) = find(ctx) {
        return Ok(rt);
    }
    let g = gnoblin_core::private::gnoblin_for(ctx).map_err(core_fail)?;
    g.attach().map_err(core_fail)?;
    let generation = crate::generation::of(ctx).map_err(Fail::from)?;
    let rt = Rc::new(Runtime {
        ctx,
        g,
        pending: Cell::new(false),
        timer: RefCell::new(None),
        core_timers: RefCell::new(None),
        policy: RefCell::new(crate::policy::PolicyWorld::default()),
    });
    generation.runtime.replace(Some(Rc::clone(&rt)));
    if let Err(fail) = input::subscribe(&rt) {
        generation.runtime.replace(None);
        return Err(fail);
    }
    Ok(rt)
}

/// The generation's runtime for an object call, from the generation the call is for.
pub(crate) fn runtime_of(cx: &Cx<'_>) -> Res<Rc<Runtime>> {
    runtime_for(cx.ctx())
}

pub(crate) fn core_fail(error: gnoblin_core::host::CoreError) -> Fail {
    Fail::new(error.kind().code(), error.to_string())
}

/// A refusal of the compositor as a failure: `what` names the call.
pub(crate) fn refused(what: &str, error: &gnoblin_core::host::CoreError) -> Fail {
    Fail::new(abi::E_REFUSED, format!("{what}: the host refused ({error})"))
}

impl Runtime {
    /// A handle on the node `id`.
    pub(crate) fn node(&self, id: u64) -> Node {
        self.g.node(NodeId(id))
    }

    /// Says a sentence the plugin's author must read: a notice, once per site (see `LogLevel::Notice`).
    pub(crate) fn warn(&self, message: &str) {
        #[cfg(any(test, feature = "testing"))]
        testing::note(message);
        self.g.log_at(LogLevel::Notice, &format!("gnoblin-std: {message}"));
    }

    /// Gives the seat's keyboard focus to `node`, or takes it away with zero.
    ///
    /// # Errors
    ///
    /// The tree has no seat, or the compositor refuses.
    pub(crate) fn set_focus(&self, node: u64) -> Res<()> {
        let seat = crate::nodes::seat(&self.g)
            .ok_or_else(|| Fail::refused(ErrorCode::Unavailable, "focus: the tree has no seat"))?;
        seat.set("focus", Value::Node(NodeId(node)))
            .map_err(|error| refused("focus", &error))
    }

    /// Tells what `work` announces about the object `obj`: a signal, a changed property.
    pub(crate) fn announce(&self, obj: Obj, work: impl FnOnce(&mut Cx<'_>)) {
        let ctx = self.ctx;
        let _ = with_lib(|lib| lib.with_cx(ctx, obj, work));
    }

    /// Runs `work` as a call about `obj`, from outside a call: for what the library does when the compositor asks and it has objects to
    /// make. `None` when the generation holds no such object any more.
    pub(crate) fn with_cx<R>(&self, obj: Obj, work: impl FnOnce(&mut Cx<'_>) -> R) -> Option<R> {
        let ctx = self.ctx;
        with_lib(|lib| lib.with_cx(ctx, obj, work)).ok()
    }

    /// Asks for a turn: what is due runs from it, once, whatever number of changes were made.
    pub(crate) fn schedule(&self) {
        if self.pending.replace(true) {
            return;
        }
        let ctx = self.ctx;
        if self.g.poster().post(move |_g| turn::turn(ctx)).is_err() {
            self.pending.set(false);
        }
    }
}
