//! The shared capture path behind `ext_image_copy_capture_v1`, `ext_image_capture_source_v1`
//! and `zwlr_screencopy_manager_v1`.
//!
//! Three globals serve one path. `ext-image-copy-capture-v1` is the modern protocol,
//! `ext-image-capture-source-v1` names what to capture, and
//! `zwlr_screencopy_manager_v1` is what plugins and tools use today. All three hand their
//! frames to the same rules in `gnoblin-capture` and to the same pixel copy; the
//! rest of this module is that shared part. [`CapturePixels`] implements
//! [`gnoblin_capture::CaptureSource`] over the last frame each output drew, so an
//! output is cropped out of the frame the compositor already presented rather than
//! composed a second time, and over the picture of each window and View, so those
//! are never read out of a frame at all.
//!
//! ## What a capture reads
//!
//! The frame path in [`crate::frame`] reads each output's pixels back only while a
//! capture session is open or a screencopy frame waits ([`crate::State::capture_frame`]);
//! with no capture client a presented frame costs no readback at all. A session that
//! opens between two frames is given the frame already on screen at the end of the turn
//! that opened it ([`crate::State::refresh_capture_cache`]), from the backend's last drawn
//! frame, so its client's copy, which comes a round trip later, finds it. A capture
//! therefore returns the last frame that reached the output — the same pixels a
//! screenshot of an idle session returns — which is what "capture the next frame" means
//! for a compositor that presents on request. A request that arrives before the first
//! frame has been drawn has nothing to copy and is answered with the protocol's failure.
//!
//! While the PipeWire screen casts are all that read the cache, a frame is not read back when it is drawn: a cast
//! reads its output's newest frame at the end of the turn its interval (the output's refresh) is up in
//! ([`crate::State::pump_casts`]), so a session that draws faster than its output refreshes is read back at the
//! casts' rate, and a cast never reads the picture with the cursor. The casts' PipeWire connection is watched by the
//! loop ([`crate::State::pump_casts`]): what the daemon sends (a format a consumer took, a consumer that resumed) wakes
//! the loop, and the turn it wakes pumps the casts, so a picture that waited on the daemon goes when it answers.
//!
//! ## The embargo
//!
//! Every capture protocol asks `gnoblin-capture` at every frame, and that crate applies the
//! lock's answer. Three consequences, and each is a test in `tests/capture.rs`:
//!
//! - a capture requested while the session lock covers the desktop is refused, and the
//!   client's frame fails (`a_capture_during_the_lock_is_refused`);
//! - a stream opened before the lock is stopped, so its client hears `stopped` and no
//!   frame of it survives the lock (`a_stream_started_before_the_lock_stops`);
//! - a refusal is never answered with the pixels of the previous frame
//!   (`a_refused_frame_never_repeats_the_previous_pixels`).
//!
//! ## Access
//!
//! The globals are gated by the session's one access roster, exactly like the plugin
//! protocols: [`gnoblin_wayland_api::access::Global::Screencopy`] and
//! [`gnoblin_wayland_api::access::Global::ImageCopyCapture`] are privileged, so an application that did
//! not earn the role never sees them, and `Global::is_advertised` also answers the
//! `protocols` configuration, so a distribution or a user can turn a capture protocol
//! off. Capture keeps no policy of its own: a connection's role is recorded when it is
//! accepted (`access::Registration`), which is the only moment the answer can hide a
//! global instead of refusing one.
//!
//! ## Failure modes first
//!
//! 1. **A capture returns stale or foreign pixels.** A screencopy of the headless output
//!    returns a client's red window at the right place, and its second frame differs
//!    only where the client redrew: `a_screencopy_of_the_output_returns_the_window_pixels`
//!    and `a_second_image_copy_frame_reports_only_the_changed_region`.
//! 2. **A capture is produced during the lock, or a stream survives it.**
//!    `a_capture_during_the_lock_is_refused`, `a_stream_started_before_the_lock_stops`
//!    and `a_refused_frame_never_repeats_the_previous_pixels`.
//! 3. **A session outlives the client that opened it.** The session table is empty after
//!    the client disconnects: `a_session_ends_when_its_client_disconnects`.
//! 4. **A closed window keeps being captured.** A window source follows its window and
//!    ends when the window closes: `a_window_source_follows_its_window_and_ends_with_it`.
//! 5. **A sandboxed client binds a capture global.** A connection from a marked process
//!    sees neither protocol: `a_sandboxed_client_cannot_bind_the_capture_globals`.
//! 6. **A View stream shows a secure node, or outlives its lock, View or consent.** A PipeWire stream of a View
//!    reads the picture a View capture reads (`view_pictures`, secure nodes already masked), is cut by the lock
//!    whether or not anything reads it, ends when the View is destroyed, and is only started for a session the user
//!    approved: `a_cast_of_a_view_masks_a_secure_gpu_window`, `the_session_lock_ends_a_cast_of_a_view_and_refuses_a_new_one`,
//!    `a_cast_of_a_view_ends_cleanly_when_the_view_is_destroyed` (`tests/view_capture_e2e.rs`) and
//!    `a_view_start_with_no_recorded_consent_is_refused_and_makes_no_node` (`gnoblin-compositor/tests/cast.rs`).
//! 7. A window capture shows another window that lies over the window, or misses its popups, its frame and what the client
//!    drew outside its rectangle: a window is read from its picture, the subtree of its node over its extent, which the
//!    CPU rig and every GPU renderer draw alike.
//!    `a_window_picture_is_the_extent_with_the_frame_and_the_popup_and_nothing_outside_it` (`window_picture_tests.rs` in
//!    `gnoblin-backend`) and `a_capture_of_a_window_holds_its_popup_and_not_the_window_over_it` (`tests/capture.rs`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, Mode, PostAction, RegistrationToken};
use smithay::reexports::wayland_protocols_wlr::screencopy::v1::server::zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::backend::{ClientId as WaylandClientId, GlobalId};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::utils::user_data::UserDataMap;
use smithay::wayland::image_capture_source::{
    ImageCaptureSource, OutputCaptureSourceState, ToplevelCaptureSourceState,
};

use gnoblin_capture::{
    BufferId, CaptureOutcome, CaptureSource as PixelSource, Copied, Format, FrameClaim, PixelFormat, SessionId, Stop,
    Table, Target,
};
use gnoblin_lock::{Capture, CaptureStream};
use gnoblin_render_frame::image::Image;
use gnoblin_render_frame::shm::copy_into;
use gnoblin_types::{ClientId, NodeId, OutputId, Point, Rect, Size, Tick, WindowId};

use crate::State;
use gnoblin_backend::{DmabufCopy, DmabufSource};
use gnoblin_pipewire_export::{PipewireExport, PlaneSource, write_region};
use gnoblin_wayland_api::Registrar;
use gnoblin_wayland_protocols::ext_image_copy_capture_v1::ImageCopySession;
use gnoblin_wayland_protocols::zwlr_screencopy_v1::ShmCopy;
use gnoblin_wayland_protocols::{ext_image_capture_source_v1, ext_image_copy_capture_v1, zwlr_screencopy_v1};
use smithay::backend::allocator::dmabuf::Dmabuf;

use crate::log;

/// Captures into a client's GPU buffer: what is offered, and the copies the loop answers.
#[path = "capture_dmabuf.rs"]
mod dmabuf;

