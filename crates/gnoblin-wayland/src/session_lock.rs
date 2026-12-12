//! XML protocol `ext_session_lock_v1` (`<protocol name="ext_session_lock_v1">`); interfaces served: `ext_session_lock_v1`.
//!
//! `ext_session_lock_v1`: the lock request, the cover and the embargo.
//!
//! The protocol is translated here and decided in `gnoblin-lock`: a request becomes
//! [`gnoblin_lock::Event::LockRequested`], and the effects that come back are what
//! this module performs — hold the client's confirmation until the cover is proven,
//! send `locked` once, refuse a second locker, keep the cover when the locker goes
//! away, and take it down only for the owner's own unlock.
//!
//! ## What "covered" means in this slice
//!
//! The renderer draws the cover: `cover_frame` sets each output's background to the
//! cover colour and draws over it only the owner's lock surface on that output, so a
//! covered window is not drawn even in the frame that proves the cover. A lock surface
//! is the one thing a locker may show; it is sized to the output and drawn from the
//! buffer it committed. What the lock requires is a **presented**
//! cover, not only a drawn one: [`crate::State`] arms a barrier with a generation, and a
//! frame presented on an output echoes that generation back as
//! [`gnoblin_lock::Event::CoverPresented`]. Only when every output of the layout has
//! echoed the current generation may `locked` be sent, so a frame presented before the
//! barrier was armed cannot prove anything.
//!
//! ## Failure modes first
//!
//! The plan's card and `gnoblin-lock`'s own list name these; each is a test in `tests/session_lock.rs` unless it says
//! otherwise.
//!
//! 1. **`locked` is sent before a frame proved the cover.** The confirmation is held
//!    from `lock` until the barrier proves, so withholding the backend's presents
//!    leaves the client unannounced: `locked_waits_for_a_presented_cover`.
//! 2. **A second locker takes the lock from the first, or a refusal cancels a lock
//!    the client already holds.** The first request owns the lock and every later
//!    one is answered with `finished`: `a_second_locker_is_refused_with_finished`.
//!    A refusal answers one request and no more, so a client that asks twice loses
//!    only the second: `a_second_request_from_the_same_client_is_refused_alone`.
//! 3. **A covered client keeps receiving input.** Every input path asks the lock
//!    first, so keys and pointer events reach the owner's lock surface or nothing:
//!    `a_covered_client_receives_no_input` and
//!    `an_unmapped_lock_surface_receives_no_input`.
//! 4. **A locker that dies unlocks the session.** Its disappearance is noticed on
//!    the next loop turn and keeps the cover and the embargo:
//!    `a_locker_crash_keeps_the_cover` and `a_locker_crash_before_locked_keeps_the_cover`.
//! 5. **A replacement locker inherits the old proof.** A takeover restarts the
//!    barrier, so the replacement waits for its own presented cover:
//!    `a_takeover_waits_for_a_fresh_cover`.
//! 6. **Every output removed while locked reveals the desktop.** With no output to
//!    present on, the lock drops to the covered failure state and stays embargoed:
//!    `removing_every_output_keeps_the_cover`.
//! 7. **A hotplugged output shows the desktop, or admits input early.** A layout
//!    change restarts the barrier and reconfigures the owner's surfaces:
//!    `a_hotplugged_output_is_covered_before_it_shows_anything`.
//! 8. **Unlock leaves the session without focus.** The reveal restores the window
//!    the window manager had focused: `unlock_restores_the_previous_focus`.
//!
//! 9. **A locker gives up before `locked` and the session stays coverable.** It
//!    destroys its lock object; the backend destroys the object with the request, so
//!    the next loop turn sees a lock that is gone, keeps the cover and lets a
//!    replacement in: `abandoning_before_locked_keeps_the_cover`.
//! 10. **An output that changes size while covered keeps its old frame, or shows a lock
//!     surface made for the old size.** The lock state machine hears only the set of
//!     outputs, so a mode change on a real monitor (or a resized nested window) is noticed
//!     here: the cover is repainted at the new size on the next frame, the owner's
//!     surfaces get a configure for it, and until the owner commits for that size the
//!     output shows the bare cover: `a_resized_output_is_covered_at_its_new_size`.
//!
//! One mode stays with the slice that owns it: a configuration reload that withdraws
//! the global ([`gnoblin_lock::Event::ProtocolDisabled`], config slice). The reason
//! a destroyed lock object records is `LockerDied` rather than `LockerAbandoned`,
//! because a destroyed object and a closed connection are the same thing from here.
//!
//! ## Capture and clipboard
//!
//! No capture or selection global exists in this slice, so the embargo is exposed
//! rather than performed: [`crate::State::capture`] answers what a capture path may
//! return, [`crate::State::capture_allowed`] whether it may run at all, and
//! [`crate::State::selection_allowed`] whether the selection may be reached. The
//! capture lane must call them; a stream that is granted before the lock sees the
//! lock scene once it is presented and no frames before that.

