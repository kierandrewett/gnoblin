//! The compositor's side of a new window held until the plugin places it.
//!
//! The composer keeps the window's node out of the picture and lets it go when the plugin writes the window's place or its wait runs
//! out (`gnoblin-backend`'s `compose/placement.rs`). What lives here is what only the session knows: an otherwise still session has
//! no turn to advance the composer's clock, so the loop is woken when the earliest wait is over.

use std::time::Duration;

use smithay::reexports::calloop::timer::{TimeoutAction, Timer};

use crate::log;
use crate::state::State;

/// The timer the loop holds for the earliest held window: at most one at a time.
#[derive(Debug, Default)]
pub(crate) struct PlacementWake {
    /// Whether a timer is armed and has not fired.
    armed: bool,
}

impl State {
    /// Arms a one-shot timer to wake the loop when the earliest held window's wait is over, unless one is armed already or no
    /// window is held. The timer does no work of its own: the turn it wakes advances the composer's clock, which lets the window
    /// go.
    pub(crate) fn arm_placement_wake(&mut self) {
        if self.placement_wake.armed {
            return;
        }
        let Some(wait_ms) = self.composer.next_placing_end_ms() else {
            return;
        };
        let Some(handle) = self.loop_handle.clone() else {
            return;
        };
        self.placement_wake.armed = true;
        let wait = Duration::from_millis(wait_ms.max(1));
        let inserted = handle.insert_source(Timer::from_duration(wait), |_, (), state: &mut State| {
            state.placement_wake.armed = false;
            TimeoutAction::Drop
        });
        if let Err(error) = inserted {
            log::warn!(
                area = "frame",
                ?error,
                "the timer for a window held for its placement could not be armed"
            );
            self.placement_wake.armed = false;
        }
    }
}