/// The capture rules behind `ext_image_copy_capture_v1`: sessions, frames and the answers to a client's buffer.
#[path = "capture_image_copy.rs"]
mod image_copy;

/// The pictures of the Views a renderer draws on the GPU, read back for the consumers that need bytes.
#[path = "capture_views.rs"]
mod views;
pub(crate) use views::PendingViewCopy;

/// The last frame an output presented, which is what a capture copies out of.
#[derive(Clone, Debug)]
pub(super) struct Cached {
    /// The pixels, in physical output pixels.
    image: Image,
    /// The same frame with the cursor composed in, when the pointer is over the output.
    cursored: Option<Image>,
    /// The tick the frame was presented at.
    tick: Tick,
    /// Whether it was read back for the PipeWire casts alone, which never show the cursor: no picture with the cursor
    /// was read, so a screencopy that opens later has it read again.
    for_casts: bool,
}

impl Cached {
    /// The bytes this frame holds: the plain picture and, when the pointer is over the output, the one with the
    /// cursor composed in.
    fn bytes(&self) -> u64 {
        let plain = self.image.data().len() as u64;
        let cursored = self.cursored.as_ref().map_or(0, |image| image.data().len() as u64);
        plain.saturating_add(cursored)
    }
}

/// Where every capturable target is right now.
///
/// A snapshot rather than a borrow of the compositor: the copy path needs geometry and
/// the cached pixels at the same time as it needs the session table mutably, and a
/// snapshot of a handful of rectangles is cheaper than the alternative borrow puzzle.
#[derive(Clone, Debug, Default)]
pub(super) struct Targets {
    /// Every output, in physical pixels.
    outputs: BTreeMap<OutputId, Size>,
    /// Every window that has a picture: what it is drawn from and how large it is.
    windows: BTreeMap<WindowId, CapturedWindow>,
    /// Every View, at the size it is drawn, in physical pixels.
    views: BTreeMap<NodeId, Size>,
    /// The picture each View and each window a consumer reads drew last, by node, which is what a capture of either
    /// copies.
    view_pictures: BTreeMap<NodeId, Arc<Image>>,
}

/// A window a capture can read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CapturedWindow {
    /// The output the window is on, which paces a stream of it. `None` for a window on no output.
    output: Option<OutputId>,
    /// The window's node, which names its picture.
    node: NodeId,
    /// The picture's size, in physical pixels: the window's extent at the scale of its output.
    size: Size,
}

impl Targets {
    /// What `target` covers, in its own pixels.
    fn bounds(&self, target: Target) -> Option<Rect> {
        match target {
            Target::Output(output) => self.outputs.get(&output).map(|size| Rect::from_size(*size)),
            Target::Window(window) => self.windows.get(&window).map(|captured| Rect::from_size(captured.size)),
            Target::View(view) => self.views.get(&view).map(|size| Rect::from_size(*size)),
        }
    }

    /// The output whose frame a target is copied out of: an output's own. A window and a View are not cropped out of a
    /// frame; they are pictures of their own ([`Targets::picture_node`]).
    fn output(&self, target: Target) -> Option<OutputId> {
        match target {
            Target::Output(output) => Some(output),
            Target::Window(_) | Target::View(_) => None,
        }
    }

    /// The output whose refresh paces a stream of `target`: an output's own, the one a window is on, none for a View.
    fn pacing_output(&self, target: Target) -> Option<OutputId> {
        match target {
            Target::Output(output) => Some(output),
            Target::Window(window) => self.windows.get(&window)?.output,
            Target::View(_) => None,
        }
    }

    /// The node whose picture a capture of `target` copies: the View's, or the window's. An output has none.
    fn picture_node(&self, target: Target) -> Option<NodeId> {
        match target {
            Target::Output(_) => None,
            Target::Window(window) => self.windows.get(&window).map(|captured| captured.node),
            Target::View(view) => Some(view),
        }
    }

    /// The picture a capture of a View or a window copies from, when one has been drawn.
    fn picture(&self, target: Target) -> Option<&Arc<Image>> {
        self.view_pictures.get(&self.picture_node(target)?)
    }
}

/// The session number an `ext-image-copy-capture` session object was given.
///
/// It is stored in the object's own user data, which is the only place Smithay hands
/// back on every frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SessionKey(pub(super) SessionId);

/// The session's capture state.
pub(crate) struct CaptureTables {
    /// The session rules and every open session.
    pub(crate) table: Table,
    /// The last frame each output drew, replaced once per frame while a capture reads it and empty otherwise.
    pub(super) pixels: BTreeMap<OutputId, Cached>,
    /// The tick each output last presented a frame at, kept whether or not anything reads the frame: a capture that
    /// opens later is given that frame, stamped with the tick it reached the screen at.
    pub(super) presented: BTreeMap<OutputId, Tick>,
    /// The tick the loop is on, so a stream is paced by iterations rather than by a
    /// clock nothing else in this crate reads.
    pub(super) tick: Tick,
    /// The `ext-image-capture-source-v1` objects, mapped to what they capture.
    pub(crate) sources: BTreeMap<usize, Target>,
    /// The Views of the scene, at the size each is drawn: refreshed once per loop iteration, and again by each
    /// view-source `create_source`, which is refused for any node not in this set.
    pub(super) views: BTreeMap<NodeId, Size>,
    /// The picture each View drew on the frame the loop last published. A View capture
    /// copies from it, and a picture that is not the one held here is new damage.
    pub(super) view_pictures: BTreeMap<NodeId, Arc<Image>>,
    /// The picture of each View drawn on the GPU that a consumer read back, with the revision of the scene it was
    /// read from. It is dropped when the composer draws the View again.
    pub(crate) view_readbacks: BTreeMap<NodeId, (u64, Arc<Image>)>,
    /// The window each window node is, for the windows that have one: a picture is named by its node, and what a new
    /// picture damages is the window's capture. Refreshed once per loop iteration.
    pub(super) window_nodes: BTreeMap<NodeId, WindowId>,
    /// The plugin's `capture` calls on Views drawn on the GPU, which wait for the loop to read the picture back.
    pub(crate) view_stills: Vec<gnoblin_render::transaction::TreeCall>,
    /// The frames of sessions of Views drawn on the GPU that were asked for before the View had a picture.
    pub(crate) view_copies: Vec<PendingViewCopy>,
    /// The sessions `ext-image-copy-capture` created, kept alive so their clients keep
    /// their constraints and hear `stopped` when they end.
    pub(super) sessions: Vec<ImageCopySession>,
    /// The screencopy frame objects that have not been resolved, so the lock can fail
    /// them.
    pub(crate) screencopy_frames: Vec<ZwlrScreencopyFrameV1>,
    /// The identity this session gave each connection, so a session's owner is one value
    /// per connection rather than a token nothing else agrees on.
    owners: HashMap<WaylandClientId, ClientId>,
    /// The identity this session gave each IPC connection that holds a consent, drawn from the
    /// same counter as [`Self::owners`] so the two never name one owner.
    portal_owners: HashMap<ClientId, ClientId>,
    /// The next connection identity.
    next_owner: u64,
    /// The manager global, kept for its identity and for the filter it carries.
    #[allow(dead_code)]
    screencopy_global: GlobalId,
    /// What the backend can write a capture into, and the copies of GPU buffers waiting for the loop.
    dmabuf: dmabuf::DmabufCapture,
    /// The output capture sources.
    pub(crate) output_source: OutputCaptureSourceState,
    /// The toplevel capture sources.
    pub(crate) toplevel_source: ToplevelCaptureSourceState,
    /// The image-copy-capture manager's identity, so a disabled configuration can remove
    /// the global rather than skip it.
    image_copy_global: GlobalId,
    /// The PipeWire streams of the granted capture sessions.
    pipewire: PipewireExport,
    /// The tick each View's picture last changed at: which picture a cast of the View sent last is told by it.
    view_drawn: BTreeMap<NodeId, Tick>,
    /// When the timer that wakes the loop for a cast's next frame fires, while one is armed.
    cast_wake: Option<Instant>,
    /// The PipeWire connection the loop watches for the casts ([`PipewireExport::events_fd`]): its number, and the
    /// watch's token (none when the watch could not be made).
    cast_events: Option<(u64, Option<RegistrationToken>)>,
    /// The GPU buffers each cast of an output offers its consumer, by session: the dmabufs a frame is copied into.
    cast_buffers: BTreeMap<SessionId, Vec<Dmabuf>>,
    /// What the casts cost, for the debug log.
    cast_stats: CastStats,
    /// The directory a View still may be written under: the session's runtime directory, or `None` when the session
    /// has none of its own and stills have nowhere to go.
    still_root: Option<std::path::PathBuf>,
}