use std::collections::{HashMap, VecDeque};

use smithay::output::Output as SmithayOutput;
use smithay::reexports::wayland_protocols::ext::session_lock::v1::server::ext_session_lock_v1::ExtSessionLockV1;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::backend::ClientId as WaylandClientId;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Size};
use smithay::wayland::session_lock::{
    LockSurface, LockSurfaceConfigure, SessionLockHandler, SessionLockManagerState, SessionLocker,
};

use gnoblin_lock::{
    Capture, CaptureStream, Delivery, Effect as LockEffect, Event as LockEvent, InputSource, Lock, RejectReason,
    State as LockState, Subject,
};
use gnoblin_render::Effects;
use gnoblin_render_frame::frame::{Layer, OutputFrame, Surface};
use gnoblin_types::{ClientId, Color, OutputId, Rect};

use crate::State;
use crate::lock_auth::AuthDone;
use gnoblin_render::transaction::TreeCall;

use crate::log;

/// The colour of the cover: opaque black, so nothing under it can be read through.
const COVER: Color = Color::BLACK;

/// One lock request that is waiting for the cover to be proven.
///
/// The confirmation is what Smithay holds the request open with: dropping it sends
/// `finished`, and [`SessionLocker::lock`] sends `locked`. Holding it here is what
/// keeps the two events in the order the protocol requires.
struct ExtSessionLockV1PendingLock {
    /// The requesting connection, as the lock state machine names it.
    locker: ClientId,
    /// The lock object, kept to notice the connection going away.
    object: ExtSessionLockV1,
    /// Smithay's confirmation, dropped on a refusal and consumed by `locked`.
    confirmation: SessionLocker,
}

/// One lock surface the owner created for an output.
struct ExtSessionLockV1LockSurfaceEntry {
    /// The connection that owns the lock.
    locker: ClientId,
    /// The output it covers.
    output: OutputId,
    /// The protocol object, which is also what a configure is sent through.
    surface: LockSurface,
    /// Whether the client has committed a buffer, which is what makes the surface
    /// a destination for input.
    mapped: bool,
}

/// The presentation barrier: the generation a covering frame must carry, and the
/// outputs that have not presented it yet.
struct ExtSessionLockV1Barrier {
    /// The generation [`LockEvent::CoverPresented`] must echo.
    generation: u64,
    /// Outputs still owing a frame for it.
    pending: Vec<OutputId>,
}

/// The locker the compositor's own `lock` method takes. Protocol identities count up
/// from zero, so the largest value is never one of them.
pub(crate) fn internal_locker() -> ClientId {
    ClientId::new(u64::MAX)
}

/// The per-lock bookkeeping: held confirmations, lock surfaces, the barrier and the
/// client identities this session handed out.
///
/// It is one value so the compositor's own fields stay a short list, and so a
/// reader can see the whole of the protocol's state in one place.
#[derive(Default)]
pub(crate) struct ExtSessionLockV1Tables {
    /// Requests waiting for the barrier, in arrival order.
    pending: Vec<ExtSessionLockV1PendingLock>,
    /// The lock object of the owner, kept to notice its connection going away.
    owner: Option<ExtSessionLockV1>,
    /// Every lock surface, one entry per owner and output.
    surfaces: Vec<ExtSessionLockV1LockSurfaceEntry>,
    /// The armed barrier, while some output still owes a covering frame.
    barrier: Option<ExtSessionLockV1Barrier>,
    /// The generation of the cover the scene is showing.
    cover_generation: u64,
    /// The last cover generation each output was painted for, so an idle covered
    /// session draws nothing and a new generation repaints every output once.
    painted: HashMap<OutputId, u64>,
    /// Each output's logical size when the layout was last reported, so a mode change that keeps the set of
    /// outputs is still seen: the lock state machine hears only the set.
    sizes: HashMap<OutputId, Size<u32, Logical>>,
    /// The identity this session gave each connection, so one locker is one
    /// subject across every request it makes.
    clients: HashMap<WaylandClientId, ClientId>,
    /// The next connection identity.
    next_client: u64,
}

