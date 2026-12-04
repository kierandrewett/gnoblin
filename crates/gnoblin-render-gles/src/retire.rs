//! How far the GPU has got through the frames the GLES renderers drew: what explicit sync holds a client's release
//! point against (`wp_linux_drm_syncobj_v1`).
//!
//! Every frame a [`Gles`](crate::Gles) composes is numbered from one count the whole process shares, and an EGL fence
//! (`EGL_KHR_fence_sync`) put after its commands says when the GPU has finished it. [`frames_retired`] answers how many
//! frames were submitted and the highest number below which every frame has finished. The count is the process's and
//! not a renderer's because a session's outputs each have a context and the host asks one renderer for the whole
//! device: a buffer two outputs drew is free only when both of their frames are over, and one count orders both.
//!
//! # Failure modes
//!
//! 1. **A release point signals while the GPU may still read the buffer.** A frame is retired only when its own fence
//!    and every earlier one have signalled (`a_frame_is_retired_only_when_every_earlier_frame_is`); a frame whose
//!    fence could not be made is waited for with `glFinish` before it is counted, so it is retired when it is
//!    submitted and never early.
//! 2. **A release point never signals.** A frame with no fence is never left pending, and the oldest unsignalled
//!    fence is asked again on every call (`a_drawn_frame_retires_on_the_gpu`, which runs on the machine's driver).
//! 3. **The protocol is offered on a context that cannot fence.** [`Gles::fences`](crate::Gles::fences) is whether
//!    the display has `EGL_KHR_fence_sync`; a host offers explicit sync only then.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use smithay::backend::egl::fence::EGLFence;

/// How many frames the process's GLES renderers have submitted, and how many of those the GPU has finished.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameProgress {
    /// Frames submitted, counted from one.
    pub submitted: u64,
    /// The highest frame number at or below which every frame has finished.
    pub retired: u64,
}

/// Something that says whether the GPU has passed it: an EGL fence, or a stand-in in a test.
trait Signal {
    fn signalled(&self) -> bool;
}

impl Signal for EGLFence {
    fn signalled(&self) -> bool {
        // A zero timeout asks without waiting; no flush, because the frame's submit already flushed. A fence the driver
        // can no longer answer for (a lost context) has no GPU left that could read a buffer, so it counts as passed.
        !matches!(self.client_wait(Some(Duration::ZERO), false), Ok(false))
    }
}

/// The frames submitted and the fences not yet seen signalled, oldest first.
struct FrameLog<F> {
    submitted: u64,
    retired: u64,
    pending: VecDeque<(u64, F)>,
}

impl<F: Signal> FrameLog<F> {
    const fn new() -> Self {
        Self {
            submitted: 0,
            retired: 0,
            pending: VecDeque::new(),
        }
    }

    /// Numbers a frame just submitted; `fence` is put after its commands, or `None` for a frame the caller has already
    /// waited for.
    fn submit(&mut self, fence: Option<F>) -> u64 {
        self.submitted += 1;
        match fence {
            Some(fence) => self.pending.push_back((self.submitted, fence)),
            None if self.pending.is_empty() => self.retired = self.submitted,
            // The frame is over but an earlier one may not be: it retires with the next signalled fence after it.
            None => {}
        }
        self.submitted
    }

    /// Takes off every signalled fence from the oldest on, and answers how far the frames have got.
    fn progress(&mut self) -> FrameProgress {
        while let Some((number, fence)) = self.pending.front() {
            if !fence.signalled() {
                break;
            }
            self.retired = *number;
            self.pending.pop_front();
        }
        if self.pending.is_empty() {
            self.retired = self.submitted;
        }
        FrameProgress {
            submitted: self.submitted,
            retired: self.retired,
        }
    }
}

/// The process's frame log.
static FRAMES: Mutex<FrameLog<EGLFence>> = Mutex::new(FrameLog::new());

/// Numbers a frame a renderer just submitted, with the fence after its commands or `None` once it has finished.
pub(crate) fn submit(fence: Option<EGLFence>) -> u64 {
    FRAMES.lock().unwrap_or_else(PoisonError::into_inner).submit(fence)
}

/// How far the GPU has got through every frame the process's GLES renderers drew.
#[must_use]
pub fn frames_retired() -> FrameProgress {
    FRAMES.lock().unwrap_or_else(PoisonError::into_inner).progress()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    /// A fence a test signals by hand.
    #[derive(Clone, Default)]
    struct Hand(Rc<Cell<bool>>);

    impl Signal for Hand {
        fn signalled(&self) -> bool {
            self.0.get()
        }
    }

    #[test]
    fn a_frame_is_retired_only_when_every_earlier_frame_is() {
        let mut log = FrameLog::new();
        let (first, second) = (Hand::default(), Hand::default());
        assert_eq!(log.submit(Some(first.clone())), 1);
        assert_eq!(log.submit(Some(second.clone())), 2);
        assert_eq!(
            log.progress(),
            FrameProgress {
                submitted: 2,
                retired: 0
            }
        );
        second.0.set(true);
        assert_eq!(
            log.progress(),
            FrameProgress {
                submitted: 2,
                retired: 0
            },
            "the second frame is done but the first may still read a buffer"
        );
        first.0.set(true);
        assert_eq!(
            log.progress(),
            FrameProgress {
                submitted: 2,
                retired: 2
            }
        );
    }

    #[test]
    fn a_frame_without_a_fence_waits_for_the_frames_before_it() {
        let mut log = FrameLog::new();
        assert_eq!(log.submit(None::<Hand>), 1);
        assert_eq!(log.progress().retired, 1, "a frame waited for is retired at once");
        let first = Hand::default();
        log.submit(Some(first.clone()));
        log.submit(None);
        assert_eq!(
            log.progress(),
            FrameProgress {
                submitted: 3,
                retired: 1
            }
        );
        first.0.set(true);
        assert_eq!(
            log.progress(),
            FrameProgress {
                submitted: 3,
                retired: 3
            }
        );
    }

    #[test]
    fn a_drawn_frame_retires_on_the_gpu() {
        use gnoblin_render_frame::frame::{Layer, OutputFrame, Solid};
        use gnoblin_types::{Color, Rect, Scale, Size};

        let mut gles = match crate::Gles::new(Size::new(8, 8)) {
            Ok(gles) => gles,
            Err(error) => {
                println!("skipping the GLES test: {error} (no surfaceless EGL context on this machine)");
                return;
            }
        };
        let mut frame = OutputFrame::new();
        frame.push_damage(Rect::new(0, 0, 8, 8));
        frame.push_layer(Layer::Solid(Solid::new(Rect::new(0, 0, 8, 8), Color::WHITE)));
        let before = frames_retired().submitted;
        gles.draw(&frame, Scale::IDENTITY).expect("drawn");
        let after = frames_retired();
        assert!(
            after.submitted > before,
            "the frame is counted: {before} then {after:?}"
        );
        // Other tests draw on other threads; this frame's number is at most `after.submitted`.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while frames_retired().retired < after.submitted {
            assert!(
                std::time::Instant::now() < deadline,
                "the GPU never finished the frame: {:?}",
                frames_retired()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
