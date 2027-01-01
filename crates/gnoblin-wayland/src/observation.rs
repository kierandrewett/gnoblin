//! The window state a test or a diagnostics reader observes.
//!
//! The server owns its policy state on its own thread, so a test cannot borrow it.
//! What it can do is read a snapshot: the server republishes [`SessionSnapshot`] after
//! every change and a caller holds the [`std::sync::Arc`] the server was built
//! with. That is the in-process observation recorder `gnoblin-testkit` will build
//! on, kept here so the first real client test needs nothing else.

use std::collections::BTreeMap;

use gnoblin_lock::State as LockState;
use gnoblin_types::{Insets, OutputId, Rect, Scale, WindowId, WorkspaceId};
use gnoblin_wayland_types::activation::ActivationDenial;

/// One window, as the server last saw it.
#[derive(Clone, PartialEq, Debug)]
pub struct ObservedWindow {
    /// The policy identity of the window.
    pub id: WindowId,
    /// The title the client last sent.
    pub title: String,
    /// The application id the client last sent.
    pub app_id: String,
    /// Whether the client has committed a buffer, so the window is drawn.
    pub mapped: bool,
    /// Whether the window manager considers the window visible now.
    pub visible: bool,
    /// Whether the window holds keyboard focus.
    pub focused: bool,
    /// The window's frame rectangle in global logical coordinates.
    pub geometry: Rect,
    /// The pid of the process behind the window's client, read from the socket's
    /// credentials. `None` for an X11 window, a client whose credentials could not be
    /// read, and a client that has gone. Never derived from the app id or the title.
    pub pid: Option<u32>,
    /// The icon name the client set with `xdg-toplevel-icon-v1`, if any.
    pub icon_name: Option<String>,
    /// How many icon buffers the client attached with `xdg-toplevel-icon-v1`.
    pub icon_buffer_count: usize,
    /// The tag the client set with `xdg-toplevel-tag-v1`, if any.
    pub tag: Option<String>,
    /// Whether the window is a modal dialog: a parented toplevel that asked to be modal.
    /// The window manager enforces it: while the window is open its parent cannot take focus.
    pub modal: bool,
    /// Whether the client has missed its liveness ping for longer than the check-alive timeout.
    pub unresponsive: bool,
    /// The window this one is a transient of, set by `xdg-foreign` or the client's parent.
    pub transient_for: Option<WindowId>,
    /// The buffer scale the client committed its surface with; 1 for an X11 window.
    pub buffer_scale: f64,
    /// Whether the window is an X11 window.
    pub xwayland: bool,
    /// How many times a second the client committed in the last second (`window_rates.rs`); 0 when it committed nothing.
    pub commit_rate: f64,
}

/// One layer surface, as the server last saw it.
///
/// A layer surface is not a window: it has no work-area constraint, no stacking place
/// in the window manager and no identity there. What it has is a namespace, a layer, a
/// rectangle and, when its anchors make it a strip against one edge, an exclusive zone
/// the work area leaves out.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ObservedLayer {
    /// The namespace the client named, which is how a plugin recognises its own bars.
    pub namespace: String,
    /// `background`, `bottom`, `top` or `overlay`.
    pub layer: String,
    /// The rectangle it occupies in global logical coordinates.
    pub rect: Rect,
    /// The exclusive zone as the protocol states it: a positive amount, `0` neutral
    /// and `-1` for a surface that does not care.
    pub exclusive: i32,
    /// Whether it has committed a buffer, which is what "shown" means for one.
    pub mapped: bool,
    /// What it takes out of its output's work area: the strip its exclusive zone asks for along its anchored edge, or the
    /// insets a plugin that places it chose instead (`reserve` on its node).
    pub reserved: Insets,
}

/// The name a session publishes for a lock state: `unlocked`, `covering` (a cover is up
/// or coming down), `locked`, or `failsafe` (the cover is up and no owner can proceed).
#[must_use]
pub const fn lock_state_name(state: LockState) -> &'static str {
    match state {
        LockState::Unlocked => "unlocked",
        LockState::Locking | LockState::Unlocking => "covering",
        LockState::Locked => "locked",
        LockState::CoverFailed => "failsafe",
    }
}