impl ExtSessionLockV1Tables {
    /// Makes every output's cover be described again on its next frame, because something drawn over it changed.
    pub(crate) fn forget_painted(&mut self) {
        self.painted.clear();
    }
}

impl SessionLockHandler for State {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.session_lock_state
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        // A request can arrive in the same dispatch as the previous owner's death. The
        // cover is decided after that death is noticed, so a takeover is not refused
        // for an owner that is already gone.
        self.poll_lock();
        let Some(locker) = self.lock_client(confirmation.ext_session_lock()) else {
            // The connection is gone already, so the only true answer is `finished`,
            // which dropping the confirmation sends.
            drop(confirmation);
            return;
        };
        let object = confirmation.ext_session_lock().clone();
        self.lock_tables.pending.push(ExtSessionLockV1PendingLock {
            locker,
            object,
            confirmation,
        });
        let effects = self.lock.apply(LockEvent::LockRequested { locker });
        self.apply_lock(effects);
    }

    fn unlock(&mut self) {
        // Smithay has already checked that this request came from the owner's lock
        // object and that the lock is `Locked`; the state machine answers with the
        // reveal or with nothing.
        let Some(locker) = self.lock.locker() else {
            log::warn!(area = "lock", "an unlock arrived with no owner; the cover stays");
            return;
        };
        let effects = self.lock.apply(LockEvent::UnlockRequested { locker });
        self.apply_lock(effects);
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        let Some(locker) = self.lock_client(surface.ext_session_lock()) else {
            return;
        };
        let Some(target) = self.lock_output(&output) else {
            // A lock surface for an output this session does not drive cannot be
            // configured, so it is not tracked and never receives input. The cover
            // stays up regardless, so nothing is exposed by ignoring it.
            log::warn!(area = "lock", "a lock surface names an output that is not connected");
            return;
        };
        let Some(size) = self.output_size(target) else {
            return;
        };
        // The configure is what the client acknowledges before its first buffer, so
        // it carries the output's whole logical size.
        surface.with_pending_state(|state| state.size = Some(size));
        surface.send_configure();
        log::debug!(area = "lock", ?locker, %target, "lock surface created");
        self.lock_tables.surfaces.push(ExtSessionLockV1LockSurfaceEntry {
            locker,
            output: target,
            surface,
            mapped: false,
        });
    }

    fn ack_configure(&mut self, surface: WlSurface, configure: LockSurfaceConfigure) {
        // Nothing waits on the acknowledgement: the client's commit is what says the
        // surface has content, and that is what moves input onto it.
        log::debug!(area = "lock", serial = ?configure.serial,
            surface = ?surface.id(),
            "configure acknowledged"
        );
    }
}

impl State {
    /// The session lock policy, for a caller that reads what it guarantees.
    #[must_use]
    pub fn lock(&self) -> &Lock {
        &self.lock
    }

    /// Where the session lock is.
    #[must_use]
    pub fn lock_state(&self) -> LockState {
        self.lock.state()
    }

    /// What a capture path may return right now.
    ///
    /// A path holding no grant is refused throughout a lock; a granted stream sees
    /// the lock scene only from `Locked`, and the lock scene is never the desktop
    /// underneath it.
    #[must_use]
    pub fn capture(&self, stream: CaptureStream) -> Capture {
        self.lock.capture(stream)
    }

    /// Whether a capture path may produce frames at all.
    ///
    /// This is the embargo the lock announced, not a second opinion: a capture path
    /// that cannot see the difference between the lock scene and the desktop must
    /// refuse while this is false.
    #[must_use]
    pub fn capture_allowed(&self) -> bool {
        !self.lock_embargo.capture
    }

