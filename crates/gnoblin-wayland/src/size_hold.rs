//! A window's new size waits for the pictures of the nodes that follow its size, so a frame never shows the window at a size its
//! frame was not painted for.
//!
//! A plugin that draws a frame round a window (a titlebar laid out for the window's width) learns of a new size from the batch
//! that follows the frame in which the size was written, and paints the picture for it in a turn of its own. The client, sent
//! the size in that frame, answers a frame later, and a picture that came after it was shown stretched, or not at all. So the
//! configure that carries a size the plugin wrote is kept while a node of the window that follows its size and is painted for it
//! (`pin` and `repaint_on_resize`, see `gnoblin-backend`'s `compose/pins.rs`) has not a picture of that size. It goes out in the
//! first frame whose tree work finds every such picture there, or when [`SIZE_HOLD`] has passed since the size was written, and
//! the window then shows the size with the picture it has.
//!
//! The sizes a window is written while it waits queue in the order they were written, and the latest of them whose pictures are
//! there goes out (the plugin paints some sizes of a quick motion, and not each). A motion that writes a size every frame is
//! delayed by the plugin's answer, a few frames, and keeps its pace.
//!
//! The position of the window is not held: a move is drawn at once, and the frame round the window moves with it. An X11 window's
//! configure is one rectangle, so a move that comes while its size waits goes out with the size.
//!
//! Wayland toplevels and X11 windows are held the same way: the compositor's one rule for a window's size does not depend on the
//! protocol the window speaks.
//!
//! # Failure modes
//!
//! 1. **The plugin paints no picture for a size.** The window waits [`SIZE_HOLD`] and shows the size, as the plugin's own
//!    picture is not what the window waits for in the end; the compositor logs that it did, with the window and the size.
//!    Covered by gnoblin-bin's `pinned_frames::a_window_shows_its_new_size_when_the_plugin_paints_no_picture_for_it_in_time`, and
//!    for an X11 window by `pinned_frames::an_x11_window_shows_its_new_size_when_the_plugin_paints_no_picture_for_it_in_time`.
//! 2. **No node waits any more.** A node hidden or taken away while a size waits ends the wait: the next configure the window
//!    gets goes out at once and the queue is dropped.
//! 3. **The window closes or unmaps while it waits.** Its queue goes with it ([`State::forget_size_holds`]).
//! 4. **The plugin host lets go of the tree.** Nothing holds the pictures any more, so every window's wait ends in the next
//!    frame.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use gnoblin_types::WindowId;
use smithay::wayland::shell::xdg::ToplevelSurface;

use crate::log;
use crate::state::State;

/// How long a size waits for the pictures of its window's frame: three frames at 60 Hz. A plugin answers a size in two or three
/// frames; one that takes longer is shown the size with the pictures it has.
pub(crate) const SIZE_HOLD: Duration = Duration::from_millis(50);

/// One size a window waits to be told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Waiting {
    /// The size the plugin wrote, `(width, height)`.
    size: (u32, u32),
    /// When the wait is over, whatever the pictures say.
    until: Instant,
}

/// The windows whose configures wait for pictures, with the sizes each waits to be told, oldest first.
#[derive(Debug, Default)]
pub(crate) struct SizeHolds {
    windows: BTreeMap<WindowId, VecDeque<Waiting>>,
}

impl SizeHolds {
    /// How long until the earliest wait is over, or `None` when no window waits. Never zero: a wait that is over is finished by
    /// the turn it wakes, and a turn that does not finish it is not turned again at once.
    pub(crate) fn wake(&self, now: Instant) -> Option<Duration> {
        self.windows
            .values()
            .flatten()
            .map(|waiting| {
                waiting
                    .until
                    .saturating_duration_since(now)
                    .max(Duration::from_millis(1))
            })
            .min()
    }
}

/// The size a toplevel's pending state names, if it names one.
pub(crate) fn pending_size(toplevel: &ToplevelSurface) -> Option<(u32, u32)> {
    let size = toplevel.with_pending_state(|pending| pending.size)?;
    Some((u32::try_from(size.w).ok()?, u32::try_from(size.h).ok()?))
}

impl State {
    /// Whether the configure that tells `window` the size `size` is kept for the pictures of its frame: the window has a node
    /// that waits for a picture of its size, and `size` is not what the toplevel was last told (`pending`). A kept size is
    /// queued; the configure goes out in [`Self::release_size_holds`]. False when the configure goes out now.
    pub(crate) fn hold_size_for_pictures(
        &mut self,
        window: WindowId,
        size: Option<(u32, u32)>,
        pending: Option<(u32, u32)>,
    ) -> bool {
        let Some(size) = size else {
            return false;
        };
        let waits = self.composer.holder_attached()
            && !self.configures_held(window)
            && self.composer.window_waits_for_pictures(window);
        let queue = self.size_holds.windows.entry(window).or_default();
        if !waits {
            // Nothing waits for a picture any more, or the plugin lost the tree: a size that was waiting is told now with the one
            // that came.
            self.size_holds.windows.remove(&window);
            return false;
        }
        let last = queue.back().map(|waiting| waiting.size).or(pending);
        if last == Some(size) {
            // Told, or waiting to be: the state that comes with it follows at its turn.
            return !queue.is_empty();
        }
        queue.push_back(Waiting {
            size,
            until: Instant::now() + SIZE_HOLD,
        });
        log::debug!(
            area = "window",
            %window,
            ?size,
            waiting = queue.len(),
            "a new size waits for the pictures of the window's frame"
        );
        true
    }

    /// Sends each window the configure of the latest size whose pictures are there, or whose wait is over, and drops the sizes
    /// before it. Returns whether any was sent.
    pub(crate) fn release_size_holds(&mut self) -> bool {
        if self.size_holds.windows.is_empty() {
            return false;
        }
        let now = Instant::now();
        let holding = self.composer.holder_attached();
        let windows: Vec<WindowId> = self.size_holds.windows.keys().copied().collect();
        let mut sent = false;
        for window in windows {
            let Some(queue) = self.size_holds.windows.get_mut(&window) else {
                continue;
            };
            // The latest size that can go: its pictures are there, or its wait is over. Sizes after it keep waiting.
            let mut chosen: Option<(usize, bool)> = None;
            for (at, waiting) in queue.iter().enumerate() {
                let fits = !holding || self.composer.pictures_fit(window, waiting.size);
                if fits || waiting.until <= now {
                    chosen = Some((at, fits));
                }
            }
            let Some((at, fits)) = chosen else {
                continue;
            };
            let waited = queue.drain(..=at).next_back().expect("the chosen size is in the queue");
            if queue.is_empty() {
                self.size_holds.windows.remove(&window);
            }
            if !fits {
                log::info!(
                    area = "window",
                    %window,
                    size = ?waited.size,
                    waited_ms = SIZE_HOLD.as_millis(),
                    "the plugin painted no picture of the window's new size in time; the window shows the size anyway"
                );
            }
            self.configure_from_node_sized(window, Some(waited.size));
            sent = true;
        }
        sent
    }

    /// A window that unmapped or closed waits for nothing.
    pub(crate) fn forget_size_holds(&mut self, window: WindowId) {
        self.size_holds.windows.remove(&window);
    }
}