impl CaptureTables {
    /// Creates every capture global for a session, in the order the protocol crates were always created in.
    ///
    /// Every global takes its per-client answer from the session's one roster, which is
    /// the same answer the plugin protocols get: capture is one more privileged
    /// capability, not a policy of its own.
    pub(crate) fn new(registrar: &Registrar<'_>) -> Self {
        let ext_image_capture_source_v1::CaptureSources {
            output: output_source,
            toplevel: toplevel_source,
        } = ext_image_capture_source_v1::register::<State>(registrar);
        let image_copy_global = ext_image_copy_capture_v1::register::<State>(registrar);
        let screencopy_global = zwlr_screencopy_v1::register::<State>(registrar);
        super::gnoblin_view_source_v1::create_global(registrar.display(), registrar.access());
        Self {
            table: Table::new(),
            pixels: BTreeMap::new(),
            presented: BTreeMap::new(),
            tick: Tick::ZERO,
            sources: BTreeMap::new(),
            views: BTreeMap::new(),
            view_pictures: BTreeMap::new(),
            view_readbacks: BTreeMap::new(),
            window_nodes: BTreeMap::new(),
            view_stills: Vec::new(),
            view_copies: Vec::new(),
            sessions: Vec::new(),
            screencopy_frames: Vec::new(),
            owners: HashMap::new(),
            portal_owners: HashMap::new(),
            next_owner: 0,
            screencopy_global,
            image_copy_global,
            dmabuf: dmabuf::DmabufCapture::default(),
            output_source,
            toplevel_source,
            pipewire: PipewireExport::new(),
            view_drawn: BTreeMap::new(),
            cast_wake: None,
            cast_buffers: BTreeMap::new(),
            cast_events: None,
            cast_stats: CastStats::new(Instant::now()),
            still_root: None,
        }
    }

    /// Sets the directory a View still may be written under.
    pub(crate) fn set_still_root(&mut self, root: Option<std::path::PathBuf>) {
        self.still_root = root;
    }

    /// The directory a View still may be written under, if the session has one.
    pub(crate) fn still_root(&self) -> Option<&std::path::Path> {
        self.still_root.as_deref()
    }

    /// The tick the loop is on.
    pub(crate) fn tick(&self) -> Tick {
        self.tick
    }

    /// The screencopy manager's global, so a disabled configuration removes it.
    pub(crate) fn screencopy_global(&self) -> GlobalId {
        self.screencopy_global.clone()
    }

    /// The image-copy-capture manager's global, for the same reason.
    pub(crate) fn image_copy_global(&self) -> GlobalId {
        self.image_copy_global.clone()
    }

    /// The identity this session uses for a connection.
    pub(crate) fn owner(&mut self, client: &WaylandClientId) -> ClientId {
        if let Some(token) = self.owners.get(client) {
            return *token;
        }
        self.next_owner = self.next_owner.saturating_add(1);
        let token = ClientId::new(self.next_owner);
        self.owners.insert(client.clone(), token);
        token
    }

    /// The identity this session gives an IPC connection that holds a consent, so a stream it
    /// started is one value per connection and cannot collide with a Wayland client's.
    pub(super) fn portal_owner(&mut self, client: ClientId) -> ClientId {
        if let Some(token) = self.portal_owners.get(&client) {
            return *token;
        }
        self.next_owner = self.next_owner.saturating_add(1);
        let token = ClientId::new(self.next_owner);
        self.portal_owners.insert(client, token);
        token
    }

    /// What a source object captures.
    pub(super) fn target_of(&self, source: &ImageCaptureSource) -> Option<Target> {
        self.sources.get(&source.id()).copied()
    }

    /// How many sessions are open, for a test and for a log line.
    pub(crate) fn sessions(&self) -> usize {
        self.table.len()
    }

    /// Forgets a window's toplevel handle and ends its capture sessions.
    pub(crate) fn window_closed(&mut self, window: WindowId) {
        let ended = self.target_closed(Target::Window(window));
        if ended > 0 {
            log::debug!(area = "capture", %window, ended, "the window's sessions ended");
        }
    }

    /// Ends the capture sessions of every View that is no longer in the scene, and answers whether any ended.
    ///
    /// A session of a View that was removed can never produce a frame, and an app that holds its stream should hear
    /// that the stream is over now rather than when it next asks for a frame. The privacy indicator counts sessions,
    /// so a stream that outlived its View would keep it lit for nothing.
    fn views_closed(&mut self) -> bool {
        let gone: BTreeSet<NodeId> = self
            .table
            .sessions()
            .filter_map(|session| match session.target() {
                Target::View(view) if !self.views.contains_key(&view) => Some(view),
                _ => None,
            })
            .collect();
        let mut ended = 0;
        for view in gone {
            ended += self.target_closed(Target::View(view));
            log::debug!(area = "capture", view = ?view, "the View's sessions ended");
        }
        ended > 0
    }

    /// Removes `target`'s capture sources and ends its sessions, answering how many ended.
    fn target_closed(&mut self, target: Target) -> usize {
        let ended = self.table.close_target(target);
        self.sources.retain(|_, source| *source != target);
        // The sessions that captured it are dropped too, which is what sends their
        // clients `stopped`: a session whose target is gone can never produce a frame.
        let orphaned: Vec<SessionId> = self
            .sessions
            .iter()
            .filter_map(|held| key_of(held.user_data()))
            .filter(|id| self.table.get(*id).is_none())
            .collect();
        for session in orphaned {
            self.stop(session, Stop::TargetGone);
        }
        ended
    }

    /// Ends `session` for `reason` and tells its client, by dropping the object that
    /// owns it.
    pub(super) fn stop(&mut self, session: SessionId, reason: Stop) {
        self.table.stop(session, reason);
        if let Some(index) = self
            .sessions
            .iter()
            .position(|held| key_of(held.user_data()) == Some(session))
        {
            let held = self.sessions.remove(index);
            held.stop();
        }
    }