    /// Whether the selection may be read or written, or a drag source used.
    #[must_use]
    pub fn selection_allowed(&self) -> bool {
        !self.lock_embargo.clipboard
    }

    /// Applies the effects the lock returned, in the order it returned them.
    pub(crate) fn apply_lock(&mut self, effects: Vec<LockEffect>) {
        let mut queue: VecDeque<LockEffect> = effects.into();
        while let Some(effect) = queue.pop_front() {
            match effect {
                LockEffect::Cover { generation } => {
                    log::debug!(area = "lock", generation, "the cover is up");
                    self.lock_tables.cover_generation = generation;
                    // Nothing a client captured survives the cover: a pointer lock and a
                    // shortcut inhibitor are both claims on the session's input, and the
                    // lock screen owns that input from here.
                    self.cover_raised();
                }
                LockEffect::AwaitPresentation { generation, outputs } => {
                    log::debug!(area = "lock", generation, ?outputs, "waiting for a covering frame");
                    self.lock_tables.barrier = Some(ExtSessionLockV1Barrier {
                        generation,
                        pending: outputs,
                    });
                }
                LockEffect::SendLocked { locker } => self.send_locked(locker),
                LockEffect::Reject { locker, reason } => self.refuse(locker, reason),
                LockEffect::ConfigureLockSurfaces { locker, outputs } => {
                    self.configure_lock_surfaces(locker, &outputs);
                }
                LockEffect::Reveal => {
                    // Nothing else draws the desktop, so the reveal completes at once
                    // rather than waiting for a frame: the cover is gone from the next
                    // frame on. The embargo is released, not before, by the completion
                    // the state machine returns for it.
                    self.reveal();
                    queue.extend(self.lock.apply(LockEvent::RevealComplete));
                }
                LockEffect::KeepCovered { reason } => {
                    log::info!(
                        area = "lock",
                        reason = reason.as_str(),
                        "the cover stays and nothing is revealed"
                    );
                }
                LockEffect::Embargo(embargo) => {
                    log::debug!(area = "lock", ?embargo, "embargo changed");
                    self.lock_embargo = embargo;
                }
                LockEffect::Publish(published) => {
                    log::debug!(area = "lock", ?published, "published");
                }
            }
        }
        self.refresh_lock_focus();
        self.composer.set_lock_state(match self.lock.state() {
            LockState::Unlocked => "not-locked",
            LockState::Locking => "pending",
            // Unlocking and CoverFailed still cover the session and embargo it until
            // the reveal completes, so the plugin reads them as locked.
            LockState::Locked | LockState::Unlocking | LockState::CoverFailed => "locked",
        });
        self.publish();
    }

    /// Whether the session is locked by an owner that may be asked to unlock it: the only state in
    /// which a password check can unlock.
    pub(crate) fn lock_is_held(&self) -> bool {
        self.lock.state() == LockState::Locked && self.lock.locker().is_some()
    }

    /// Whether any lock is up or on its way up, whoever holds it: what the memory budget reads to keep every View of a
    /// locked session in place.
    pub(crate) fn lock_is_up(&self) -> bool {
        self.lock.state() != LockState::Unlocked
    }

    /// Starts the password checks the plugin asked for this frame. A refused check is answered at
    /// once; an accepted-to-run one answers when its worker finishes (see [`Self::finish_authentication`]).
    pub(crate) fn begin_authentications(&mut self, calls: Vec<TreeCall>) {
        for mut call in calls {
            let locked = self.lock_is_held();
            let now = self.lock_auth.now_ms();
            let password = std::mem::take(&mut call.text);
            if let Some(answer) = self.lock_auth.begin(call.token, password, locked, now) {
                self.tree.answer(answer.token, answer.result, answer.error);
            }
        }
    }

    /// Settles a finished password check: the plugin gets its answer, and the session unlocks only
    /// on an accepted check while it is still locked by its owner.
    pub(crate) fn finish_authentication(&mut self, done: AuthDone) {
        let locked = self.lock_is_held();
        let now = self.lock_auth.now_ms();
        let Some(settled) = self.lock_auth.finish(done, locked, now) else {
            return;
        };
        if settled.unlock
            && let Some(locker) = self.lock.locker()
        {
            let effects = self.lock.apply(LockEvent::UnlockRequested { locker });
            self.apply_lock(effects);
        }
        self.tree
            .answer(settled.answer.token, settled.answer.result, settled.answer.error);
    }