/// What a reader may know about the session lock.
///
/// The answers are the ones the lock announced, so a consumer compares what it
/// holds against them instead of reconstructing the policy: `capture_allowed` is
/// the embargo, not a second opinion about it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LockObservation {
    /// Where the lock is.
    pub state: LockState,
    /// Whether a capture path may produce frames at all. The lock scene is not the
    /// desktop, so a path that cannot tell them apart must refuse while this is
    /// false.
    pub capture_allowed: bool,
}

impl Default for LockObservation {
    fn default() -> Self {
        Self {
            // A session starts unlocked, which is the lock's own initial state.
            state: LockState::Unlocked,
            capture_allowed: true,
        }
    }
}

/// One workspace at one instant: its identity, and what the desktop that holds the tree says of it.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct ObservedWorkspace {
    /// The workspace's policy identity.
    pub id: WorkspaceId,
    /// The id the desktop knows it by (`main`).
    pub desktop_id: String,
    /// The name shown for it.
    pub name: String,
    /// The connector of the output that shows it, empty when none does.
    pub output: String,
    /// Whether it is the active workspace, as a client of `ext-workspace-v1` is told.
    pub active: bool,
}

/// One output at one instant: every property the `gnoblin.output` object publishes.
///
/// A value the backend does not report is published as the schema's documented
/// default (an empty string, zero or `false`), never as invented hardware data.
/// `make` and `model` stay empty until the backend reads them from the EDID.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct ObservedOutput {
    /// The output's policy identity.
    pub id: OutputId,
    /// The connector name of the output, such as `DP-1`.
    pub name: String,
    /// The vendor, as EDID reports it. Empty when the backend has none.
    pub make: String,
    /// The model name. Empty when the backend has none.
    pub model: String,
    /// Every mode the output supports, as `<width>x<height>@<refresh>`. The backend
    /// reports only the mode it drives, so this holds that one mode.
    pub modes: Vec<String>,
    /// The mode currently set; always one of `modes`.
    pub mode: String,
    /// The logical scale the output composes at.
    pub scale: Scale,
    /// The factor the output is composed above its mode; one is none.
    pub supersample: Scale,
    /// The rotation and flip, in Mutter's numbering; `0` is normal.
    pub transform: u32,
    /// Whether this output carries the primary logical monitor.
    pub primary: bool,
    /// Whether the output is driving a logical monitor.
    pub enabled: bool,
    /// The logical rectangle the output occupies.
    pub rect: Rect,
    /// Whether the output is driven in HDR10 (PQ over BT.2020 primaries), as its configuration section asked.
    pub hdr: bool,
    /// Why the backend refused the HDR10 or SDR signal the output's configuration section asked for (its monitor, its
    /// connector or its renderer), or `None` when the output is driven as its section asks.
    pub hdr_refused: Option<String>,
    /// The frame timing of the last period the compositor published (`frame_stats.rs`), or `None` before the output
    /// presented frames.
    pub frames: Option<gnoblin_backend::render::compose::FrameSummary>,
    /// What draws the output, as the driver reports it; the default (all empty) before its renderer is made.
    pub renderer: gnoblin_render_frame::identity::RendererIdentity,
    /// What its renderer and capture hold in GPU memory, as the screen node last published it (`gpu_memory.rs`).
    pub memory: gnoblin_backend::render::compose::OutputMemory,
}

/// How many of the things a session counts there are now: the figures `session` publishes besides what the snapshot's lists
/// give (its windows and layer surfaces).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ObservedCounts {
    /// The connections to the Wayland socket.
    pub clients: usize,
    /// The popups open, of windows and of layer surfaces.
    pub popups: usize,
}

/// What the pointer is over, as the `seat` object's `pointer_surface` names it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PointerSurface {
    /// The bare background, or no output.
    #[default]
    None,
    /// A window's surface.
    Window,
    /// A menu or tooltip of a window or of a layer surface.
    Popup,
    /// A layer surface, such as a bar or a launcher.
    Layer,
    /// A node a plugin drew.
    Plugin,
}

impl PointerSurface {
    /// The name the `seat` object publishes.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Window => "window",
            Self::Popup => "popup",
            Self::Layer => "layer",
            Self::Plugin => "plugin",
        }
    }
}

/// Who owns the surface the pointer is over.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PointerOwner {
    /// Nothing is under the pointer.
    #[default]
    None,
    /// An application: the window's application id, its process name, or a layer surface's namespace; empty when none is known.
    Client(String),
    /// A plugin drew it: the node it drew. The plugin's name is the plugin host's to say, which the session reads from it.
    Plugin(u64),
}