    /// Ends, as [`Stop::Secure`], every live session whose target `reaches` answers true for, when the session is a
    /// PipeWire cast or captures a View: a cast or a View of a node the frame just marked secure must not run on. A
    /// stream is disconnected and the daemon synced before this returns, so the caller can acknowledge the frame's
    /// replies only after no more buffers can reach a consumer. A screencopy or image-copy session of an output or a
    /// window is not ended: it keeps delivering the treatment the mark selects.
    pub(crate) fn stop_targets_reaching(&mut self, reaches: impl Fn(Target) -> bool) {
        let ended: Vec<SessionId> = self
            .table
            .sessions()
            .filter(|session| {
                session.stopped().is_none()
                    && (session.stream() == CaptureStream::Granted || matches!(session.target(), Target::View(_)))
                    && reaches(session.target())
            })
            .map(|session| session.id())
            .collect();
        for session in ended {
            self.stop(session, Stop::Secure);
        }
        self.pipewire.reap(&self.table);
    }

    /// Ends every session and every unresolved screencopy frame.
    ///
    /// Answers whether anything was cut, so the caller republishes the session count only
    /// when it changed.
    fn stop_all(&mut self) -> bool {
        if self.table.is_empty() && self.screencopy_frames.is_empty() {
            return false;
        }
        for session in self.table.sessions().map(|session| session.id()).collect::<Vec<_>>() {
            self.table.stop(session, Stop::Embargoed);
        }
        for session in std::mem::take(&mut self.sessions) {
            session.stop();
        }
        for frame in std::mem::take(&mut self.screencopy_frames) {
            if frame.is_alive() {
                frame.failed();
            }
        }
        log::debug!(area = "capture", "every session stopped for the lock");
        true
    }

    /// Whether anything reads the frame an output presents: a screencopy frame that waits, or an open session of an
    /// output. A session of a window or a View reads a picture of its own.
    fn reads_output_frames(&self) -> bool {
        !self.screencopy_frames.is_empty()
            || self
                .table
                .sessions()
                .any(|session| matches!(session.target(), Target::Output(_)))
    }

    /// Whether the PipeWire casts are all that read the frame cache: no screencopy frame waits and every session of an
    /// output is a cast's. A cast reads an output's frame only when its interval is up, so the cache is then read back
    /// for the casts alone ([`State::pump_casts`]) and not on every frame drawn.
    fn casts_only(&self) -> bool {
        self.screencopy_frames.is_empty()
            && self
                .table
                .sessions()
                .filter(|session| matches!(session.target(), Target::Output(_)))
                .all(|session| self.pipewire.serves(session.id()))
    }

    /// The target whose capture the picture named by `node` is: a window's when `node` is a window's node, else the
    /// View `node`.
    pub(super) fn picture_target(&self, node: NodeId) -> Target {
        self.window_nodes
            .get(&node)
            .map_or(Target::View(node), |window| Target::Window(*window))
    }
}

/// How often what the casts cost is written to the debug log.
const CAST_STATS_PERIOD: Duration = Duration::from_secs(10);

/// What the casts cost the loop since the last report: the frames the outputs drew, the frames read back for the
/// casts and the time that took, and the frames sent and the time the pumps that sent them took.
#[derive(Debug)]
struct CastStats {
    since: Instant,
    drawn: u32,
    read_back: u32,
    reading: Duration,
    sent: u32,
    pumping: Duration,
}

impl CastStats {
    fn new(now: Instant) -> Self {
        Self {
            since: now,
            drawn: 0,
            read_back: 0,
            reading: Duration::ZERO,
            sent: 0,
            pumping: Duration::ZERO,
        }
    }

    /// Writes the period's costs to the debug log once it is over, and starts the next.
    fn report(&mut self, now: Instant) {
        let period = now.saturating_duration_since(self.since);
        if period < CAST_STATS_PERIOD {
            return;
        }
        let seconds = period.as_secs_f64();
        let per = |total: Duration, count: u32| {
            if count == 0 {
                0.0
            } else {
                total.as_secs_f64() * 1000.0 / f64::from(count)
            }
        };
        log::debug!(
            area = "capture",
            sent_per_second = f64::from(self.sent) / seconds,
            drawn_per_second = f64::from(self.drawn) / seconds,
            read_back_per_second = f64::from(self.read_back) / seconds,
            read_back_ms = per(self.reading, self.read_back),
            pump_ms_per_frame_sent = per(self.pumping, self.sent),
            "cast: frames sent, frames the outputs drew, frames read back for the casts and what each cost"
        );
        *self = Self::new(now);
    }
}

/// The session number stored in a session object's user data.
pub(super) fn key_of(data: &UserDataMap) -> Option<SessionId> {
    data.get::<SessionKey>().map(|key| key.0)
}

/// The pixels of whatever a session captures.
///
/// An output is read from the last frame it presented. A window and a View are read from a picture of their own: a
/// View's is the one its node draws, a window's is its subtree drawn over its extent ([`Composer::window_picture`]),
/// so a window capture shows the window and what it draws outside its rectangle, and nothing that lies over it.
pub(super) struct CapturePixels<'a> {
    /// Where every target is.
    pub(super) targets: Targets,
    /// The last frame of every output.
    pub(super) frames: &'a BTreeMap<OutputId, Cached>,
    /// The buffer the copy writes into.
    pub(super) buffer: WlBuffer,
    /// Where the copied region starts inside the target, in physical pixels.
    ///
    /// A whole-target capture starts at its origin. A screencopy of a region starts at
    /// the region's corner, which is why the same path can serve both.
    pub(super) offset: Point,
    /// Whether the client asked for the cursor to be in the copy.
    pub(super) with_cursor: bool,
    /// The size of the frame the display shows, when the copy is of that frame and not of the one the output composed:
    /// a supersampled output's cached frame is averaged down to it before it is copied.
    pub(super) shown: Option<Size>,
}

impl CapturePixels<'_> {
    /// The tick the pixels of `target` came from.
    ///
    /// It is the presentation time a protocol reports: a capture hands over the frame
    /// that reached the screen, so its tick is what a client uses to pace itself rather
    /// than the tick of its request.
    pub(super) fn presented(&self, target: Target) -> Option<Tick> {
        self.frames.get(&self.targets.output(target)?).map(|cached| cached.tick)
    }
}

impl PixelSource for CapturePixels<'_> {
    fn bounds(&self, target: Target) -> Option<Rect> {
        self.targets.bounds(target)
    }

    /// Copies `region` of `target` into the client's buffer.
    ///
    /// The region is honoured for every target: only the pixels of `region` are written, at the same place in the
    /// buffer, and the rest of the buffer is left as the client had it. The table never asks for more than the target
    /// has or the session negotiated, and a View that shrank below its session's size is copied as the smaller region.
    ///
    /// `_format` is the session's negotiated geometry and is not what converts the pixels. The conversion is the
    /// buffer's own: [`copy_into`] writes `argb8888` or `xrgb8888` according to the `wl_shm` format the client made
    /// the buffer with (`xrgb8888` forces an opaque alpha), and refuses any other layout. A buffer whose format the
    /// session never offered, or that is smaller than the size it advertised, is refused by the protocol layer before
    /// this runs, with the frame's `failed` event: `a_buffer_smaller_than_the_view_is_refused_and_left_untouched`.
    fn copy(&mut self, target: Target, region: Rect, _format: Format) -> Copied {
        if !matches!(target, Target::Output(_)) {
            // A View and a window are copied from their own picture: it has no output frame, no origin inside one,
            // and no cursor drawn over it.
            let Some(picture) = self.targets.picture(target) else {
                return Copied::Nothing;
            };
            return match copy_into(picture, region, Point::new(0, 0), &self.buffer) {
                Ok(_) => Copied::Copied,
                Err(error) => {
                    log::warn!(area = "capture", %error, %target, "the picture could not be written into the client's buffer");
                    Copied::Nothing
                }
            };
        }
        let Some(output) = self.targets.output(target) else {
            return Copied::Nothing;
        };
        let Some(cached) = self.frames.get(&output) else {
            return Copied::Nothing;
        };
        let from = self.offset;
        let image = match (self.with_cursor, cached.cursored.as_ref()) {
            (true, Some(cursored)) => cursored,
            _ => &cached.image,
        };
        let averaged;
        let image = match self.shown {
            Some(shown) if image.size() != shown => {
                averaged = image.downsample(shown);
                &averaged
            }
            _ => image,
        };
        match copy_into(image, region, from, &self.buffer) {
            Ok(_) => Copied::Copied,
            Err(error) => {
                log::warn!(area = "capture", %error, %target, "the frame could not be written into the client's buffer");
                Copied::Nothing
            }
        }
    }
}