    /// Runs the `lock` calls the plugin or an observer made on the lock node: the compositor takes the
    /// session lock for itself. There is no answer; `state` is it. A lock already pending or held is
    /// left alone (the state machine refuses a second request), so the call is idempotent.
    pub(crate) fn run_lock_calls(&mut self, calls: &[TreeCall]) {
        for _ in calls {
            let effects = self.lock.apply(LockEvent::LockRequested {
                locker: internal_locker(),
            });
            self.apply_lock(effects);
        }
    }

    /// Notices everything that happened to a connection without a protocol request
    /// telling us, and keeps the cover for all of it.
    ///
    /// Called once per loop turn, because a client that dies sends no request: its
    /// resources go with the socket and the compositor has to look.
    pub(crate) fn poll_lock(&mut self) {
        let dead: Vec<ClientId> = self
            .lock_tables
            .pending
            .iter()
            .filter(|pending| !pending.object.is_alive())
            .map(|pending| pending.locker)
            .collect();
        for locker in dead {
            self.lock_tables.pending.retain(|pending| {
                if pending.locker == locker && !pending.object.is_alive() {
                    // Dropping the confirmation tells a connection that is already
                    // gone; it is the same refusal it would have received.
                    return false;
                }
                true
            });
            let effects = self.lock.apply(LockEvent::LockerGone { locker });
            self.apply_lock(effects);
        }

        let owner_gone = self.lock_tables.owner.as_ref().is_some_and(|object| !object.is_alive());
        if owner_gone {
            self.lock_tables.owner = None;
            if let Some(locker) = self.lock.locker() {
                let effects = self.lock.apply(LockEvent::LockerGone { locker });
                self.apply_lock(effects);
            }
        }

        self.forget_dead_lock_surfaces();
        self.release_dead_lock_screen();
    }

    /// Describes the opaque cover for `output`, instead of composing the desktop.
    ///
    /// One frame per output and cover generation: the generation is recorded as painted
    /// only when a frame carrying it reached the output, so a frame that could not be
    /// drawn is described again on the next turn instead of leaving the cover unproven.
    /// Once it is painted, an idle covered session draws nothing.
    /// The cover is the frame's background and nothing on top of it, so a covered
    /// window is not drawn even in the frame that proves the cover.
    pub(crate) fn cover_frame(&mut self, output: OutputId, frame: &mut OutputFrame) -> bool {
        let generation = self.lock_tables.cover_generation;
        if self.lock_tables.painted.get(&output) == Some(&generation) {
            return false;
        }
        let Some(rect) = self.output_rect(output) else {
            return false;
        };
        frame.clear();
        frame.set_background(COVER);
        frame.push_damage(Rect::new(0, 0, rect.width, rect.height));
        // The owner's lock surface is the one thing drawn over the cover. It is sized to
        // the output and cropped from its committed buffer, so an uncommitted or unmapped
        // surface leaves the bare cover, which is what an unmapped lock surface must show.
        // A surface whose buffer was made for another size (the output changed size and
        // the client has not committed for the new configure yet) is not drawn either:
        // the output shows the bare cover until the lock screen answers.
        if let Some(surface) = self.lock_surface_on(output)
            && surface.with_committed_state(|state| state.and_then(|state| state.size))
                == Some(Size::from((rect.width, rect.height)))
            && let Some((buffer, content)) = crate::state::committed_content(surface.wl_surface())
        {
            let surface = surface.wl_surface();
            frame.push_layer(Layer::Surface(Surface {
                source: crate::glue::wp_color_representation_v1::source_of(surface, buffer),
                src: content.src,
                dst: Rect::new(0, 0, rect.width, rect.height),
                transform: content.transform,
                opacity: 1.0,
                tint: Color::WHITE,
                corner_radius: 0.0,
                silhouette: None,
                effects: Effects::default(),
                model: None,
                // A capture must not read the lock screen's content either.
                secure: true,
                // The lock screen's pixels are drawn whole: they are untracked, so the layer has no key.
                content: None,
            }));
        }
        // The compositor's own lock has no lock surface. What the plugin drew for it (the nodes it parented under the
        // `lock` node, once it has engaged the lock) goes over the cover instead; with none, the cover is all there is.
        if self.lock.locker() == Some(internal_locker()) {
            self.composer.compose_lock_ui(output, frame);
        }
        true
    }

