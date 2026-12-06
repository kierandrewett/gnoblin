//! The compositor's side of a closed window the plugin keeps for its close animation (`window.linger_ms`).
//!
//! The composer keeps the node and its picture and lets it go at the plugin's `release` or when its time is up
//! (`gnoblin-backend`'s `compose/linger.rs`). What lives here is what only the session knows: a lingering window is let go
//! the frame the session is no longer unlocked or the plugin host no longer holds the tree, and the loop is woken when the
//! earliest one's time is up, since an otherwise still session has no turn to advance the composer's clock.

use std::time::Duration;

use gnoblin_lock::State as LockState;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};

use crate::log;
use crate::state::State;

/// The timer the loop holds for the earliest lingering window: at most one at a time.
#[derive(Debug, Default)]
pub(crate) struct LingerWake {
    /// Whether a timer is armed and has not fired.
    armed: bool,
}

impl State {
    /// Lets every lingering window go when the session is not unlocked or the plugin host let go of the tree: nothing of a
    /// closed window stays behind a lock, and nobody is left to release it once the plugin host is gone.
    pub(crate) fn follow_lingering(&mut self) {
        if self.lock.state() != LockState::Unlocked || !self.composer.holder_attached() {
            self.composer.release_all_lingering();
        }
    }

    /// Arms a one-shot timer to wake the loop when the earliest lingering window's time is up, unless one is armed already or
    /// nothing lingers. The timer does no work of its own: the turn it wakes advances the composer's clock, which lets the
    /// window go.
    pub(crate) fn arm_linger_wake(&mut self) {
        if self.linger_wake.armed {
            return;
        }
        let Some(wait_ms) = self.composer.next_linger_end_ms() else {
            return;
        };
        let Some(handle) = self.loop_handle.clone() else {
            return;
        };
        self.linger_wake.armed = true;
        let wait = Duration::from_millis(wait_ms.max(1));
        let inserted = handle.insert_source(Timer::from_duration(wait), |_, (), state: &mut State| {
            state.linger_wake.armed = false;
            TimeoutAction::Drop
        });
        if let Err(error) = inserted {
            log::warn!(
                area = "frame",
                ?error,
                "the timer for a lingering window could not be armed"
            );
            self.linger_wake.armed = false;
        }
    }
}
