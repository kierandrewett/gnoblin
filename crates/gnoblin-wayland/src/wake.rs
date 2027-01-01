//! What the loop sleeps for.
//!
//! [`Server::run`](crate::Server::run) blocks until a source it watches fires: a client's descriptor, the backend's, the
//! ping of a plugin or of a control handle, a timer. Whatever an event brings is handled by the turn it starts. This
//! module is for the work that no event brings, because only time does: [`State::next_wake`] reads, after every turn, how
//! long until the soonest of it is due, and the loop sleeps for that long, or for ever when nothing is due. An idle
//! session turns only for what is in this list.
//!
//! | Work that waits for time | Due |
//! |---|---|
//! | The idle count the snapshot carries, which an idle watch of a plugin or of a D-Bus caller reads | each whole second of idle time |
//! | An idle notification (`ext_idle_notify_v1`) | its timeout after the last input, unless an inhibitor holds the session awake |
//! | A liveness ping of a client with a mapped window, and the mark of a client that did not answer one | half the check-alive timeout after the last ping, and the timeout after the ping that is out |
//! | A View drawn at most `fps` times a second that changed inside its slot | the end of the slot |
//! | A window animation (it moves only when the loop turns, and a backend with no display has nothing to turn it) | [`MOTION_TURN`] while one runs |
//! | A size that waits for the pictures of its window's frame (`size_hold`) | the end of the wait |
//! | The X server's start (its readiness pipe is watched; its deadline and the delay before a restart are not) | the deadline or the delay |
//! | The memory and frame figures published on the screen nodes | the end of their period, while they differ from the last ones published |
//! | The windows' commit rates (`window_rates.rs`) | the end of their period, while any window commits or reads more than 0 |
//! | The seat's pointer and keyboard figures (`seat_figures.rs`) | the end of their period, while the pointer, a modifier, the layout or the windows changed since they were read |
//! | A release point that waits for the GPU | [`SyncobjServing::POLL`](gnoblin_wayland_protocols::wp_linux_drm_syncobj_v1::SyncobjServing::POLL) |
//! | What a backend retries (a lost renderer's rebuild, a refused flip) | [`Backend::next_wake`](gnoblin_backend::Backend::next_wake) |
//!
//! A lingering window, a switched-off shader pass, a throttled window, a screen cast's next frame and a hot region's
//! dwell have timers of their own in the loop, and so wait for nothing here.
//!
//! # Failure modes
//!
//! 1. **A change that only time brings is missed.** The loop sleeps for ever, and an idle notification, a liveness
//!    mark or the last figures of a burst of frames appears with the next input, if one comes. Every row of the table is
//!    a wait this module returns, with a test of its own where one can be made without a display server:
//!    `the_idle_count_is_waited_for_until_the_next_whole_second`, `liveness::tests`, `gpu_memory::tests`,
//!    `frame_stats::tests`, `window_rates::tests`, `xwayland::wake_tests`, and the loop tests of `tests/idle_loop.rs`.
//! 2. **The loop spins.** A wait of zero for work the next turn does not finish turns the loop again at once. The
//!    waits that the turn finishes (a notification, a ping, a period) are positive until it has, and the two that are not
//!    (a View's slot while its output waits for its display, a ping that was not sent) are floored or left out.
//! 3. **A session clock that a test drives sleeps through the time it was told.** The waits are computed against the
//!    loop's clock ([`crate::Clock`]): a manual clock moves only when it is moved, and the loop is woken for the move
//!    by the control handle that makes it.

use std::time::{Duration, Instant};

use gnoblin_wayland_protocols::ext_idle_notify_v1::IdleNotifyExt as _;

use crate::clock::TurnClock;
use crate::state::State;

/// How often the loop turns while an animation runs. An animation moves by the time between turns, so one that nothing
/// turns for stops; a display turns the loop with every frame it shows, and this is for a session with none (a headless
/// one) and for a display that is slow to show a frame. It is what the loop's idle timeout was.
pub(crate) const MOTION_TURN: Duration = Duration::from_millis(100);

/// The shortest wait for the end of a View's slot, in milliseconds of the composer's clock: no output draws faster than
/// 60 times a second, so waiting less only turns the loop faster than a frame can follow. It also keeps a slot that is
/// over, whose View was not drawn because its output waits for its display, from spinning the loop.
const VIEW_SLOT_FLOOR_MS: u64 = 16;

/// The shorter of two waits, where [`None`] is no wait.
pub(crate) fn soonest(first: Option<Duration>, second: Option<Duration>) -> Option<Duration> {
    match (first, second) {
        (Some(first), Some(second)) => Some(first.min(second)),
        (first, None) => first,
        (None, second) => second,
    }
}

impl State {
    /// How long the loop may sleep from here, when nothing it watches fires: the soonest of the waits in the module's
    /// table, or [`None`] to sleep for ever. `turns` is the loop's count of the session clock, and `clock_now` is what
    /// the loop's clock reads now; neither is used before the first turn has fixed where counting starts.
    pub(crate) fn next_wake(&mut self, turns: &TurnClock, clock_now: Instant) -> Option<Duration> {
        // The waits in session time: the idle state, the pings and the Views' slots all move with the session clock,
        // which counts from the loop's last turn.
        let mut session_ms = self.next_idle_change();
        if let Some(ms) = self.liveness.next_deadline(self.clock) {
            session_ms = session_ms.min(ms);
        }
        let mut wake = turns.wait_for(session_ms, clock_now);
        if let Some(ms) = self.composer.next_view_slot_ms() {
            wake = soonest(wake, turns.wait_for(ms.max(VIEW_SLOT_FLOOR_MS), clock_now));
        }
        if self.composer.motion_active() {
            wake = soonest(wake, Some(MOTION_TURN));
        }
        // The waits in real time.
        let now = Instant::now();
        wake = soonest(wake, self.size_holds.wake(now));
        wake = soonest(wake, self.xwayland_wake(now));
        wake = soonest(wake, self.gpu_memory.wake(now));
        wake = soonest(wake, self.frame_stats.wake(now));
        wake = soonest(wake, self.seat_figures.wake(now));
        wake = soonest(wake, self.commit_rates.wake(now));
        soonest(wake, self.syncobj_poll())
    }
}