/// The main seat at one instant: its pointer, what is under it, and its keyboard. The `seat` object publishes it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ObservedSeat {
    /// The connector name of the output the pointer is on, empty while it is over none.
    pub pointer_output: String,
    /// The pointer's position from that output's top-left corner, in logical pixels.
    pub pointer_x: f64,
    /// See [`ObservedSeat::pointer_x`].
    pub pointer_y: f64,
    /// What the pointer is over.
    pub surface: PointerSurface,
    /// Whose it is.
    pub owner: PointerOwner,
    /// The XKB layout in use, empty while the configuration names none.
    pub layout: String,
    /// The modifiers in effect, by the names the `seat` object publishes, in its order.
    pub modifiers: Vec<&'static str>,
}

/// Where a window menu should appear, in output logical coordinates.
///
/// A point has zero size. A client's anchor for a titlebar button is that button's
/// rectangle, so the menu can open beside it rather than over it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuAnchor {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

impl MenuAnchor {
    /// An anchor covering the given rectangle.
    #[must_use]
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self { x, y, width, height }
    }

    /// A zero-size anchor at a point.
    #[must_use]
    pub const fn point(x: i32, y: i32) -> Self {
        Self::new(x, y, 0, 0)
    }

    /// The anchor's left edge.
    #[must_use]
    pub const fn x(&self) -> i32 {
        self.x
    }

    /// The anchor's top edge.
    #[must_use]
    pub const fn y(&self) -> i32 {
        self.y
    }

    /// The anchor's width; zero for a point.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// The anchor's height; zero for a point.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }
}

/// One window change a control request asks for, in the terms the loop applies them.
///
/// A change carries the value the caller set rather than a toggle, so repeating a request
/// is a no-op instead of undoing the first one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowChange {
    /// Ask the window to close, as its close button does.
    Close,
    /// Minimise the window, or restore it.
    Minimised(bool),
    /// Maximise the window, or restore it.
    Maximised(bool),
    /// Fullscreen the window, or restore it.
    Fullscreen(bool),
    /// Move the window's top-left corner to a global logical point, keeping its size.
    MoveTo { x: i32, y: i32 },
    /// Resize the window to a logical extent, keeping its position.
    Resize { width: u32, height: u32 },
    /// Move the window, and its transient children, to a workspace.
    Workspace(WorkspaceId),
    /// Move the window, and its transient children, to an output.
    Output(OutputId),
}

/// Why the loop did not apply a [`WindowChange`]. A caller is told the reason, so a request
/// the window manager rejects is never reported as done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowChangeRefusal {
    /// The window closed before the loop reached the request.
    Gone,
    /// The workspace or output the request names is no longer declared or connected.
    UnknownTarget,
    /// The window is fullscreen, so a move, resize or maximise has no free rectangle to act on.
    NotFloating,
    /// The window is a transient, so it moves only with its parent when it changes workspace.
    TransientFollowsParent,
    /// The window manager refuses the change for another reason, such as an output or
    /// workspace state that does not allow it.
    Refused,
}

/// One change to how the compositor draws a window, as the plugin's window methods set it.
///
/// These are the plugin's own values. The window rule's opacity and the placement animations
/// are separate and multiply with them, so setting one never overwrites another. Each value
/// carries the amount the caller set, so repeating a request is a no-op.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WindowVisual {
    /// The drawn opacity, from 0 (invisible) to 1 (opaque).
    Opacity(f64),
    /// The drawn scale about the window's centre.
    Scale(f64),
    /// The drawn offset, in logical pixels, from where the window is placed.
    Offset { x: f64, y: f64 },
    /// Every plugin visual back to its default.
    Reset,
}

/// Why the loop did not apply a [`WindowVisual`]. A caller is told the reason, so a value
/// the compositor cannot draw is never reported as done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowVisualRefusal {
    /// The window closed before the loop reached the request.
    Gone,
    /// The session is locked, and the window's drawing does not change while it is.
    Locked,
    /// The value lies outside the range its method documents, or is not a number.
    OutOfRange,
}

/// What the loop found when a window's `present` request reached it. The wait for a quiet
/// session belongs to the caller, which asks again until the answer is final, so only
/// `Focused` is a completed request and every other variant names why it is not yet, or
/// no longer, possible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentAnswer {
    /// The window closed, so there is nothing to focus.
    Gone,
    /// The session is covered by a lock, so nothing is focused.
    Locked,
    /// The window is not on screen, so it cannot take focus yet.
    NotShown,
    /// Input reached a window within the quiet period, so the user may be typing.
    Typing,
    /// The focus request was carried out: `true` when the window holds focus now, `false`
    /// when the focus policy declined it.
    Focused(bool),
}