/// The pixels a PipeWire stream reads, written into one plane of a stream buffer: the last frame of an output, or the
/// picture a View or a window drew last.
struct PlanePixels<'a> {
    /// Where every target is.
    targets: Targets,
    /// The last frame of every output.
    frames: &'a BTreeMap<OutputId, Cached>,
    /// The tick each output last presented a frame at.
    presented: &'a BTreeMap<OutputId, Tick>,
    /// The tick each View's picture last changed at.
    view_drawn: &'a BTreeMap<NodeId, Tick>,
    /// The backend, which copies a frame into a cast's GPU buffer on the GPU.
    backend: &'a mut dyn gnoblin_backend::Backend<State>,
    /// The GPU buffers of each cast that offers them.
    gpu: &'a BTreeMap<SessionId, Vec<Dmabuf>>,
    /// Whether a frame copied into a GPU buffer has the cursor in it.
    with_cursor: bool,
}

impl PlaneSource for PlanePixels<'_> {
    fn bounds(&self, target: Target) -> Option<Rect> {
        self.targets.bounds(target)
    }

    /// An output's picture is its last presented frame; a View's or a window's is the one it last drew.
    fn drawn_at(&self, target: Target) -> Option<Tick> {
        match target {
            Target::Output(output) => self.presented.get(&output).copied(),
            Target::View(_) | Target::Window(_) => self
                .targets
                .picture_node(target)
                .and_then(|node| self.view_drawn.get(&node).copied()),
        }
    }

    fn copy_into(&mut self, target: Target, region: Rect, format: Format, plane: &mut [u8]) -> Copied {
        if !matches!(target, Target::Output(_)) {
            // The picture of a View or a window: the one a capture of it reads, with every secure node already masked.
            // It has no output frame, no origin inside one and no cursor.
            let Some(picture) = self.targets.picture(target) else {
                return Copied::Nothing;
            };
            return write_region(picture, region, format, plane);
        }
        let Some(output) = self.targets.output(target) else {
            return Copied::Nothing;
        };
        // Only the frame on screen is sent: a cached frame older than it (its read-back failed) is not passed off as
        // the newest picture, and the stream tries again on its next interval.
        let Some(cached) = self
            .frames
            .get(&output)
            .filter(|cached| self.presented.get(&output) == Some(&cached.tick))
        else {
            return Copied::Nothing;
        };
        write_region(&cached.image, region, format, plane)
    }

    /// An output's region of the frame it presented last, copied on the GPU into the cast's buffer: nothing is read
    /// back. A window and a View have no GPU buffers (their streams offer shared memory alone).
    fn copy_into_buffer(&mut self, session: SessionId, target: Target, region: Rect, buffer: usize) -> Copied {
        let Some(dmabuf) = self.gpu.get(&session).and_then(|buffers| buffers.get(buffer)) else {
            return Copied::Nothing;
        };
        let Some(output) = self.targets.output(target) else {
            return Copied::Nothing;
        };
        // An output that has presented no frame has nothing to copy, as for shared memory.
        if !self.presented.contains_key(&output) {
            return Copied::Nothing;
        }
        let source = DmabufSource::Frame {
            output,
            with_cursor: self.with_cursor,
        };
        let from = Point::new(0, 0);
        match self.backend.copy_to_dmabuf(source, dmabuf, DmabufCopy { region, from }) {
            Ok(()) => Copied::Copied,
            Err(error) => {
                log::warn!(area = "capture", %error, %target, "a cast frame could not be copied into its GPU buffer");
                Copied::Nothing
            }
        }
    }
}

/// A screen cast stream the compositor started for a session the user approved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CastStream {
    /// The capture session behind the stream, which [`ControlHandle::stop_cast`](crate::ControlHandle::stop_cast) ends.
    pub session: SessionId,
    /// The PipeWire node the app reads.
    pub node: u32,
    /// The top-left corner of what the stream shows, in layout pixels: an output's or a window's place. A View has
    /// none, so it is the origin.
    pub origin: Point,
    /// How large what the stream shows is in the layout, in layout pixels. It differs from [`CastStream::size`] on
    /// an output or a window drawn at a scale above one.
    pub extent: Size,
    /// The stream's size, in pixels.
    pub size: Size,
}

/// Why a screen cast stream was not started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CastRefusal {
    /// The session lock covers the desktop, so no new stream may be opened.
    Locked,
    /// The target is not one the session has now: no such output, window or View, or it has no size.
    NoTarget,
    /// The stream could not be made: there is no PipeWire daemon, or it refused the stream.
    Unavailable(String),
}

impl State {
    /// The lock's answer for `stream` right now.
    pub(crate) fn lock_capture(&self, stream: CaptureStream) -> Capture {
        self.lock.capture(stream)
    }

    /// Whether the desktop may not be read right now: the lock covers the session, or capture is embargoed. A caller
    /// with no consent grant is the one the lock treats strictest, so this is the answer for any caller.
    pub(crate) fn capture_covered(&self) -> bool {
        self.lock_capture(CaptureStream::Requested) != Capture::Desktop || !self.capture_allowed()
    }

