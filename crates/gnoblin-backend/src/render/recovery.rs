//! What an output does after its renderer's GPU device is lost: draw nothing, rebuild the renderer on a new device after
//! a paced wait, and ask the host to draw the whole output again once it is back.
//!
//! Every backend that owns renderers uses these: the DRM backend paces its rebuilds with [`RebuildPacing`], and the
//! headless and nested targets keep a [`Recovery`] each.
//!
//! # Failure modes
//!
//! 1. **A device that keeps going away is rebuilt in a tight loop.** The waits grow from 0 ms to 100 ms, 1 s and then
//!    5 s, and ten quiet minutes forget the earlier failures ([`RebuildPacing`]).
//! 2. **The rebuilt renderer shows a partial frame.** The new target holds no pixels, so nothing is drawn on the turn of
//!    the rebuild: [`Recovery::take_redraw`] asks the host to damage the whole output, and the renderer's waker wakes
//!    the loop for it.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use gnoblin_render_frame::error::RenderError;
use gnoblin_render_frame::redraw::Waker;

/// How long to wait before the next rebuild of a lost renderer.
///
/// A rebuild right away, one after 100 ms and one after a second ride out a device that comes back; a device that keeps
/// going away within ten minutes is retried every five seconds, which is what an explicit renderer choice gets (the
/// session never swaps it for another renderer, and the log says each failure).
#[derive(Clone, Debug, Default)]
pub struct RebuildPacing {
    /// When each loss or failed rebuild of the last ten minutes happened.
    failures: VecDeque<Instant>,
}

impl RebuildPacing {
    /// How far back a failure still counts.
    const WINDOW: Duration = Duration::from_secs(600);
    /// The waits after the first, second and third failure in the window.
    const WAITS: [Duration; 3] = [Duration::ZERO, Duration::from_millis(100), Duration::from_secs(1)];
    /// The wait after that.
    const STEADY: Duration = Duration::from_secs(5);

    /// Records a loss, or a rebuild that failed, at `now` and says how long to wait before the next rebuild.
    pub fn failed(&mut self, now: Instant) -> Duration {
        self.failures.push_back(now);
        while self
            .failures
            .front()
            .is_some_and(|first| now.saturating_duration_since(*first) > Self::WINDOW)
        {
            self.failures.pop_front();
        }
        Self::WAITS
            .get(self.failures.len().saturating_sub(1))
            .copied()
            .unwrap_or(Self::STEADY)
    }
}

/// The loss state of one output's renderer.
#[derive(Default)]
pub struct Recovery {
    pacing: RebuildPacing,
    /// When the renderer was lost and not rebuilt yet, the earliest time the next rebuild may run.
    retry_at: Option<Instant>,
    /// Whether a rebuilt renderer waits for the host to draw the whole output.
    redraw: bool,
    /// What wakes the loop for that redraw: the host's redraw waker, installed every turn.
    waker: Option<Waker>,
}

impl Recovery {
    /// Notes the renderer's answer: a lost device starts the recovery, with the first rebuild due at once.
    pub fn note<T>(&mut self, answer: &Result<T, RenderError>) {
        if matches!(answer, Err(RenderError::Lost)) && self.retry_at.is_none() {
            let now = Instant::now();
            self.retry_at = Some(now + self.pacing.failed(now));
        }
    }

    /// Whether the renderer is lost and not rebuilt yet.
    #[must_use]
    pub fn is_lost(&self) -> bool {
        self.retry_at.is_some()
    }

    /// Whether a lost renderer may be rebuilt at `now`.
    #[must_use]
    pub fn due(&self, now: Instant) -> bool {
        self.retry_at.is_some_and(|at| now >= at)
    }

    /// How long from `now` until a lost renderer may be rebuilt, [`Duration::ZERO`] when that is due, or [`None`] when
    /// the renderer is not lost. A backend answers [`crate::Backend::next_wake`] with it, since nothing else wakes the
    /// loop for a rebuild that waits for time.
    #[must_use]
    pub fn retry_in(&self, now: Instant) -> Option<Duration> {
        self.retry_at.map(|at| at.saturating_duration_since(now))
    }