/// Who asked for a window menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuSource {
    /// A client sent `xdg_toplevel.show_window_menu` with a serial the session issued.
    Client,
    /// An extension called `window.request_menu`.
    Extension,
}

impl MenuSource {
    /// The name the `menu_requested` signal carries in its `source` field.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::Extension => "extension",
        }
    }
}

/// One request for a window's menu, as the `menu_requested` signal reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuRequest {
    window: WindowId,
    seq: u64,
    anchor: MenuAnchor,
    source: MenuSource,
    seat: String,
}

impl MenuRequest {
    /// A request numbered `seq`. Numbers only grow, which is how a reader tells a request
    /// it has published from one it has not.
    #[must_use]
    pub fn new(window: WindowId, seq: u64, anchor: MenuAnchor, source: MenuSource, seat: &str) -> Self {
        Self {
            window,
            seq,
            anchor,
            source,
            seat: seat.to_owned(),
        }
    }

    /// The window whose menu was asked for.
    #[must_use]
    pub fn window(&self) -> WindowId {
        self.window
    }

    /// This request's sequence number.
    #[must_use]
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// Where the menu should appear.
    #[must_use]
    pub fn anchor(&self) -> MenuAnchor {
        self.anchor
    }

    /// Who asked.
    #[must_use]
    pub fn source(&self) -> MenuSource {
        self.source
    }

    /// The seat that asked.
    #[must_use]
    pub fn seat(&self) -> &str {
        &self.seat
    }
}

/// The window state at one instant.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct SessionSnapshot {
    /// Every managed window, keyed by identity. Read through [`SessionSnapshot::window`] or [`SessionSnapshot::windows`].
    pub(crate) windows: BTreeMap<WindowId, ObservedWindow>,
    /// The outputs the session presents on.
    pub(crate) outputs: Vec<OutputId>,
    /// Every workspace the window manager arranges.
    pub(crate) workspaces: Vec<ObservedWorkspace>,
    /// Every output the session presents on, with the properties it publishes.
    pub(crate) output_details: Vec<ObservedOutput>,
    /// The logical rectangle each output occupies, so a reader can map a layout point onto it.
    pub(crate) output_rects: Vec<(OutputId, Rect)>,
    /// The window holding keyboard focus, if any.
    pub(crate) focus: Option<WindowId>,
    /// The windows in stacking order, topmost first. A raise moves a window to index 0.
    pub(crate) stack: Vec<WindowId>,
    /// The session lock's state and the capture embargo it announced.
    pub(crate) lock: LockObservation,
    /// The layer surfaces, in creation order. Read through [`SessionSnapshot::layers`].
    pub(crate) layers: Vec<ObservedLayer>,
    /// The last refused activation, if one happened. Read through [`SessionSnapshot::activation_denied`].
    pub(crate) activation_denied: Option<ActivationDenial>,
    /// The mime types of the current clipboard selection, when there is one.
    pub(crate) selection: Option<Vec<String>>,
    /// The mime types of the current primary selection, when there is one.
    pub(crate) primary_selection: Option<Vec<String>>,
    /// How many times a client rang the session bell.
    ///
    /// A bell is an event and not a property: nothing reads "the bell is now at
    /// seven", a reader reacts to the change. The counter is what makes the change
    /// observable to a reader that holds a snapshot and can compare it, and it is
    /// `gtk_shell1.system_bell` and `wl_display`'s own bell path that raise it.
    pub(crate) bells: u64,
    /// How many capture sessions are open.
    ///
    /// The plan's capture card needs it: a session ends when the client that opened it
    /// disconnects, so a crashed adapter leaves this at zero rather than leaving a stream
    /// running that nothing can close.
    pub(crate) capture_sessions: usize,
    /// Milliseconds since the last input event, in whole seconds, as the `idle` object's `idle_ms` reports.
    pub(crate) idle_ms: u64,
    /// How many idle inhibitors hold idle off, as the `idle` object's `inhibitors` reports.
    pub(crate) inhibitors: usize,
    /// The window menu requests made recently, oldest first, capped at the state's kept
    /// count. A request is an event, so a reader publishes each one once by its sequence
    /// number rather than diffing this list against its last snapshot.
    pub(crate) menu_requests: Vec<MenuRequest>,
    /// The main seat's pointer and keyboard, as of the last time they were published (`seat_figures.rs`).
    pub(crate) seat: ObservedSeat,
    /// How many clients are connected and popups open, as of the last time they were counted (`seat_figures.rs`).
    pub(crate) counts: ObservedCounts,
}

