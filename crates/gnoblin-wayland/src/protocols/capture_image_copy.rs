//! The capture rules behind `ext_image_copy_capture_v1`.
//!
//! The protocol's objects live in `gnoblin-wayland-ext-image-copy-capture-v1`, which asks the compositor for each
//! answer through its `Host` trait; `glue/ext_image_copy_capture_v1.rs` forwards to the methods here. A session is
//! opened for an [`ImageCaptureSource`](smithay::wayland::image_capture_source) and each frame is answered from the
//! shared pixel path in [`capture_shared`](super::capture_shared). Its refusals map onto the protocol's failure
//! reasons here.
//!
//! # Shared memory and GPU buffers
//!
//! A session always offers `wl_shm` (`argb8888`, `xrgb8888`). It also offers `dma_buf`, with the render node and the
//! format and modifier pairs, when the backend can write the target into a client's GPU buffer
//! ([`Capabilities::capture`](gnoblin_backend::Capabilities::capture), and `Capabilities::pictures` for a View): a
//! software session and a session with no GPU offer shared memory only, and a client that needs a GPU buffer finds
//! none offered. A frame into shared memory is copied when the request arrives. A frame into a GPU buffer is queued,
//! and the loop makes the copy where the renderer is: see [`capture_shared`](super::capture_shared) and
//! `capture_dmabuf`.
//!
//! # Failure modes
//!
//! 1. **A GPU buffer is accepted when none was offered.** The frame is refused `buffer_constraints` before the
//!    compositor sees it: `a_gpu_buffer_is_refused_when_none_was_offered` in `tests/dmabuf_capture.rs`.
//! 2. **The session lock does not stop a GPU capture.** The lock is applied when the copy is made, so a request that
//!    arrived before the lock is refused after it: `a_gpu_capture_requested_before_the_lock_is_refused_after_it`.
//! 3. **A destroyed frame is copied into.** The queued copy is dropped and its claim released:
//!    `a_destroyed_frame_is_not_copied_into`.

use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_shm;
use smithay::wayland::dmabuf::get_dmabuf;
use smithay::wayland::image_capture_source::ImageCaptureSource;

use gnoblin_capture::{
    BufferId, CaptureOutcome, Format, PixelFormat, Refusal, Session as CaptureSession, SessionId, Stop, Target,
};
use gnoblin_lock::CaptureStream;
use gnoblin_types::{ClientId, OutputId, Point, Tick};

use super::{CapturePixels, SessionKey, key_of};
use crate::State;
use gnoblin_wayland_protocols::ext_image_copy_capture_v1::{
    BufferConstraints, FailureReason, ImageCopyFrame, ImageCopyFrameRef, ImageCopySession, ImageCopySessionRef,
};

use crate::log;

impl State {
    /// The constraints a new session of `source` must announce, or `None` when it may not capture at all.
    pub(crate) fn image_copy_constraints(&mut self, source: &ImageCaptureSource) -> Option<BufferConstraints> {
        // Refused during the lock before any geometry reaches the client: a session that
        // cannot capture must not even learn how big its target is.
        if !self.capture_allowed() {
            return None;
        }
        let target = self.capture.target_of(source)?;
        self.buffer_constraints(target)
    }

    /// The constraints a session of `target` has now: its size, the shared-memory formats and, for a target the backend can
    /// write into a client's GPU buffer, the `dma_buf` ones. `None` for a target that is not there.
    fn buffer_constraints(&self, target: Target) -> Option<BufferConstraints> {
        let bounds = self.capture_bounds(target)?;
        Some(BufferConstraints {
            size: bounds.size(),
            shm: vec![wl_shm::Format::Argb8888, wl_shm::Format::Xrgb8888],
            // Offered only for a target the backend can write into a client's GPU buffer.
            dma: self.dmabuf_constraints_for(target),
        })
    }

    /// Announces the new size of a window to the sessions that capture it. A window's picture is its extent, and the
    /// extent changes with what the window draws: a popup opens, a frame is laid out, the client draws a shadow. A session
    /// keeps the size it was told, so one that was not told again would read the part of the picture that fits it, and a
    /// frame a client had asked for at the old size fails with `buffer_constraints`, as the protocol has it. Called once
    /// per turn, before the turn's frames are answered.
    pub(crate) fn follow_window_sizes(&mut self) {
        let targets = self.capture_targets();
        let resized: Vec<(SessionId, Target, Format, gnoblin_types::Size)> = self
            .capture
            .sessions
            .iter()
            .filter_map(|held| {
                let id = key_of(held.user_data())?;
                let session = self.capture.table.get(id)?;
                let target = session.target();
                if !matches!(target, Target::Window(_)) {
                    return None;
                }
                let size = targets.bounds(target)?.size();
                let format = session.format();
                (size != format.size()).then_some((id, target, format, size))
            })
            .collect();
        for (id, target, format, size) in resized {
            let Some(new) = Format::new(size, size.width.saturating_mul(4), format.pixel()) else {
                continue;
            };
            self.capture.table.reformat(id, new);
            let Some(constraints) = self.buffer_constraints(target) else {
                continue;
            };
            if let Some(held) = self
                .capture
                .sessions
                .iter()
                .find(|held| key_of(held.user_data()) == Some(id))
            {
                held.update_constraints(constraints);
            }
        }
    }

