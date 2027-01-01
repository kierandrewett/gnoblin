//! How often each window's client commits: the `commit_rate` of the IPC's `window` object.
//!
//! A commit is counted where the window's surface tree is marked as drawn again (`surface_tree.rs`), against the window the
//! surface belongs to. The count is kept in two half seconds, and every [`PERIOD`] the window's rate becomes the commits of the
//! two, so it reads as commits per second over the last second and moves at most twice a second. An idle window keeps nothing:
//! its entry goes once it has read 0.
//!
//! # Failure modes
//!
//! 1. **A rate that never falls back:** a window that stops committing leaves a figure that the loop never comes back to
//!    publish. The loop is woken for the period's end while any window counts or reads more than 0 (`wake.rs`), so the rate
//!    reaches 0 and the wake stops.
//! 2. **A closed window's entry stays:** an entry whose window is gone is dropped at the next period.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use gnoblin_types::WindowId;
use smithay::wayland::compositor::{SurfaceAttributes, with_states};

use crate::gpu_memory::Publisher;
use crate::state::{Managed, State, WindowEntry};

/// How often the rates are read and the count moves on by half a second.
pub(crate) const PERIOD: Duration = Duration::from_millis(500);

/// Every window's commits in the last second, and when they are next read.
#[derive(Debug)]
pub(crate) struct CommitRates {
    /// The commits of the half second that is running and of the one before it.
    halves: BTreeMap<WindowId, [u32; 2]>,
    /// The rate each window read at the last period.
    rates: BTreeMap<WindowId, f64>,
    /// When the rates are next read.
    publisher: Publisher,
}

impl Default for CommitRates {
    fn default() -> Self {
        // Started now: a publisher answers "no" to its first question and starts its period there.
        let mut publisher = Publisher::new(PERIOD);
        publisher.due(Instant::now());
        Self {
            halves: BTreeMap::new(),
            rates: BTreeMap::new(),
            publisher,
        }
    }
}

impl CommitRates {
    /// How long the loop may sleep before the rates are read again, `None` while nothing counts. Asked as the loop goes to
    /// sleep, so the commits of the turn that is ending are waited for too.
    pub(crate) fn wake(&mut self, now: Instant) -> Option<Duration> {
        let busy = self.busy();
        self.publisher.set_pending(busy);
        self.publisher.wake(now)
    }

    /// Counts one commit of `window`.
    pub(crate) fn note(&mut self, window: WindowId) {
        let half = &mut self.halves.entry(window).or_default()[0];
        *half = half.saturating_add(1);
    }

    /// The rate `window` read at the last period, commits a second.
    pub(crate) fn rate(&self, window: WindowId) -> f64 {
        self.rates.get(&window).copied().unwrap_or(0.0)
    }

    /// Whether any window counts or reads more than 0, so another period changes something.
    pub(crate) fn busy(&self) -> bool {
        self.halves.values().any(|half| half.iter().any(|count| *count > 0))
            || self.rates.values().any(|rate| *rate > 0.0)
    }

    /// Reads every rate and moves the count on by half a second. `alive` says whether a window still exists. Whether any rate
    /// changed.
    pub(crate) fn advance(&mut self, alive: impl Fn(WindowId) -> bool) -> bool {
        let mut changed = false;
        let rates = &mut self.rates;
        self.halves.retain(|window, half| {
            if !alive(*window) {
                changed |= rates.remove(window).is_some_and(|rate| rate > 0.0);
                return false;
            }
            let rate = f64::from(half[0]) + f64::from(half[1]);
            if rates.get(window).copied().unwrap_or(0.0) != rate {
                changed = true;
            }
            *half = [0, half[0]];
            if rate == 0.0 {
                rates.remove(window);
                return false;
            }
            rates.insert(*window, rate);
            true
        });
        // A window that counts nothing any more reads 0 from here on.
        let halves = &self.halves;
        self.rates.retain(|window, _| halves.contains_key(window));
        changed
    }
}

/// The buffer scale the client committed `entry`'s surface with, 1 for an X11 window.
pub(crate) fn buffer_scale(entry: &WindowEntry) -> f64 {
    let Managed::Wayland(_) = &entry.surface else {
        return 1.0;
    };
    let Some(root) = entry.surface.wl_surface() else {
        return 1.0;
    };
    let scale = with_states(&root, |states| {
        states.cached_state.get::<SurfaceAttributes>().current().buffer_scale
    });
    f64::from(scale.max(1))
}

impl State {
    /// Counts a commit of `window`'s surface tree.
    pub(crate) fn note_commit(&mut self, window: WindowId) {
        self.commit_rates.note(window);
    }

    /// Reads the commit rates once a period and publishes the window state when one changed; between periods it only notes
    /// whether the loop is owed a turn for the period's end.
    pub(crate) fn publish_commit_rates(&mut self) {
        if !self.commit_rates.busy() {
            self.commit_rates.publisher.set_pending(false);
            return;
        }
        if !self.commit_rates.publisher.due(Instant::now()) {
            self.commit_rates.publisher.set_pending(true);
            return;
        }
        let windows = &self.windows;
        if self.commit_rates.advance(|window| windows.contains_key(&window)) {
            self.publish();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window() -> WindowId {
        WindowId::new(1)
    }

    fn alive(_: WindowId) -> bool {
        true
    }

    #[test]
    fn commits_of_the_last_second_read_as_a_rate_that_falls_back_to_zero() {
        let mut rates = CommitRates::default();
        assert!(!rates.busy(), "a fresh counter holds no commit");
        for _ in 0..30 {
            rates.note(window());
        }
        assert!(rates.busy());
        assert_eq!(rates.rate(window()), 0.0, "a count is read at the period's end");

        assert!(rates.advance(alive), "the first period reads the thirty commits");
        assert_eq!(rates.rate(window()), 30.0);
        for _ in 0..10 {
            rates.note(window());
        }
        assert!(rates.advance(alive));
        assert_eq!(
            rates.rate(window()),
            40.0,
            "the second half second counts with the first"
        );
        assert!(rates.advance(alive));
        assert_eq!(
            rates.rate(window()),
            10.0,
            "the first half second has left the last second"
        );
        assert!(rates.advance(alive));
        assert_eq!(rates.rate(window()), 0.0, "a window that stopped committing reads 0");
        assert!(!rates.busy(), "and nothing is left to wake the loop for");
        assert!(!rates.advance(alive), "an idle window changes nothing");
    }

    #[test]
    fn a_closed_windows_entry_goes_at_the_next_period() {
        let mut rates = CommitRates::default();
        rates.note(window());
        rates.advance(alive);
        assert!(rates.advance(|_| false), "the closed window's rate was above 0");
        assert!(!rates.busy());
        assert_eq!(rates.rate(window()), 0.0);
    }
}