    /// The owner's first mapped lock surface on `output`, when there is one.
    fn lock_surface_on(&self, output: OutputId) -> Option<LockSurface> {
        let owner = self.lock.locker()?;
        self.lock_tables
            .surfaces
            .iter()
            .find(|entry| entry.locker == owner && entry.mapped && entry.output == output)
            .map(|entry| entry.surface.clone())
    }

    /// Every mapped lock surface the owner has, on every output. While the session is
    /// covered these are the only surfaces that get frame callbacks, because they are
    /// the only surfaces that are on screen.
    pub(crate) fn owner_mapped_lock_surfaces(&self) -> impl Iterator<Item = WlSurface> + '_ {
        let owner = self.lock.locker();
        self.lock_tables
            .surfaces
            .iter()
            .filter(move |entry| Some(entry.locker) == owner && entry.mapped)
            .map(|entry| entry.surface.wl_surface().clone())
    }

    /// Echoes a presented frame back to the barrier.
    ///
    /// The generation is the one the barrier was armed with, read at the moment the
    /// frame is presented, so a frame that was queued before the cover was raised
    /// carries an older generation and proves nothing.
    pub(crate) fn cover_presented(&mut self, output: OutputId) {
        if self.lock.state() != LockState::Unlocked {
            // The frame that just reached this output is the cover for the current
            // generation, so this output is painted until the generation changes.
            let generation = self.lock_tables.cover_generation;
            self.lock_tables.painted.insert(output, generation);
        }
        let Some(barrier) = self.lock_tables.barrier.as_mut() else {
            return;
        };
        let Some(index) = barrier.pending.iter().position(|owed| *owed == output) else {
            return;
        };
        barrier.pending.remove(index);
        let generation = barrier.generation;
        let proved = barrier.pending.is_empty();
        if proved {
            self.lock_tables.barrier = None;
        }
        let effects = self.lock.apply(LockEvent::CoverPresented { generation, output });
        self.apply_lock(effects);
    }

    /// Tells the lock that the layout is exactly this set, and repaints the cover of every
    /// output whose size changed while the session is covered.
    ///
    /// The state machine hears only the set, so a mode change that keeps it (a monitor
    /// switching resolution, a nested window resized) is handled here: the output's cover
    /// is drawn again at the new size on the next frame, without waiting for input, and the
    /// owner's lock surfaces on it are configured to the new size. Until the lock screen
    /// commits for that configure, the output shows the bare cover (see [`Self::cover_frame`]).
    pub(crate) fn report_outputs(&mut self) {
        let outputs = self.output_ids();
        let sizes: HashMap<OutputId, Size<u32, Logical>> = outputs
            .iter()
            .filter_map(|output| Some((*output, self.output_size(*output)?)))
            .collect();
        let resized: Vec<OutputId> = outputs
            .iter()
            .copied()
            .filter(|output| {
                matches!((self.lock_tables.sizes.get(output), sizes.get(output)), (Some(old), Some(new)) if old != new)
            })
            .collect();
        self.lock_tables.sizes = sizes;
        let effects = self.lock.apply(LockEvent::OutputsChanged { outputs });
        let configured = effects
            .iter()
            .any(|effect| matches!(effect, LockEffect::ConfigureLockSurfaces { .. }));
        self.apply_lock(effects);
        if resized.is_empty() || self.lock.state() == LockState::Unlocked {
            return;
        }
        log::debug!(area = "lock", ?resized, "covered outputs changed size");
        for output in &resized {
            self.lock_tables.painted.remove(output);
        }
        self.damage_outputs();
        // A changed set already configured every surface of the owner for the new layout.
        if !configured && let Some(owner) = self.lock.locker() {
            self.configure_lock_surfaces(owner, &resized);
        }
    }

    /// A surface committed: a lock surface with a buffer is a destination for input.
    pub(crate) fn lock_surface_committed(&mut self, surface: &WlSurface) {
        let Some(index) = self
            .lock_tables
            .surfaces
            .iter()
            .position(|entry| entry.surface.wl_surface() == surface)
        else {
            return;
        };
        let mapped = crate::state::has_buffer(surface);
        let Some(entry) = self.lock_tables.surfaces.get_mut(index) else {
            return;
        };
        let (locker, output) = (entry.locker, entry.output);
        let changed = entry.mapped != mapped;
        entry.mapped = mapped;
        // Every commit can carry a new buffer or crop, so the output is painted again even
        // when the mapping did not change; the frame that paints it is what answers a
        // frame callback on the lock surface.
        self.lock_tables.painted.remove(&output);
        self.damage_outputs();
        if !changed {
            return;
        }
        let event = if mapped {
            LockEvent::LockerSurfaceMapped { locker, output }
        } else {
            LockEvent::LockerSurfaceUnmapped { locker, output }
        };
        log::debug!(area = "lock", ?locker, %output, mapped, "lock surface commit");
        let effects = self.lock.apply(event);
        self.apply_lock(effects);
    }

    /// The lock surface the pointer is over, if any may receive it.
    pub(crate) fn lock_surface_under(&self, position: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
        let owner = self.lock.locker()?;
        if self.lock.gate_input(InputSource::Local, Subject::Client(owner)) != Delivery::Deliver {
            return None;
        }
        let output = self.output_under(position)?;
        let surface = self
            .lock_tables
            .surfaces
            .iter()
            .find(|entry| entry.locker == owner && entry.output == output && entry.mapped)?;
        // The second element is the surface's origin in global coordinates, not the
        // position inside it: every `PointerTarget` subtracts it from the global
        // position, so returning the output's origin is what makes the locker see
        // surface-local coordinates.
        let rect = self.output_rect(output)?;
        let origin = Point::from((f64::from(rect.x), f64::from(rect.y)));
        Some((surface.surface.wl_surface().clone(), origin))
    }

    /// Moves keyboard focus to where the lock allows it, or to nothing.
    fn refresh_lock_focus(&mut self) {
        let target = if self.lock.state() == LockState::Unlocked {
            self.focused_window_surface()
        } else {
            self.lock_input_surface()
        };
        self.set_keyboard_focus(target);
        if self.lock.state() != LockState::Unlocked {
            self.clear_pointer_focus();
        }
    }

    /// The owner's first mapped lock surface, when the gate delivers input to it.
    ///
    /// Keyboard focus is not bound to an output. It follows the lock, not the pointer, so
    /// a locker that maps a surface on only one output still receives keys wherever the
    /// pointer is. The pointer, by contrast, goes to the surface under it.
    fn lock_input_surface(&self) -> Option<WlSurface> {
        let owner = self.lock.locker()?;
        if self.lock.gate_input(InputSource::Local, Subject::Client(owner)) != Delivery::Deliver {
            return None;
        }
        self.lock_tables
            .surfaces
            .iter()
            .find(|entry| entry.locker == owner && entry.mapped)
            .map(|entry| entry.surface.wl_surface().clone())
    }

    /// Sends `locked` and keeps the owner's object for liveness checks.
    fn send_locked(&mut self, locker: ClientId) {
        if locker == internal_locker() {
            // The compositor's own lock has no protocol confirmation to send: its
            // observers read the lock node's `state`.
            return;
        }
        let Some(index) = self
            .lock_tables
            .pending
            .iter()
            .position(|pending| pending.locker == locker)
        else {
            log::warn!(area = "lock", ?locker, "a lock was granted with no request to confirm");
            return;
        };
        let pending = self.lock_tables.pending.remove(index);
        self.lock_tables.owner = Some(pending.object);
        pending.confirmation.lock();
        log::info!(area = "lock", ?locker, "the cover is presented; the session is locked");
    }

    /// Refuses a request: a dropped confirmation is what the client sees as
    /// `finished`.
    fn refuse(&mut self, locker: ClientId, reason: RejectReason) {
        if matches!(reason, RejectReason::AlreadyLocked | RejectReason::CoverUnavailable) {
            // Only the request this refusal answers is dropped. The newest one is that
            // request, and dropping every one of the client's would refuse a lock it
            // already holds — leaving the session covered with no locker to unlock it.
            if let Some(index) = self
                .lock_tables
                .pending
                .iter()
                .rposition(|pending| pending.locker == locker)
            {
                let refused = self.lock_tables.pending.remove(index);
                // Dropping sends `finished`, which is the only correct answer for a
                // lock that was not granted.
                drop(refused);
            }
            log::info!(
                area = "lock",
                ?locker,
                reason = reason.as_str(),
                "the request was refused"
            );
            return;
        }
        // The remaining reasons are protocol errors the client caused, and Smithay
        // has already posted the error that ends its connection.
        log::debug!(area = "lock", ?locker, reason = reason.as_str(), "refused");
    }

    /// Sends a fresh configure for the current layout to the owner's surfaces.
    fn configure_lock_surfaces(&mut self, locker: ClientId, outputs: &[OutputId]) {
        let sizes: Vec<(LockSurface, Option<Size<u32, Logical>>)> = self
            .lock_tables
            .surfaces
            .iter()
            .filter(|entry| entry.locker == locker && outputs.contains(&entry.output))
            .map(|entry| (entry.surface.clone(), self.output_size(entry.output)))
            .collect();
        for (surface, size) in sizes {
            let Some(size) = size else {
                continue;
            };
            surface.with_pending_state(|state| state.size = Some(size));
            surface.send_configure();
        }
    }

    /// Takes the lock scene down; the barrier and the surfaces go with it.
    fn reveal(&mut self) {
        self.lock_tables.barrier = None;
        self.lock_tables.owner = None;
        self.lock_tables.surfaces.clear();
        self.lock_tables.painted.clear();
        // The composer drew nothing while the session was covered, so the desktop has
        // to be painted again rather than waiting for a window to move.
        self.damage_outputs();
        log::debug!(area = "lock", "the reveal is complete");
    }

    /// The plugin host that no longer holds the tree no longer holds the lock screen: its `engaged` is released, so the next
    /// plugin starts from a lock nobody holds.
    fn release_dead_lock_screen(&mut self) {
        if !self.composer.holder_attached() && self.composer.lock_ui_engaged() {
            self.composer.release_lock_engaged();
        }
    }

    /// Forgets lock surfaces whose surface or connection is gone.
    fn forget_dead_lock_surfaces(&mut self) {
        let dead: Vec<(ClientId, OutputId, bool)> = self
            .lock_tables
            .surfaces
            .iter()
            .filter(|entry| !entry.surface.alive())
            .map(|entry| (entry.locker, entry.output, entry.mapped))
            .collect();
        if dead.is_empty() {
            return;
        }
        self.lock_tables.surfaces.retain(|entry| entry.surface.alive());
        for (locker, output, mapped) in dead {
            // The output still shows the dead surface's last frame until it is painted
            // again, so the cover must be redrawn whether or not the surface was mapped.
            self.lock_tables.painted.remove(&output);
            self.damage_outputs();
            if !mapped {
                continue;
            }
            let effects = self.lock.apply(LockEvent::LockerSurfaceUnmapped { locker, output });
            self.apply_lock(effects);
        }
    }

    /// The identity this session uses for a lock object's connection.
    fn lock_client(&mut self, lock: &ExtSessionLockV1) -> Option<ClientId> {
        let client = lock.client()?;
        self.client_identity(&client)
    }

    /// The identity this session uses for a connection, allocated once.
    ///
    /// The lock names a connection by this identity, so a consumer never has to know
    /// which connection a lock came from.
    pub(crate) fn client_identity(&mut self, client: &smithay::reexports::wayland_server::Client) -> Option<ClientId> {
        let key = client.id();
        if let Some(token) = self.lock_tables.clients.get(&key) {
            return Some(*token);
        }
        self.lock_tables.next_client = self.lock_tables.next_client.saturating_add(1);
        let token = ClientId::new(self.lock_tables.next_client);
        self.lock_tables.clients.insert(key, token);
        Some(token)
    }

    /// The identity of the output a client named, if this session drives it.
    fn lock_output(&self, output: &WlOutput) -> Option<OutputId> {
        let output = SmithayOutput::from_resource(output)?;
        self.output_id_of(&output)
    }

    /// The logical size a lock surface for this output is configured to.
    fn output_size(&self, output: OutputId) -> Option<Size<u32, Logical>> {
        let rect = self.output_rect(output)?;
        Some(Size::from((rect.width, rect.height)))
    }
}