    /// The renderer was rebuilt: the host is asked to draw the whole output, and the loop is woken for it.
    pub fn rebuilt(&mut self) {
        self.retry_at = None;
        self.redraw = true;
        if let Some(waker) = &self.waker {
            waker();
        }
    }

    /// A rebuild at `now` failed: the next one waits, and the wait is returned.
    pub fn rebuild_failed(&mut self, now: Instant) -> Duration {
        let wait = self.pacing.failed(now);
        self.retry_at = Some(now + wait);
        wait
    }

    /// Whether a rebuilt renderer asks for the whole output, which clears the request.
    pub fn take_redraw(&mut self) -> bool {
        std::mem::take(&mut self.redraw)
    }

    /// Keeps the host's redraw waker, to wake the loop after a rebuild.
    pub fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn the_rebuilds_back_off_and_settle() {
        let start = Instant::now();
        let mut recovery = RebuildPacing::default();
        assert_eq!(
            recovery.failed(start),
            Duration::ZERO,
            "the first loss is rebuilt at once"
        );
        assert_eq!(recovery.failed(start), Duration::from_millis(100));
        assert_eq!(recovery.failed(start), Duration::from_secs(1));
        assert_eq!(
            recovery.failed(start),
            Duration::from_secs(5),
            "then every five seconds"
        );
        assert_eq!(recovery.failed(start), Duration::from_secs(5));
        // Ten quiet minutes forget the earlier failures.
        let later = start + Duration::from_secs(601);
        assert_eq!(
            recovery.failed(later),
            Duration::ZERO,
            "a device lost again much later is a first loss"
        );
    }

    #[test]
    fn a_loss_is_rebuilt_at_once_then_paced_and_the_rebuild_asks_for_the_whole_output() {
        let woken = Arc::new(AtomicUsize::new(0));
        let mut recovery = Recovery::default();
        let counter = Arc::clone(&woken);
        recovery.set_waker(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        recovery.note(&Ok::<(), RenderError>(()));
        recovery.note(&Err::<(), _>(RenderError::Failed));
        assert!(!recovery.is_lost(), "only a lost device starts a recovery");

        recovery.note(&Err::<(), _>(RenderError::Lost));
        assert!(recovery.is_lost());
        let now = Instant::now();
        assert!(recovery.due(now), "the first rebuild is due at once");
        assert!(!recovery.take_redraw(), "nothing is asked of the host before a rebuild");

        let wait = recovery.rebuild_failed(now);
        assert_eq!(wait, Duration::from_millis(100), "a failed rebuild waits");
        assert!(!recovery.due(now));
        assert!(recovery.due(now + wait));
        recovery.note(&Err::<(), _>(RenderError::Lost));
        assert!(
            !recovery.due(now),
            "another loss reported while waiting does not cut the wait short"
        );

        recovery.rebuilt();
        assert!(!recovery.is_lost());
        assert_eq!(woken.load(Ordering::SeqCst), 1, "the loop is woken for the redraw");
        assert!(recovery.take_redraw(), "the host is asked to draw the whole output");
        assert!(!recovery.take_redraw(), "once");
    }

    /// Nothing wakes the loop for a rebuild that waits for time, so the backend says how long to sleep: no answer while the
    /// renderer is fine, none left when the rebuild is due, and the rest of the paced wait while it is not.
    #[test]
    fn a_lost_renderer_says_how_long_until_its_rebuild() {
        let mut recovery = Recovery::default();
        assert_eq!(
            recovery.retry_in(Instant::now()),
            None,
            "a renderer that is not lost waits for nothing"
        );

        recovery.note(&Err::<(), _>(RenderError::Lost));
        let now = Instant::now();
        assert_eq!(
            recovery.retry_in(now),
            Some(Duration::ZERO),
            "the first rebuild is due at once"
        );

        let wait = recovery.rebuild_failed(now);
        assert_eq!(recovery.retry_in(now), Some(wait));
        assert_eq!(recovery.retry_in(now + wait / 2), Some(wait / 2));
        assert_eq!(
            recovery.retry_in(now + wait * 2),
            Some(Duration::ZERO),
            "a rebuild that is overdue is due now"
        );

        recovery.rebuilt();
        assert_eq!(recovery.retry_in(now), None);
    }
}