    /// Starts the PipeWire stream of a screen cast the user approved.
    ///
    /// This is the one place a [`CaptureStream::Granted`] session is opened: the caller is the
    /// IPC connection that holds the user's consent (`cast.start`, which refuses a session no
    /// consent was recorded for), `client` is that connection, and the session it opens
    /// belongs to it alone. The session ends with it, with the target, and with the lock.
    /// A session that is already locked is refused, because a user who consented to a cast
    /// did not consent to one of a locked desktop.
    ///
    /// The target is an output, a window or a View. A window's stream carries the window's picture: its subtree drawn
    /// over its extent, with its frame and its popups and nothing that lies outside the extent, at the scale of its
    /// output. A secure node in it is what an output capture shows of a secure layer (the session's treatment, never
    /// the node's pixels), and the stream follows the window when it moves or is resized. A View's stream carries the
    /// picture the View's capture reads, at the size the View is drawn at. Starting a stream is an audited act, and it
    /// is a session in the table like any other, so the privacy indicator is lit from the moment this answers.
    pub(crate) fn start_cast(&mut self, client: ClientId, target: Target) -> Result<CastStream, CastRefusal> {
        if self.lock_capture(CaptureStream::Granted) != Capture::Desktop || !self.capture_allowed() {
            log::info!(area = "capture", %target, "a screen cast was refused: the session is locked");
            return Err(CastRefusal::Locked);
        }
        // A View the plugin made since the loop last looked is a target now, as it is for a view-source session.
        self.capture.views = self.composer.views().into_iter().collect();
        let Some(bounds) = self.capture_bounds(target) else {
            log::info!(area = "capture", %target, "a screen cast was refused: no such target");
            return Err(CastRefusal::NoTarget);
        };
        let Some(format) = Format::new(bounds.size(), bounds.width.saturating_mul(4), PixelFormat::Argb8888) else {
            log::info!(area = "capture", %target, "a screen cast was refused: the target has no size");
            return Err(CastRefusal::NoTarget);
        };
        let layout = self.capture_layout(target, bounds);
        let origin = Point::new(layout.x, layout.y);
        let owner = self.capture.portal_owner(client);
        let session = self.capture.table.open(owner, target, CaptureStream::Granted, format);
        // The stream is paced at the refresh of the output its target is drawn on; a View has none, and takes the
        // export's default.
        let refresh_mhz = self
            .capture_targets()
            .pacing_output(target)
            .and_then(|output| self.outputs.iter().find(|entry| entry.backend == output))
            .map_or(0, |entry| entry.mode.refresh_mhz);
        // A cast of an output offers GPU buffers besides shared memory when the backend can copy a frame into one.
        let (offer, dmabufs) = match target {
            Target::Output(output) => self.allocate_cast_buffers(output, bounds.size()),
            Target::View(_) | Target::Window(_) => None,
        }
        .map_or((None, Vec::new()), |(offer, dmabufs)| (Some(offer), dmabufs));
        match self
            .capture
            .pipewire
            .start_offering(&self.capture.table, session, owner, refresh_mhz, offer)
        {
            Ok(node) => {
                log::info!(area = "capture", %target, node, gpu = !dmabufs.is_empty(), "a screen cast started");
                if !dmabufs.is_empty() {
                    self.capture.cast_buffers.insert(session, dmabufs);
                }
                self.publish();
                Ok(CastStream {
                    session,
                    node,
                    origin,
                    extent: layout.size(),
                    size: bounds.size(),
                })
            }
            Err(error) => {
                self.capture.table.close(session);
                log::warn!(area = "capture", %error, %target, "a screen cast stream could not be started");
                Err(CastRefusal::Unavailable(error.to_string()))
            }
        }
    }

    /// Ends one cast session. Its PipeWire stream is dropped on the loop's next pump.
    pub(crate) fn stop_cast(&mut self, session: SessionId) {
        if self.capture.table.close(session).is_some() {
            log::info!(area = "capture", session = session.get(), "a screen cast ended");
            self.publish();
        }
    }

    /// Where a target sits in the layout, and how large it is there, in logical pixels: an output's rectangle, a
    /// window's picture (its extent, where the window is shown now), or a View at its own size, which has no place in
    /// the layout.
    fn capture_layout(&self, target: Target, bounds: Rect) -> Rect {
        match target {
            Target::Output(output) => self.output_rect(output).unwrap_or(Rect::from_size(bounds.size())),
            Target::Window(window) => self
                .wm
                .windows()
                .find(|managed| managed.id == window)
                .zip(self.composer.window_picture(window))
                .map(|(managed, picture)| {
                    let shown = self.geometry_of(window).unwrap_or(managed.geometry);
                    picture.extent.translate(shown.x, shown.y)
                })
                .unwrap_or(Rect::from_size(bounds.size())),
            Target::View(_) => Rect::from_size(bounds.size()),
        }
    }

    /// Ends every cast session `client` started.
    pub(crate) fn stop_casts_of(&mut self, client: ClientId) {
        if let Some(owner) = self.capture.portal_owners.get(&client).copied()
            && self.capture.table.close_owner(owner) > 0
        {
            log::info!(
                area = "capture",
                "the screen casts of a connection that went away ended"
            );
            self.publish();
        }
    }

    /// Points screen casts at the PipeWire daemon listening on `socket`, when one is named.
    pub(crate) fn use_pipewire_socket(&mut self, socket: Option<std::path::PathBuf>) {
        if let Some(socket) = socket {
            self.capture.pipewire = PipewireExport::with_socket(socket);
        }
    }

    /// Runs once per loop iteration: advances the capture tick and cuts every session the
    /// lock has covered. The casts are pumped at the end of the turn ([`State::pump_casts`]), after the frame they
    /// send is drawn.
    pub(crate) fn poll_capture(&mut self) {
        self.capture.tick = self.capture.tick.saturating_add(1);
        self.capture.views = self.composer.views().into_iter().collect();
        self.capture.window_nodes = self
            .wm
            .windows()
            .filter_map(|managed| Some((self.composer.window_node(managed.id)?, managed.id)))
            .collect();
        self.publish_view_pictures();
        let views_gone = self.capture.views_closed();
        if self.capture_allowed() {
            self.follow_window_sizes();
        }
        if (!self.capture_allowed() && self.capture.stop_all()) || views_gone {
            self.publish();
        }
    }

    /// Sends the casts' frames, at the end of the loop's turn, from the frames the turn drew.
    ///
    /// A cast sends a frame when its output presented one it has not sent and its interval (the output's refresh) is
    /// up. While the casts are all that read the frame cache, an output's frame is read back here, for the casts whose
    /// interval is up, and not on every frame drawn: a session that draws faster than its output refreshes costs one
    /// read-back per frame sent. A frame drawn before the interval was up is sent when it is: a one-shot timer wakes
    /// the loop for that moment, so a session that then goes still does not keep its last frame from the cast. A cast
    /// that waits on the daemon (a consumer that paused, or a renegotiation) is woken by the daemon's answer on the
    /// connection the loop watches.
    pub(crate) fn pump_casts(&mut self, backend: &mut dyn gnoblin_backend::Backend<State>) {
        self.watch_cast_connection();
        // A cast that ended gives its GPU buffers back.
        self.capture
            .cast_buffers
            .retain(|session, _| self.capture.pipewire.serves(*session));
        if !self.capture.pipewire.is_live() {
            return;
        }
        let targets = self.capture_targets();
        let started = Instant::now();
        let due: BTreeSet<OutputId> = self
            .capture
            .pipewire
            .due_targets(&self.capture.table)
            .into_iter()
            .filter_map(|target| targets.output(target))
            .collect();
        let cursor = !self.capture.casts_only();
        for output in due {
            let Some(tick) = self.capture.presented.get(&output).copied() else {
                continue;
            };
            if self
                .capture
                .pixels
                .get(&output)
                .is_some_and(|cached| cached.tick == tick)
            {
                continue;
            }
            self.read_back_frame(backend, output, tick, cursor);
            self.capture.cast_stats.read_back += 1;
        }
        let read = Instant::now();
        self.capture.cast_stats.reading += read - started;
        let capture = self.lock_capture(CaptureStream::Granted);
        let tick = self.capture.tick;
        let mut source = PlanePixels {
            targets,
            frames: &self.capture.pixels,
            presented: &self.capture.presented,
            view_drawn: &self.capture.view_drawn,
            backend,
            gpu: &self.capture.cast_buffers,
            with_cursor: cursor,
        };
        let sent = self
            .capture
            .pipewire
            .pump(&mut self.capture.table, tick, capture, &mut source);
        let next = self.capture.pipewire.next_due(&self.capture.table, &source);
        let now = Instant::now();
        let stats = &mut self.capture.cast_stats;
        stats.sent += u32::try_from(sent).unwrap_or(u32::MAX);
        stats.pumping += now - read;
        stats.report(now);
        if let Some(at) = next {
            self.arm_cast_wake(at);
        }
    }