impl SessionSnapshot {
    /// How many clients are connected and popups open.
    #[must_use]
    pub fn counts(&self) -> ObservedCounts {
        self.counts
    }

    /// The main seat's pointer and keyboard. It is read at most four times a second, so it may be a moment behind the rest.
    #[must_use]
    pub fn seat(&self) -> &ObservedSeat {
        &self.seat
    }

    /// The same snapshot with counts, for a reader that replays events.
    #[must_use]
    pub fn with_counts(mut self, counts: ObservedCounts) -> Self {
        self.counts = counts;
        self
    }

    /// The same snapshot with a seat, for a reader that replays events.
    #[must_use]
    pub fn with_seat(mut self, seat: ObservedSeat) -> Self {
        self.seat = seat;
        self
    }

    /// How many times a client rang the bell since the session started.
    #[must_use]
    pub fn bells(&self) -> u64 {
        self.bells
    }

    /// How many capture sessions are open.
    #[must_use]
    pub fn capture_sessions(&self) -> usize {
        self.capture_sessions
    }

    /// Milliseconds since the last input event, in whole seconds.
    #[must_use]
    pub fn idle_ms(&self) -> u64 {
        self.idle_ms
    }

    /// How many idle inhibitors hold idle off.
    #[must_use]
    pub fn inhibitors(&self) -> usize {
        self.inhibitors
    }

    /// Every managed window, in policy identity order.
    pub fn windows(&self) -> impl Iterator<Item = &ObservedWindow> {
        self.windows.values()
    }

    /// One window, if it is managed.
    #[must_use]
    pub fn window(&self, id: WindowId) -> Option<&ObservedWindow> {
        self.windows.get(&id)
    }

    /// How many windows are managed.
    #[must_use]
    pub fn len(&self) -> usize {
        self.windows.len()
    }

    /// Whether no window is managed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.windows.is_empty()
    }

    /// The window holding keyboard focus.
    #[must_use]
    pub fn focused(&self) -> Option<&ObservedWindow> {
        self.focus.and_then(|id| self.windows.get(&id))
    }

    /// The identity of the focused window.
    #[must_use]
    pub fn focus(&self) -> Option<WindowId> {
        self.focus
    }

    /// The windows in stacking order, topmost first.
    #[must_use]
    pub fn stacking(&self) -> &[WindowId] {
        &self.stack
    }

    /// The outputs the server presents on.
    #[must_use]
    pub fn outputs(&self) -> &[OutputId] {
        &self.outputs
    }

    /// Every workspace the window manager arranges.
    #[must_use]
    pub fn workspaces(&self) -> &[ObservedWorkspace] {
        &self.workspaces
    }

    /// Every output with its connector name and the properties it publishes.
    #[must_use]
    pub fn output_details(&self) -> &[ObservedOutput] {
        &self.output_details
    }

    /// The logical rectangle an output occupies, if the session presents on it.
    #[must_use]
    pub fn output_rect(&self, output: OutputId) -> Option<Rect> {
        self.output_rects
            .iter()
            .find(|(id, _)| *id == output)
            .map(|(_, rect)| *rect)
    }

    /// The one managed window, when a test knows there is exactly one.
    #[must_use]
    pub fn only(&self) -> Option<&ObservedWindow> {
        if self.windows.len() == 1 {
            self.windows.values().next()
        } else {
            None
        }
    }

    /// The window with this title, if it is managed.
    #[must_use]
    pub fn titled(&self, title: &str) -> Option<&ObservedWindow> {
        self.windows.values().find(|window| window.title == title)
    }

    /// Where the session lock is.
    #[must_use]
    pub fn lock_state(&self) -> LockState {
        self.lock.state
    }

    /// Whether anything is hidden. This is `ScreenSaver.GetActive`.
    #[must_use]
    pub fn lock_active(&self) -> bool {
        self.lock.state.is_active()
    }

    /// Whether a capture path may produce frames at all.
    #[must_use]
    pub fn capture_allowed(&self) -> bool {
        self.lock.capture_allowed
    }

    /// The layer surfaces, in creation order.
    #[must_use]
    pub fn layers(&self) -> &[ObservedLayer] {
        &self.layers
    }

    /// The layer surface of one namespace, when a test knows there is exactly one.
    #[must_use]
    pub fn layer(&self, namespace: &str) -> Option<&ObservedLayer> {
        self.layers.iter().find(|layer| layer.namespace == namespace)
    }

    /// The last refused activation, if one happened and nothing has refused since.
    #[must_use]
    pub fn activation_denied(&self) -> Option<&ActivationDenial> {
        self.activation_denied.as_ref()
    }

    /// The mime types of the current clipboard selection, when there is one.
    #[must_use]
    pub fn selection(&self) -> Option<&[String]> {
        self.selection.as_deref()
    }

    /// The mime types of the current primary selection, when there is one.
    #[must_use]
    pub fn primary_selection(&self) -> Option<&[String]> {
        self.primary_selection.as_deref()
    }
}