    /// Opens the capture session a client made.
    pub(crate) fn image_copy_new_session(&mut self, session: ImageCopySession) {
        let Some(target) = self.capture.target_of(&session.source()) else {
            log::warn!(area = "capture", "a session names a source this session does not know");
            return;
        };
        let Some(bounds) = self.capture_bounds(target) else {
            return;
        };
        let Some(format) = Format::new(bounds.size(), bounds.width.saturating_mul(4), PixelFormat::Argb8888) else {
            return;
        };
        let owner = session
            .client()
            .map_or_else(ClientId::default, |client| self.capture.owner(&client.id()));
        let id = self.capture.table.open(owner, target, CaptureStream::Requested, format);
        session.user_data().insert_if_missing(|| SessionKey(id));
        self.capture.sessions.push(session);
        log::debug!(area = "capture", %target, session = %id, "session opened");
        self.publish();
    }

    /// Answers a client's request for one frame: a frame into shared memory now, a frame into a GPU buffer when
    /// the loop next draws.
    pub(crate) fn image_copy_frame(&mut self, session: &ImageCopySessionRef, frame: ImageCopyFrame) {
        let Some(id) = key_of(session.user_data()) else {
            frame.fail(FailureReason::Stopped);
            return;
        };
        let Some(buffer) = frame.buffer() else {
            frame.fail(FailureReason::BufferConstraints);
            return;
        };
        let tick = self.capture.tick;
        // The answer is the lock's, read at the copy: the embargo is applied at the frame, not at the session.
        let entry = self.capture.table.get(id);
        let stream = entry.map_or(CaptureStream::Requested, CaptureSession::stream);
        let target = entry.map_or(Target::Output(OutputId::default()), CaptureSession::target);
        let buffer_id = BufferId::new(u64::from(buffer.id().protocol_id()));
        let claim = match self.capture.table.request(id, buffer_id, tick) {
            Ok(claim) => claim,
            Err(refusal) => {
                log::debug!(
                    area = "capture",
                    reason = refusal.as_str(),
                    "the frame could not be claimed"
                );
                frame.fail(failure_reason(refusal));
                return;
            }
        };
        if let Ok(dmabuf) = get_dmabuf(&buffer) {
            // A GPU buffer is written where the renderer is, which is not here: the loop makes the copy.
            let dmabuf = dmabuf.clone();
            self.queue_image_copy(id, claim, frame, dmabuf);
            return;
        }
        if self.picture_awaits_readback(target) {
            // A View drawn on the GPU has no picture on the CPU yet, and a window that was just asked for has none at
            // all: the loop draws or reads it at the end of this turn and answers the frame then.
            self.queue_view_copy(id, claim, frame);
            return;
        }
        let capture = self.lock_capture(stream);
        let targets = self.capture_targets();
        let mut source = CapturePixels {
            targets,
            frames: &self.capture.pixels,
            buffer,
            offset: Point::new(0, 0),
            // This protocol has no cursor option, so its frames never carry the cursor.
            with_cursor: false,
            shown: None,
        };
        // The presentation time is the frame the pixels came out of, not the tick the client asked on: those are
        // the same tick only by accident.
        let presented = source.presented(target).unwrap_or(tick);
        let outcome = self.capture.table.capture(claim, tick, capture, &mut source);
        self.complete_image_copy(id, frame, outcome, presented);
    }

    /// Tells a client how its frame ended, and stops a session that can never produce another.
    pub(crate) fn complete_image_copy(
        &mut self,
        id: SessionId,
        frame: ImageCopyFrame,
        outcome: CaptureOutcome,
        presented: Tick,
    ) {
        match outcome {
            CaptureOutcome::Copied(report) => {
                frame.success(&report.damage, std::time::Duration::from_millis(presented.get()));
            }
            CaptureOutcome::Refused(refusal) => {
                frame.fail(failure_reason(refusal));
                if matches!(refusal, Refusal::Locked | Refusal::Stopped(_) | Refusal::TargetGone) {
                    // The session can never produce another frame, so the client is told
                    // `stopped` in the same turn rather than waiting for the next one.
                    let reason = match refusal {
                        Refusal::TargetGone => Stop::TargetGone,
                        _ => Stop::Embargoed,
                    };
                    self.capture.stop(id, reason);
                }
            }
        }
    }

    /// A client destroyed a frame object: a copy still queued for it is dropped.
    pub(crate) fn image_copy_frame_aborted(&mut self, frame: &ImageCopyFrameRef) {
        if !self.abort_view_copy(frame) {
            self.abort_image_copy(frame);
        }
    }

    /// A client destroyed a session object.
    pub(crate) fn image_copy_session_destroyed(&mut self, session: ImageCopySessionRef) {
        if let Some(id) = key_of(session.user_data()) {
            self.capture.table.close(id);
            log::debug!(area = "capture", session = %id, "session closed");
        }
        self.capture.sessions.retain(|held| *held != session);
        self.publish();
    }
}

/// The protocol's failure reason for a refusal.
fn failure_reason(refusal: Refusal) -> FailureReason {
    match refusal {
        Refusal::Locked | Refusal::Stopped(_) | Refusal::Closed | Refusal::TargetGone => FailureReason::Stopped,
        // A claim is stale when the shape the session negotiated was replaced after the frame asked for it.
        Refusal::Stale => FailureReason::BufferConstraints,
        Refusal::Source | Refusal::Paced | Refusal::Busy => FailureReason::Unknown,
    }
}