#[cfg(test)]
mod tests {
    use smithay::reexports::wayland_server::Display;

    use gnoblin_backend::Backend;
    use gnoblin_backend::headless::Headless;

    use super::*;

    /// A session's state with no client, on the default headless output.
    fn session() -> State {
        let backend = Headless::new();
        let display: Display<State> = Display::new().expect("a display");
        let outputs = Backend::<State>::outputs(&backend).to_vec();
        State::new(
            display,
            &outputs,
            "seat0",
            None,
            None,
            crate::tree_frame::TreeHooks::default(),
            &gnoblin_config::Protocols::default(),
            crate::server::CursorSettings::default(),
            &[],
            crate::lock_auth::LockAuth::new(std::sync::Arc::new(gnoblin_lock_auth::FakeAuthenticator::new()), None).0,
            Box::<gnoblin_wm_api::NullWm>::default(),
        )
        .expect("a state for the default output")
    }

    #[test]
    fn the_soonest_of_two_waits_is_the_shorter_and_no_wait_is_no_wait() {
        let short = Some(Duration::from_millis(5));
        let long = Some(Duration::from_secs(5));
        assert_eq!(soonest(short, long), short);
        assert_eq!(soonest(long, short), short);
        assert_eq!(soonest(None, long), long);
        assert_eq!(soonest(short, None), short);
        assert_eq!(soonest(None, None), None);
    }

    /// A session with nothing to ping, hold or draw has one thing left that time changes: the whole seconds of idle time
    /// the snapshot carries. The loop sleeps until the next one, counted from the last turn, and the work the turn did
    /// since is not added to the wait.
    #[test]
    fn the_idle_count_is_waited_for_until_the_next_whole_second() {
        let mut state = session();
        let origin = Instant::now();
        let mut turns = TurnClock::default();
        turns.elapsed_ms(origin);
        assert_eq!(state.next_wake(&turns, origin), Some(Duration::from_secs(1)));

        let moved = turns
            .elapsed_ms(origin + Duration::from_millis(400))
            .expect("a later turn");
        state.tick_clock(moved);
        assert_eq!(
            state.next_wake(&turns, origin + Duration::from_millis(405)),
            Some(Duration::from_millis(595)),
            "the second ends 1000 ms after the idle time began, whatever the turn cost"
        );

        let moved = turns
            .elapsed_ms(origin + Duration::from_millis(1_000))
            .expect("a later turn");
        state.tick_clock(moved);
        assert_eq!(
            state.next_wake(&turns, origin + Duration::from_millis(1_000)),
            Some(Duration::from_secs(1)),
            "a second that has come is followed by another"
        );
    }

    /// Input restarts the idle count, so the wait for the next whole second starts again with it.
    #[test]
    fn input_restarts_the_wait_for_the_idle_count() {
        let mut state = session();
        let origin = Instant::now();
        let mut turns = TurnClock::default();
        turns.elapsed_ms(origin);
        let moved = turns
            .elapsed_ms(origin + Duration::from_millis(700))
            .expect("a later turn");
        state.tick_clock(moved);
        state.record_activity();
        assert_eq!(
            state.next_wake(&turns, origin + Duration::from_millis(700)),
            Some(Duration::from_secs(1))
        );
    }

    /// A quiet session has no animation, release point, figure or server to wait for: its only wait is the idle count's.
    #[test]
    fn a_quiet_session_waits_for_nothing_but_the_idle_count() {
        let mut state = session();
        let origin = Instant::now();
        let mut turns = TurnClock::default();
        turns.elapsed_ms(origin);
        let wake = state.next_wake(&turns, origin).expect("the idle count");
        assert!(wake <= Duration::from_secs(1), "{wake:?}");
        assert_eq!(state.xwayland_wake(origin), None);
        assert_eq!(state.gpu_memory.wake(origin), None);
        assert_eq!(state.frame_stats.wake(origin), None);
        assert_eq!(state.syncobj_poll(), None);
        assert!(!state.composer.motion_active());
        assert_eq!(state.composer.next_view_slot_ms(), None);
    }

    /// A publish between two whole seconds of idle time carries the idle time of the last whole second, so a client that
    /// commits sixty times a second does not make the `idle` object change sixty times a second. Input restarts the count.
    #[test]
    fn the_snapshot_carries_whole_seconds_of_idle_time() {
        let idle_ms = |state: &State| state.observation().lock().expect("the snapshot").idle_ms();
        let mut state = session();
        state.tick_clock(1_234);
        state.publish();
        assert_eq!(idle_ms(&state), 1_000);
        state.tick_clock(765);
        state.publish();
        assert_eq!(
            idle_ms(&state),
            1_000,
            "1999 ms into the idle time is still the first second"
        );
        state.tick_clock(1);
        state.publish();
        assert_eq!(idle_ms(&state), 2_000);
        state.tick_clock(300);
        state.record_activity();
        state.tick_clock(450);
        state.publish();
        assert_eq!(idle_ms(&state), 0, "input restarted the count");
    }
}