/// A reader outside the loop that wants to know when the session's state changed.
///
/// The snapshot is whole state rather than a diff, so the reader is free to miss a
/// notification — coalescing two into one is correct, because it reads the latest
/// snapshot anyway. What the contract does promise is that the snapshot is already
/// stored when this is called, and that it is the state the session has now.
///
/// Implementations must not block: the call happens inside the loop's own turn, so
/// an observer that waits for the loop would deadlock it. A coalescing channel is the
/// intended shape — one queued "look again", not one message per publish.
///
/// It is [`std::fmt::Debug`] so a [`crate::Config`] holding one can still be
/// formatted, which is what makes a start-up failure readable.
pub trait Observer: Send + Sync + std::fmt::Debug {
    /// The snapshot was replaced; `snapshot` is what it now holds.
    fn published(&self, snapshot: &SessionSnapshot);
}

impl SessionSnapshot {
    /// The same snapshot with the outputs it presents on, for a test or a recorded replay.
    #[must_use]
    pub fn with_output_details(mut self, outputs: Vec<ObservedOutput>) -> Self {
        self.output_details = outputs;
        self
    }

    /// The same snapshot with a bell count, for a reader that replays events.
    ///
    /// A session builds its own snapshot; this is what a test or a recorded replay needs
    /// to state that a bell rang, and it is the only way the count is set from outside
    /// the session.
    #[must_use]
    pub fn with_bells(mut self, bells: u64) -> Self {
        self.bells = bells;
        self
    }

    /// The same snapshot with a lock state, for a reader that replays events or a test that
    /// needs the lock in a given state. A session reports its own lock state.
    #[must_use]
    pub fn with_lock_state(mut self, state: LockState) -> Self {
        self.lock.state = state;
        self
    }

    /// The same snapshot with window menu requests, for a reader that replays events.
    #[must_use]
    pub fn with_menu_requests(mut self, requests: Vec<MenuRequest>) -> Self {
        self.menu_requests = requests;
        self
    }

    /// The window menu requests this snapshot carries, oldest first.
    #[must_use]
    pub fn menu_requests(&self) -> &[MenuRequest] {
        &self.menu_requests
    }

    /// Assemble a snapshot from its parts.
    ///
    /// A session builds its own snapshot in [`crate::State`]; this is for a reader
    /// that replays one it recorded and for a test that needs a state without a
    /// session. The lock state is the released default, because a snapshot built
    /// here describes no lock; a caller that has a lock state reads it from the
    /// session that announced it.
    #[must_use]
    pub fn from_parts(
        outputs: Vec<OutputId>,
        focus: Option<WindowId>,
        windows: Vec<ObservedWindow>,
    ) -> SessionSnapshot {
        SessionSnapshot {
            windows: windows.into_iter().map(|window| (window.id, window)).collect(),
            outputs,
            workspaces: Vec::new(),
            output_details: Vec::new(),
            output_rects: Vec::new(),
            focus,
            stack: Vec::new(),
            lock: LockObservation::default(),
            layers: Vec::new(),
            activation_denied: None,
            selection: None,
            primary_selection: None,
            bells: 0,
            menu_requests: Vec::new(),
            capture_sessions: 0,
            idle_ms: 0,
            inhibitors: 0,
            seat: ObservedSeat::default(),
            counts: ObservedCounts::default(),
        }
    }
}