    /// Arms a one-shot timer that wakes the loop at `at`, when a cast's next frame is due, unless one that fires no
    /// later is armed already. The timer does no work of its own: the turn it wakes pumps the casts.
    fn arm_cast_wake(&mut self, at: Instant) {
        if self.capture.cast_wake.is_some_and(|armed| armed <= at) {
            return;
        }
        let Some(handle) = self.loop_handle.clone() else {
            return;
        };
        let inserted = handle.insert_source(Timer::from_deadline(at), |_, (), state: &mut State| {
            if state.capture.cast_wake.is_some_and(|armed| armed <= Instant::now()) {
                state.capture.cast_wake = None;
            }
            TimeoutAction::Drop
        });
        match inserted {
            Ok(_) => self.capture.cast_wake = Some(at),
            Err(error) => log::warn!(
                area = "capture",
                ?error,
                "the timer for a screen cast's next frame could not be armed"
            ),
        }
    }

    /// Makes the loop watch the casts' PipeWire connection while one is open, and stop when it closes or another
    /// replaced it. The watch handles what the daemon sent; the turn that follows pumps the casts.
    fn watch_cast_connection(&mut self) {
        let open = self.capture.pipewire.events_fd().map(|(number, _)| number);
        if self.capture.cast_events.as_ref().map(|(number, _)| *number) == open {
            return;
        }
        let Some(handle) = self.loop_handle.clone() else {
            return;
        };
        if let Some((_, Some(token))) = self.capture.cast_events.take() {
            handle.remove(token);
        }
        let Some((number, fd)) = self.capture.pipewire.events_fd() else {
            return;
        };
        let watched = fd
            .try_clone_to_owned()
            .map_err(|error| error.to_string())
            .and_then(|fd| {
                handle
                    .insert_source(
                        Generic::new(fd, Interest::READ, Mode::Level),
                        |_, _, state: &mut State| {
                            state.capture.pipewire.dispatch();
                            Ok(PostAction::Continue)
                        },
                    )
                    .map_err(|error| error.error.to_string())
            });
        let token = watched
            .map_err(|error| {
                log::warn!(
                    area = "capture",
                    %error,
                    "the screen casts' PipeWire connection is not watched; a cast waiting on the daemon is pumped on \
                     the loop's next turn"
                );
            })
            .ok();
        self.capture.cast_events = Some((number, token));
    }

    /// Publishes the picture each View drew this frame, and tells capture that a View
    /// whose picture is new has changed everywhere, so its next frame reports the whole
    /// of it. The picture is compared by identity: the composer hands back the same
    /// `Arc` for as long as a View is not redrawn.
    pub(crate) fn publish_view_pictures(&mut self) {
        let mut pictures: BTreeMap<NodeId, Arc<Image>> = self.composer.view_pictures().into_iter().collect();
        // A View drawn on the GPU has no picture on the CPU until a consumer reads it back.
        pictures.extend(
            self.capture
                .view_readbacks
                .iter()
                .map(|(view, (_, picture))| (*view, Arc::clone(picture))),
        );
        if !self.capture.table.is_empty() {
            let tick = self.capture.tick;
            for (view, picture) in &pictures {
                let unchanged = self
                    .capture
                    .view_pictures
                    .get(view)
                    .is_some_and(|previous| Arc::ptr_eq(previous, picture));
                if !unchanged {
                    let target = self.capture.picture_target(*view);
                    self.capture.table.note_damage(target, Rect::from_size(picture.size()));
                    self.capture.view_drawn.insert(*view, tick);
                }
            }
        }
        self.capture.view_drawn.retain(|view, _| pictures.contains_key(view));
        self.capture.view_pictures = pictures;
    }

    /// Notes that `output` presented a frame, and reads it back while a capture reads the cache.
    ///
    /// The frame hook calls this after the output presented. With no session open and no screencopy frame waiting,
    /// nothing is read back and the output's cached frame, now stale, is dropped: a readback per drawn frame for a
    /// cache nobody reads cost the software renderer two whole-buffer copies a frame and a GPU renderer two stalls. A
    /// session opened before the next frame is given the frame on screen by [`State::refresh_capture_cache`]. While
    /// the screen casts are all that read the cache, nothing is read back here either: a cast reads the frame when its
    /// interval is up ([`State::pump_casts`]).
    pub(crate) fn capture_frame(&mut self, backend: &mut dyn gnoblin_backend::Backend<State>, output: OutputId) {
        let tick = self.capture.tick;
        self.capture.presented.insert(output, tick);
        if !self.capture_in_use() {
            self.capture.pixels.remove(&output);
            return;
        }
        if self.capture.casts_only() {
            self.capture.cast_stats.drawn += 1;
            return;
        }
        self.read_back_frame(backend, output, tick, true);
    }

    /// Makes the frame cache match what reads it, at the end of the loop's turn: emptied when nothing does, and
    /// filled for each output that has presented but has no frame cached when something does. A session or screencopy
    /// frame opened during the turn is given the frame on screen this way, read from the backend's last drawn frame,
    /// before its client can ask for a copy. A frame cached for the casts alone, or one older than the frame on screen
    /// (the casts did not read every frame), is read again then. While the casts are all that read the cache, they
    /// read it themselves.
    pub(crate) fn refresh_capture_cache(&mut self, backend: &mut dyn gnoblin_backend::Backend<State>) {
        if !self.capture_in_use() {
            self.capture.pixels.clear();
            return;
        }
        if self.capture.casts_only() {
            return;
        }
        let stale: Vec<(OutputId, Tick)> = self
            .capture
            .presented
            .iter()
            .filter(|(output, tick)| {
                self.capture
                    .pixels
                    .get(output)
                    .is_none_or(|cached| cached.for_casts || cached.tick != **tick)
            })
            .map(|(output, tick)| (*output, *tick))
            .collect();
        for (output, tick) in stale {
            self.read_back_frame(backend, output, tick, true);
        }
    }

    /// Reads `output`'s last drawn frame back into the cache, stamped with the tick it was presented at, and the same
    /// frame with the cursor when `cursor` is set (a screencopy may ask for it; a cast never does).
    fn read_back_frame(
        &mut self,
        backend: &mut dyn gnoblin_backend::Backend<State>,
        output: OutputId,
        tick: Tick,
        cursor: bool,
    ) {
        let Some(image) = backend.capture(output, false) else {
            return;
        };
        // The cursor is only drawn on an output the pointer is over, so the second
        // readback is paid only there.
        let cursored = if cursor && self.pointer_cursor(output).is_some() {
            backend.capture(output, true)
        } else {
            None
        };
        self.capture.pixels.insert(
            output,
            Cached {
                image,
                cursored,
                tick,
                for_casts: !cursor,
            },
        );
    }

    /// The bytes capture keeps of `output`'s last presented frame: zero for an output that has not presented.
    pub(crate) fn capture_cache_bytes(&self, output: OutputId) -> u64 {
        self.capture.pixels.get(&output).map_or(0, Cached::bytes)
    }

