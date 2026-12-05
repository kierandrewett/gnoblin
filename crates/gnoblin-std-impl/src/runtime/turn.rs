//! The runtime's turn: what runs once after something changed or a timer is due, and the clocks it is timed by.

use std::rc::Rc;

use gnoblin_core::Timers;
use gnoblin_core_abi::GnoblinCtx;
use gnoblin_object::Closure;

use super::{Runtime, find};

/// How often a part that polls (the keyboard mode watching its window) asks for a turn, in milliseconds.
const FRAME_MS: u64 = 16;

/// The turn the runtime posted, or its timer ran.
pub(crate) fn turn(ctx: GnoblinCtx) {
    let Some(rt) = find(ctx) else {
        return;
    };
    rt.pending.set(false);
    rt.frame();
}

/// Milliseconds on a clock that only moves forward.
pub(crate) fn now_ms() -> f64 {
    static START: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);
    START.elapsed().as_secs_f64() * 1000.0
}

impl Runtime {
    /// The core's clock in milliseconds (`gnoblin.timers.now`): the clock the core's timers, and so the runtime's wake timer, run by. A
    /// delay timed for a core timer to wake is due on this clock, so whatever moves it (a test rig's `ManualClock`) moves the delay. When
    /// the core's clock cannot be read the runtime's own is used, and that is reported.
    pub(crate) fn core_now(&self) -> f64 {
        match self.core_clock() {
            Ok(timers) => timers.now().unwrap_or_else(|fail| {
                self.warn(&format!("the core's clock could not be read: {fail}"));
                now_ms()
            }),
            Err(fail) => {
                self.warn(&format!("the core's clock is not reachable: {fail}"));
                now_ms()
            }
        }
    }

    /// The core's timers, got once.
    fn core_clock(&self) -> Result<Rc<Timers>, String> {
        if let Some(timers) = self.core_timers.borrow().as_ref() {
            return Ok(Rc::clone(timers));
        }
        let objects = self.g.objects().map_err(|fail| fail.to_string())?;
        let timers = Rc::new(Timers::get(&objects).map_err(|fail| fail.to_string())?);
        *self.core_timers.borrow_mut() = Some(Rc::clone(&timers));
        Ok(timers)
    }

    /// A clock a part is timed by, in milliseconds: the one the plugin gave it, or the core's. `what` names the clock in the report when the
    /// plugin's throws, and the core's is read then.
    pub(crate) fn clock_ms(&self, source: Option<&Closure>, what: &str) -> f64 {
        match source {
            Some(source) => source
                .call(0, &[])
                .and_then(|value| value.double())
                .unwrap_or_else(|fail| {
                    self.warn(&format!("{what} threw: {}", fail.message));
                    self.core_now()
                }),
            None => self.core_now(),
        }
    }

    /// One turn: the policy's timers and watches run, and the next wake is planned.
    pub(crate) fn frame(self: &Rc<Self>) {
        crate::policy::turn(self);
        self.plan_wake();
    }

    /// Sets the timer for the next turn the policy needs: the soonest of its timers, or the next frame while it polls.
    fn plan_wake(self: &Rc<Self>) {
        let mut wake = crate::policy::wake_in(self);
        if crate::policy::polls(self) {
            wake = Some(wake.map_or(FRAME_MS, |held| held.min(FRAME_MS)));
        }
        if let Some(old) = self.timer.borrow_mut().take() {
            // A timer that already fired is not an error.
            let _ = old.unsubscribe();
        }
        let Some(delay) = wake else {
            return;
        };
        let ctx = self.ctx;
        let delay = u32::try_from(delay.max(1)).unwrap_or(u32::MAX);
        match self.g.after(delay, move |_| {
            // The timer's own callback runs the turn: a post would run it in the dispatch after, and a turn that woke for the deadline
            // would not yet have done its work.
            turn(ctx);
        }) {
            Ok(timer) => *self.timer.borrow_mut() = Some(timer),
            Err(error) => self.warn(&format!("the runtime could not set its timer: {error}")),
        }
    }
}
