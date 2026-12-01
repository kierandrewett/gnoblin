//! How a part of the library hears that a generation ended, whether or not the generation's shutdown hooks ran.
//!
//! A generation that is replaced or stopped runs its shutdown hooks and then retires. A generation that is thrown away unserved (staged
//! for a reload whose `init` or `start` failed, or abandoned) retires without running them: the core drops each hook's closure instead.
//! A part that keeps state for a generation registers its end with [`on_retire`], whose closure owns a guard: `hook` runs when the
//! shutdown hooks run, and `abandoned` runs from the guard's `Drop` when the closure is dropped without having run. Exactly one of the
//! two runs for a registration, once, so no part of a dead generation stays open in the library (and is handed a reload's windows) for the
//! life of the thread.
//!
//! The shell's own hooks still do not run for an abandoned generation; only the library's state goes.

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

use gnoblin_core::host::{Host, Result, Subscription};

/// Registers the end of a part of the library for the generation `g` is: `hook` when its shutdown hooks run, `abandoned` when it retires
/// without them. A registration the core refuses runs neither: the closure it drops was never armed.
///
/// # Errors
///
/// The core refuses the registration (the generation retired, or this is not its shell thread).
pub(crate) fn on_retire(
    g: &Host,
    hook: impl FnOnce() + 'static,
    abandoned: impl FnOnce() + 'static,
) -> Result<Subscription> {
    let guard = Unserved {
        armed: Rc::new(Cell::new(false)),
        abandoned: Some(abandoned),
    };
    let armed = Rc::clone(&guard.armed);
    let subscription = g.on_shutdown(move |_| {
        guard.disarm();
        hook();
    })?;
    armed.set(true);
    Ok(subscription)
}

/// Runs what ends a part of an abandoned generation, when the hook that owns it is dropped unrun.
struct Unserved<A: FnOnce()> {
    /// Set once the core adopted the hook; cleared when the hook runs.
    armed: Rc<Cell<bool>>,
    abandoned: Option<A>,
}

impl<A: FnOnce()> Unserved<A> {
    /// The hook runs: the part ends there, not here.
    fn disarm(&self) {
        self.armed.set(false);
    }
}

impl<A: FnOnce()> Drop for Unserved<A> {
    fn drop(&mut self) {
        if !self.armed.get() {
            return;
        }
        if let Some(abandoned) = self.abandoned.take() {
            // This runs inside the core's release of the hook, an `extern "C"` function: a panic must not cross it.
            let _ = catch_unwind(AssertUnwindSafe(abandoned));
        }
    }
}