    /// Whether anything reads the frame cache now or may before the next frame: an open session of an output (a stream,
    /// a portal cast) or a screencopy frame that has not been answered. A session of a window or a View reads its own
    /// picture.
    fn capture_in_use(&self) -> bool {
        self.capture.reads_output_frames()
    }

    /// The bytes capture keeps that the budget may take back: a frame the last capture left in the turn it ended,
    /// which the end of the turn drops anyway; none while something reads the cache.
    pub(crate) fn capture_cache_reclaimable(&self) -> u64 {
        if self.capture_in_use() {
            return 0;
        }
        self.capture
            .pixels
            .values()
            .map(Cached::bytes)
            .fold(0, u64::saturating_add)
    }

    /// Gives the frame cache back to the budget when nothing reads it, and returns the bytes freed. A capture that
    /// opens later has the cache made again at the end of its turn ([`State::refresh_capture_cache`]).
    pub(crate) fn evict_capture_cache(&mut self) -> u64 {
        let freed = self.capture_cache_reclaimable();
        if freed > 0 {
            self.capture.pixels.clear();
        }
        freed
    }

    /// How many outputs capture holds a frame for, which is the number of outputs the session has unless an entry
    /// outlived its output.
    #[cfg(test)]
    pub(crate) fn capture_cached_outputs(&self) -> usize {
        self.capture.pixels.len()
    }

    /// Opens a session that captures `output`, as a client's `ext-image-copy-capture` session does, for a test that
    /// needs the frame cache read.
    #[cfg(test)]
    pub(crate) fn open_output_capture(&mut self, output: OutputId) -> SessionId {
        let format = Format::new(Size::new(1, 1), 4, PixelFormat::Argb8888).expect("a one-pixel format");
        self.capture.table.open(
            ClientId::default(),
            Target::Output(output),
            CaptureStream::Requested,
            format,
        )
    }

    /// Closes a session [`State::open_output_capture`] opened.
    #[cfg(test)]
    pub(crate) fn close_capture(&mut self, session: SessionId) {
        self.capture.table.close(session);
    }

    /// Drops the frame capture kept for an output the session no longer has. The cache is keyed by output id and ids
    /// are never reused, so an entry left behind would hold a full frame for the rest of the session.
    pub(crate) fn forget_capture_frame(&mut self, output: OutputId) {
        self.capture.pixels.remove(&output);
        self.capture.presented.remove(&output);
    }

    /// Tells capture that part of an output changed, so the next frame reports it.
    pub(crate) fn note_capture_damage(&mut self, output: OutputId, damage: &[Rect]) {
        if self.capture.table.is_empty() {
            return;
        }
        let target = Target::Output(output);
        for rect in damage {
            self.capture.table.note_damage(target, *rect);
        }
    }

    /// Where a target is now, in its own physical pixels.
    pub(crate) fn capture_bounds(&self, target: Target) -> Option<Rect> {
        self.capture_targets().bounds(target)
    }

    /// Where a target is now in display pixels (`shown`), or in the pixels of the frame its output composed.
    pub(crate) fn capture_bounds_at(&self, target: Target, shown: bool) -> Option<Rect> {
        self.capture_targets_at(shown).bounds(target)
    }

    /// Where every target is now, in the pixels of the frame each output composed.
    pub(super) fn capture_targets(&self) -> Targets {
        self.capture_targets_at(false)
    }

    /// Where every target is now: in display pixels with `shown`, in composed pixels without.
    pub(super) fn capture_targets_at(&self, shown: bool) -> Targets {
        let scale_of = |output| {
            if shown {
                self.display_scale(output)
            } else {
                self.output_scale(output)
            }
        };
        let mut targets = Targets {
            views: self.capture.views.clone(),
            view_pictures: self.capture.view_pictures.clone(),
            ..Targets::default()
        };
        for output in self.output_ids() {
            let (Some(rect), Some(scale)) = (self.output_rect(output), scale_of(output)) else {
                continue;
            };
            targets.outputs.insert(output, scale_size(rect.size(), scale));
        }
        for managed in self.wm.windows() {
            let Some(picture) = self.composer.window_picture(managed.id) else {
                continue;
            };
            targets.windows.insert(
                managed.id,
                CapturedWindow {
                    output: managed.output,
                    node: picture.node,
                    size: picture.pixels(),
                },
            );
        }
        targets
    }

    /// Opens the one-frame session a screencopy frame is and takes its claim, or `None` when the session refuses it.
    fn open_screencopy(
        &mut self,
        owner: ClientId,
        output: OutputId,
        format: Format,
        tick: Tick,
    ) -> Option<(SessionId, FrameClaim)> {
        let session = self
            .capture
            .table
            .open(owner, Target::Output(output), CaptureStream::Requested, format);
        match self.capture.table.request(session, BufferId::new(1), tick) {
            Ok(claim) => Some((session, claim)),
            Err(refusal) => {
                self.capture.table.close(session);
                log::debug!(
                    area = "capture",
                    reason = refusal.as_str(),
                    "the frame could not be claimed"
                );
                None
            }
        }
    }

    /// Closes a screencopy frame's session and answers what was copied and when it was presented, or `None` when the
    /// frame was refused.
    fn close_screencopy(
        &mut self,
        session: SessionId,
        outcome: CaptureOutcome,
        presented: Tick,
    ) -> Option<(Rect, Tick)> {
        self.capture.table.close(session);
        match outcome {
            CaptureOutcome::Copied(report) => Some((report.region, presented)),
            CaptureOutcome::Refused(refusal) => {
                log::debug!(area = "capture", reason = refusal.as_str(), "the frame was refused");
                None
            }
        }
    }

    /// Copies a screencopy frame's region of an output into its buffer through the session rules.
    ///
    /// One screencopy object is one frame, so the session lasts exactly this copy; the
    /// damage it reports is therefore the whole region, which is what this protocol's
    /// clients expect. The lock's answer and the tick are read here, at the copy.
    pub(crate) fn copy_into_buffer(&mut self, copy: ShmCopy) -> Option<(Rect, Tick)> {
        let ShmCopy {
            owner,
            output,
            buffer,
            format,
            offset,
            with_cursor,
        } = copy;
        let capture = self.lock_capture(CaptureStream::Requested);
        let tick = self.capture.tick;
        let (session, claim) = self.open_screencopy(owner, output, format, tick)?;
        // A screencopy client sizes its buffer from the output's mode, so it is given the frame the display shows: a
        // supersampled output's composed frame is averaged down to the mode. `ext-image-copy-capture` and the casts
        // negotiate their size and are given the composed frame.
        let targets = self.capture_targets_at(true);
        let mut source = CapturePixels {
            targets,
            frames: &self.capture.pixels,
            buffer,
            offset,
            with_cursor,
            shown: self
                .output_supersampled(output)
                .then(|| self.display_extent(output))
                .flatten(),
        };
        let presented = source.presented(Target::Output(output)).unwrap_or(tick);
        let outcome = self.capture.table.capture(claim, tick, capture, &mut source);
        self.close_screencopy(session, outcome, presented)
    }
}

/// A logical extent as physical pixels.
fn scale_size(size: Size, scale: f64) -> Size {
    Size::new(scale_extent(size.width, scale), scale_extent(size.height, scale))
}

/// One logical extent as physical pixels.
fn scale_extent(value: u32, scale: f64) -> u32 {
    let physical = f64::from(value) * scale;
    if physical.is_finite() && physical > 0.0 {
        physical.round() as u32
    } else {
        0
    }
}
