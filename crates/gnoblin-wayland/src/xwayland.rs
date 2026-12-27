//! Xwayland: the process, the X11 window manager and the policy seam.
//!
//! `gnoblin-xwayland` owns the decisions: the start parameters, the restart policy and
//! the X11 window table. This module is the Wayland half, which has to live here because
//! it needs the display, the event loop and the seat:
//!
//! - **The process.** [`smithay::xwayland::XWayland::spawn`] starts the server, creates
//!   the X11 socket pair and the `DISPLAY` lock file, and inserts the Xwayland client into
//!   this display. The readiness pipe is polled from the frame loop, so an instance that
//!   never becomes ready is caught by the policy's deadline rather than by a hang.
//! - **The window manager.** [`smithay::xwayland::xwm::X11Wm`] is the X11 window manager
//!   proper: it takes the root window, honours the ICCCM and EWMH properties and reports
//!   what X11 clients do. Its callbacks are the only place X11 windows become
//!   [`gnoblin_backend::x11::NodeChange`]s.
//! - **The policy.** Every callback builds a plain
//!   [`gnoblin_backend::x11::WindowEvent`], asks the configured
//!   [`gnoblin_backend::x11::Windows`] what it means and performs the answer: the changes
//!   open, rename, place and close the same window node a Wayland toplevel gets, and the
//!   X11 requests go through the surface.
//!
//! # Failure modes first
//!
//! Each entry names the test in `crates/gnoblin-xwayland/tests/real_xwayland.rs` unless it
//! says otherwise.
//!
//! 1. **A server that never starts hangs the session.** The policy's startup deadline
//!    turns a silent instance into a failed attempt: `a_start_that_never_becomes_ready_fails`
//!    in the policy's own module, and the restart test covers the loop.
//! 2. **A crash leaves the old windows behind.** A disconnect removes every X11 window
//!    from the manager before the next attempt, because the clients that owned them went
//!    with the server: `killing_xwayland_restarts_it_and_a_fresh_client_works`.
//! 3. **A restart reuses the dead display.** The new instance reports the number it took
//!    and the old display's clients are gone; nothing pretends otherwise.
//! 4. **The X server outlives the session.** Dropping the session drops the process handle
//!    and the X11 connection, which is what ends the server; a session that is never
//!    started has no process at all.
//! 5. **A client's own state request is ignored.** `_NET_WM_STATE` maximise and fullscreen,
//!    `WM_CHANGE_STATE` iconify and a window that maps already holding that state become
//!    [`WindowAsk`]s, which reach the same [`WindowRequest`] an `xdg_toplevel`'s do: the plugin
//!    decides while it holds the tree, the record otherwise, and the answer is written back as
//!    the window's `_NET_WM_STATE` and a configure
//!    (`an_x11_clients_own_state_requests_are_answered_by_the_plugin` and
//!    `without_a_plugin_an_x11_clients_own_state_requests_are_applied_by_the_fallback`). The three
//!    messages Smithay's window manager does not decode (`_NET_CLOSE_WINDOW`,
//!    `_NET_MOVERESIZE_WINDOW`, `_NET_REQUEST_FRAME_EXTENTS`) are read from a second connection
//!    ([`crate::x11_root`]): `an_x11_client_can_move_and_resize_itself_and_ask_for_its_frame`.
//!    A field a request leaves alone, there or in a `ConfigureRequest`, is the one the compositor last asked the window
//!    for, and the server's report of a configure moves no window, so two configures in flight cannot send a window back
//!    to where it was (the window table's failure modes 4 and 9 in `gnoblin-xwayland`).
//! 6. **A menu takes the keyboard.** The keyboard grab handler asks the policy before it
//!    installs a grab, so an override-redirect window's grab is refused when the
//!    configuration does not allow grabs.
//! 7. **A client's size request goes unanswered.** An Xt client such as xterm maps at a placeholder
//!    1x1 and asks for its real size, and draws nothing until it is told it got it. The record
//!    decides the request for a window no plugin has a node for and applies the answer even
//!    while the plugin host holds the tree; a floating window the plugin placed is granted its size at the
//!    plugin's position; a request that is not granted, or whose record refusal is logged at
//!    `warn`, is answered with the geometry the window has; one made before the window maps is
//!    applied: `an_xt_client_that_asks_for_its_size_after_mapping_is_granted_it_without_a_plugin`,
//!    `an_xt_client_that_has_not_drawn_yet_is_granted_its_size_while_a_plugin_holds_the_tree`,
//!    `a_floating_x11_window_is_granted_the_size_it_asks_for_while_a_plugin_holds_the_tree`,
//!    `a_request_the_plugin_does_not_grant_is_answered_with_the_geometry_the_window_has` and
//!    `a_size_asked_for_before_the_window_maps_is_granted`.
//! 8. **An event from a session that ended is acted on.** Smithay never removes its window
//!    manager's event source, and a worker thread keeps reading the X connection into it, so
//!    events the old server had already sent can arrive after the attempt was replaced or
//!    stopped (a configuration commit, a crash). The old manager is kept until its
//!    connection reports it closed, which is the last thing the source delivers, so Smithay
//!    can still read the event, and every callback of a manager that is not the running one
//!    returns without touching the session
//!    (`an_x11_event_that_arrives_after_its_session_was_replaced_is_ignored` and
//!    `an_x11_event_that_arrives_after_its_session_was_stopped_is_ignored`).
//! 9. **An X11 menu or tooltip is never drawn.** An override-redirect window is no window: the
//!    policy never manages it, so it takes no focus, gets no frame, is on no workspace and the
//!    plugins are given no window for it. It is drawn as a popup of the X11 window it belongs to
//!    ([`State::x11_unmanaged_of`]: the window it names in `WM_TRANSIENT_FOR`, else one of its
//!    client's), at the place its client gave it on the X root, so it is drawn above every window
//!    and the `top` layer and under the `overlay` layer, shown and hidden with that window, and the
//!    pointer finds it where it is drawn. Among themselves the menus keep the X server's stacking,
//!    and they are kept over every managed window in the X server, which is the order Xwayland
//!    hands the pointer in. `an_x11_menu_is_drawn_past_its_window_and_takes_the_pointer_there`,
//!    `an_x11_tooltip_away_from_its_window_is_drawn_and_takes_the_pointer` and
//!    `x11_menus_follow_their_moves_and_keep_their_stacking` (gnoblin-bin
//!    `tests/modular/x11_popups.rs`).
//! 10. **An X11 window ignores its own title bar's drag** (#788). A toolkit that draws its own
//!     title bar or border sends `_NET_WM_MOVERESIZE` with the button held. Smithay decodes the
//!     move and the eight resize edges, and they take the path an `xdg_toplevel.move` or
//!     `.resize` takes, with the press that holds the pointer and the edge the client named
//!     ([`State::window_request_to_plugin`]). Covered by the tests in gnoblin-bin
//!     `tests/modular/x11_move_requests.rs`.
//! 11. **Two sessions take the same display.** Smithay takes over a stale display lock in steps that two starts at once
//!     can interleave, in one process or in two, so a session starts its server only while it holds the turn to choose
//!     a display ([`take_start_turn`]). The tests in `real_xwayland.rs` run many sessions at once in one process.
//!
//! # What this slice does not do
//!
//! - An X11 window's pixels reach the scene through the commit of its `wl_surface`, by the
//!   same path a toplevel's do ([`State::x11_committed`]): the node, its title and
//!   application id, its ready announcement and its geometry are the ones a Wayland window
//!   has. A window with no content contributes no layer, which is the same rule a Wayland
//!   window with no buffer follows.
//! - `_NET_WM_MOVERESIZE` with the keyboard actions (`_NET_WM_MOVERESIZE_SIZE_KEYBOARD`,
//!   `_NET_WM_MOVERESIZE_MOVE_KEYBOARD`) and `_NET_WM_MOVERESIZE_CANCEL` is dropped by
//!   Smithay's window manager before it reaches a callback. A drag the pointer holds ends at
//!   the release whatever the client sends.
//! - Above/below, sticky and shade requests from X11 clients are not carried into the
//!   policy, so an X11 client that asks for them keeps its floating geometry.

use std::os::unix::io::OwnedFd;
use std::process::Stdio;
use std::time::{Duration, Instant};

use smithay::input::Seat;
use smithay::input::pointer::CursorIcon;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction, RegistrationToken};
use smithay::reexports::wayland_server::Client;
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle, SERIAL_COUNTER};

use smithay::wayland::selection::SelectionTarget;
use smithay::wayland::selection::data_device::{
    clear_data_device_selection, request_data_device_client_selection, set_data_device_selection,
};
use smithay::wayland::selection::primary_selection::{
    clear_primary_selection, request_primary_client_selection, set_primary_selection,
};
use smithay::wayland::xwayland_keyboard_grab::{
    XWaylandKeyboardGrab, XWaylandKeyboardGrabHandler, XWaylandKeyboardGrabState,
};
use smithay::wayland::xwayland_shell::{XWaylandShellHandler, XWaylandShellState};
use smithay::xwayland::xwm::settings::Value as SettingValue;
use smithay::xwayland::xwm::{Reorder, ResizeEdge, WmWindowProperty, X11Surface, X11Wm, XwmId};
use smithay::xwayland::{XWayland, XWaylandClientData, XwmHandler};

use gnoblin_backend::render::compose::TreeOwner;
use gnoblin_backend::x11::output::{OutputLevel, OutputLevels};
use gnoblin_backend::x11::scale::{OutputScale, client_scale, with_scale};
use gnoblin_backend::x11::{
    self, Launch, NodeChange, Opened, Restart, Session, Start, WindowAsk, WindowEvent, WindowMeta, X11Request,
};
use gnoblin_types::{Rect, Scale, WindowId};
use gnoblin_wm_api::{Open, WindowKind, WmEffect};

use crate::request_drag::resize_cursor;
use crate::selection_bridge::ToWayland;
use crate::state::{State, x11_geometry};
use crate::tree_frame::{RequestEdge, TreeRequest};
use crate::window_request::{Decider, X11Flags, request_of_ask};
use crate::x11_root::{RootMessage, RootWatch};

use crate::log;

/// One Xwayland session, as the compositor runs it.
///
/// The policy half is created once and lives as long as the session; an attempt that
/// dies leaves the policy in place, so the retry ladder and the window manager's
/// knowledge of what was open survive a restart.
pub struct XwaylandSession {
    /// The start and restart policy.
    pub session: Box<dyn Session>,
    /// The X11 window policy.
    pub windows: Box<dyn x11::Windows>,
}

impl XwaylandSession {
    /// A session from the two halves a caller built.
    #[must_use]
    pub fn new(session: Box<dyn Session>, windows: Box<dyn x11::Windows>) -> Self {
        Self { session, windows }
    }
}

impl std::fmt::Debug for XwaylandSession {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("XwaylandSession")
    }
}

/// How often a starting server is looked at when its readiness pipe could not be watched, which is what the loop's old
/// idle timeout did for every start.
const READY_POLL: Duration = Duration::from_millis(100);

/// The directory X servers listen in. Its lock is the turn to choose a display ([`take_start_turn`]).
const X11_SOCKETS: &str = "/tmp/.X11-unix";

/// How soon a session looks again for the turn to start a server while another session has it. A start holds the turn
/// for the few milliseconds Smithay takes to choose a display and start the process.
const TURN_POLL: Duration = Duration::from_millis(20);

/// Another session holds the turn to start an X server ([`take_start_turn`]).
struct TurnTaken;

/// Takes the turn to start an X server: an exclusive `flock` on [`X11_SOCKETS`], held until the returned file is dropped.
///
/// [`XWayland::spawn`] takes the first display whose `/tmp/.X<n>-lock` it can create. A lock whose process is gone it
/// takes over by reading the process id, deleting the file and creating it again; it then deletes the display's socket
/// and binds a new one, and it deletes both by name when the server is dropped. Two sessions that start at once, in one
/// process or in two, can both read the same stale lock: the later one deletes the lock the earlier one has just made,
/// both take the display, its socket leads to the server of the session that bound it last, and the other session's X11
/// clients open their windows on a server it never hears from. Smithay stays at its pinned revision, so every session
/// holds this turn around the call instead: it chooses its display alone, and when it lets the turn go the lock file
/// names its process, which is alive, so the next start passes over that display. An X server that is not a Gnoblin
/// session does not take the turn.
///
/// The turn is taken without waiting: [`Err`] means another session has it, and this one looks again on a later loop
/// turn, so a process that keeps the turn (stopped in a debugger, say) keeps X11 from starting but never stalls the
/// compositor. `Ok(None)` means the directory could not be locked, and the server starts without the turn, as it would
/// with Smithay alone.
fn take_start_turn() -> Result<Option<std::fs::File>, TurnTaken> {
    let directory = match std::fs::File::open(X11_SOCKETS) {
        Ok(directory) => directory,
        Err(error) => {
            log::debug!(area = "xwayland", %error, "the X socket directory could not be opened; the server starts without the turn");
            return Ok(None);
        }
    };
    match directory.try_lock() {
        Ok(()) => Ok(Some(directory)),
        Err(std::fs::TryLockError::WouldBlock) => Err(TurnTaken),
        Err(std::fs::TryLockError::Error(error)) => {
            log::warn!(area = "xwayland", %error, "the X socket directory could not be locked; the server starts without the turn");
            Ok(None)
        }
    }
}

/// The loop's watch of a starting server's readiness pipe.
///
/// The server writes its display number to the pipe when it is ready, and [`Running::advance`] reads it on a turn: nothing
/// else would turn the loop for it, since the server's last request on its Wayland connection comes before the pipe
/// is written. The source does no work of its own; it wakes the loop and the turn reads the pipe. It is edge-triggered,
/// because a pipe whose writer has closed reads as ready for ever and a level-triggered source would spin on it. The
/// source is removed when the watch is dropped, which is when the server answers or its attempt ends.
struct ReadyWatch {
    handle: LoopHandle<'static, State>,
    token: RegistrationToken,
}

impl ReadyWatch {
    /// Watches `process`'s readiness pipe in the loop of `handle`, or [`None`] when it cannot be watched (logged), in
    /// which case [`Running::next_wake`] has the loop look at the server every [`READY_POLL`].
    fn start(handle: &LoopHandle<'static, State>, process: &XWayland) -> Option<Self> {
        let fd = process
            .poll_fd()
            .try_clone_to_owned()
            .inspect_err(
                |error| log::warn!(area = "xwayland", %error, "the server's readiness pipe could not be duplicated"),
            )
            .ok()?;
        let token = handle
            .insert_source(Generic::new(fd, Interest::READ, Mode::Edge), |_, _, _| {
                Ok(PostAction::Continue)
            })
            .inspect_err(|error| {
                log::warn!(
                    area = "xwayland",
                    ?error,
                    "the server's readiness pipe could not be watched"
                )
            })
            .ok()?;
        Some(Self {
            handle: handle.clone(),
            token,
        })
    }
}

impl Drop for ReadyWatch {
    fn drop(&mut self) {
        self.handle.remove(self.token);
    }
}

/// The running attempt, and the tables that belong to it.
///
/// Everything here is dropped with the attempt: a new instance has a new display, a new
/// X11 connection and a new set of windows, and keeping any of the old state would let a
/// destroyed client's window be configured through a socket that is gone.
pub(crate) struct Running {
    /// The start and restart policy.
    session: Box<dyn Session>,
    /// The X11 window policy.
    windows: Box<dyn x11::Windows>,
    /// The running server, while there is one.
    process: Option<XWayland>,
    /// The Xwayland client, until the window manager starts on it.
    client: Option<Client>,
    /// The Xwayland client's id, kept after the window manager takes the client, so a stop
    /// can release it.
    client_id: Option<ClientId>,
    /// A handle on the same client that stays after the window manager takes `client`, so a scale change can still
    /// reach its data (a `ClientId` cannot be turned back into a client).
    scale_client: Option<Client>,
    /// The X11 window manager, once the server answered ready.
    wm: Option<X11Wm>,
    /// The second connection that hears the root-window messages `wm` does not decode, and gives the X input focus.
    root: Option<RootWatch>,
    /// The surface of the X11 window [`RootWatch::focus`] last gave the X input focus to, while one holds it.
    x11_focus: Option<WlSurface>,
    /// The X11 windows, bottom first, in the order [`State::sync_x11_stacking`] last stacked them in the X server.
    x11_stack: Vec<u32>,
    /// The X11 surfaces the manager holds, by policy identity.
    pub(crate) surfaces: std::collections::BTreeMap<gnoblin_types::WindowId, X11Surface>,
    /// The override-redirect windows that are mapped (an X11 app's menus, tooltips and combo lists), bottom first in the
    /// X server's stacking order. None is a window: each is drawn as a popup of the X11 window it belongs to
    /// ([`State::x11_unmanaged_of`]).
    unmanaged: Vec<Unmanaged>,
    /// When the next attempt may start.
    next_start: Option<Instant>,
    /// When the running attempt has to have become ready.
    deadline: Option<Instant>,
    /// The loop's watch of the server's readiness pipe, from the start until the server answers or the attempt ends.
    ready_watch: Option<ReadyWatch>,
    /// Whether the policy refused every attempt, or gave up on them.
    stopped: bool,
    /// Whether the instance died and the next turn should account for it.
    dead: bool,
    /// The scale the configuration fixed for Xwayland's client, or [`None`] to follow the outputs.
    fixed_scale: Option<Scale>,
    /// The scale Xwayland's client has now: how many X pixels make one logical pixel. It is what the settings the
    /// desktop publishes are scaled by, so a toolkit draws that many pixels for each one it is told it has.
    scale: Scale,
    /// Whether the property on the X root window holds settings this session published, so a list that became empty
    /// replaces them instead of leaving them behind.
    published: bool,
}

impl Running {
    /// Performs one request the X11 policy answered with: the mapping it chose, or the
    /// close a person asked for. A surface that is gone has nothing to send to.
    fn send(&self, command: X11Request) {
        match command {
            X11Request::SetMapped { window, mapped } => {
                if let Some(surface) = self.surfaces.get(&window).cloned()
                    && let Err(error) = surface.set_mapped(mapped)
                {
                    log::debug!(area = "xwayland", %error, %window, "a mapping request failed");
                }
            }
            X11Request::Close { window } => {
                if let Some(surface) = self.surfaces.get(&window).cloned()
                    && let Err(error) = surface.close()
                {
                    log::debug!(area = "xwayland", %error, %window, "a close request failed");
                }
            }
        }
    }

    fn new(session: Box<dyn Session>, windows: Box<dyn x11::Windows>) -> Self {
        Self {
            session,
            windows,
            process: None,
            client: None,
            client_id: None,
            scale_client: None,
            wm: None,
            root: None,
            x11_focus: None,
            x11_stack: Vec::new(),
            surfaces: std::collections::BTreeMap::new(),
            unmanaged: Vec::new(),
            next_start: None,
            deadline: None,
            ready_watch: None,
            stopped: false,
            dead: false,
            fixed_scale: None,
            scale: Scale::IDENTITY,
            published: false,
        }
    }

    /// How long from `now` until the session needs a turn though nothing it watches fires: the restart delay of a failed
    /// attempt, the deadline of a start that has not answered ready, and, only when the readiness pipe could not be
    /// watched, [`READY_POLL`] while the server starts. `None` when the session waits for nothing but events: it is ready,
    /// stopped, or about to be started by the next turn.
    pub(crate) fn next_wake(&self, now: Instant) -> Option<Duration> {
        let due = if self.process.is_some() {
            self.deadline
        } else if self.stopped {
            None
        } else {
            self.next_start
        };
        let unwatched =
            (self.process.is_some() && self.wm.is_none() && self.ready_watch.is_none()).then_some(READY_POLL);
        due.map(|at| at.saturating_duration_since(now))
            .into_iter()
            .chain(unwatched)
            .min()
    }

    /// Whether an attempt is up and its window manager is running.
    pub(crate) fn is_ready(&self) -> bool {
        self.wm.is_some()
    }

    /// The display number of the running instance, while there is one.
    pub(crate) fn display(&self) -> Option<u32> {
        self.process.as_ref().map(XWayland::display_number)
    }

    /// Whether the session holds an X11 surface for a window.
    pub(crate) fn surface(&self, window: gnoblin_types::WindowId) -> Option<&X11Surface> {
        self.surfaces.get(&window)
    }

    /// The managed window an X11 window id names, when the window table has one.
    ///
    /// The table is `gnoblin-xwayland`'s policy and this is the one question
    /// `mutter_x11_interop` has of it: an X11 dialog's parent is named by its X11 id,
    /// and only the table knows which of this session's windows that is.
    pub(crate) fn window_for_x11(&self, xwindow: u32) -> Option<gnoblin_types::WindowId> {
        self.windows.managed_window(xwindow)
    }

    /// Advances the session: starts it, watches it and fails it.
    fn advance(&mut self, handle: &LoopHandle<'static, State>, state: &mut State, now: Instant) {
        if let Some(process) = self.process.as_mut() {
            // A dead instance is noticed by the X11 window manager's disconnect, one that
            // exits before it is ready by its Wayland client going, and a start that never
            // answers by the deadline.
            if self.dead {
                self.fail(state, now, "the X11 connection closed");
                return;
            }
            match process.take_socket() {
                Ok(Some(socket)) => {
                    self.ready(handle, state, socket, now);
                }
                Ok(None) => {
                    // The server's end of the readiness pipe reads as "not yet" once it has
                    // exited too, so its Wayland connection is what says it is gone.
                    let exited = self.client_id.as_ref().is_some_and(|id| {
                        state
                            .display_handle
                            .backend_handle()
                            .get_client_data(id.clone())
                            .is_err()
                    });
                    if exited {
                        self.fail(state, now, "the server exited before it was ready");
                    } else if self.deadline.is_some_and(|deadline| now >= deadline) {
                        self.fail(state, now, "the server did not become ready in time");
                    }
                }
                Err(error) => self.fail(state, now, &format!("the readiness pipe failed: {error}")),
            }
            return;
        }
        if self.stopped {
            return;
        }
        if self.next_start.is_some_and(|at| now < at) {
            return;
        }
        // Held until the start below has returned.
        let Ok(_turn) = take_start_turn() else {
            log::debug!(
                area = "xwayland",
                "another session is choosing an X display; this one looks again shortly"
            );
            self.next_start = Some(now + TURN_POLL);
            return;
        };
        match self.session.start(now) {
            Start::Disabled(reason) => {
                // Disabled is not a temporary condition: the configuration or the
                // machine will not change under a running session.
                self.stopped = true;
                log::warn!(area = "xwayland", "{reason}");
            }
            Start::Spawn(launch) => self.spawn(handle, state, launch, now),
        }
    }

    /// Starts the server with the policy's parameters.
    ///
    /// Xwayland's stdout and stderr are read and logged line by line ([`output_streams`]), so the reason a server
    /// exits (an unknown switch, a missing display) reaches the compositor's log. Discarding them left a failed start
    /// with only "did not become ready" and no cause.
    fn spawn(&mut self, handle: &LoopHandle<'static, State>, state: &mut State, launch: Launch, now: Instant) {
        let args = launch.args.clone();
        let env = launch.env.clone();
        let (stdout, stderr) = output_streams();
        let result = XWayland::spawn(
            &state.display_handle,
            launch.display,
            env,
            args,
            launch.open_abstract_socket,
            stdout,
            stderr,
            |_| {},
        );
        match result {
            Ok((process, client)) => {
                // The client scale is what makes a scale mean "this many X11 pixels are one logical pixel" instead
                // of a stretched surface: the configuration's fixed scale, or the one the outputs call for, times
                // the supersample factor that keeps a window's logical size while it gets more pixels.
                self.fixed_scale = launch.scale;
                self.scale = client_scale(self.fixed_scale, &state.x11_output_scales());
                if let Some(data) = client.get_data::<XWaylandClientData>() {
                    data.compositor_state.set_client_scale(self.scale.as_f64());
                }
                let number = process.display_number();
                log::info!(area = "xwayland", display_number = number, "starting");
                self.ready_watch = ReadyWatch::start(handle, &process);
                self.process = Some(process);
                self.client_id = Some(client.id());
                self.scale_client = Some(client.clone());
                self.client = Some(client);
                self.deadline = Some(now + self.session.startup_deadline());
            }
            Err(error) => {
                log::warn!(area = "xwayland", "the server could not be started: {error}");
                self.fail(state, now, "the server could not be started");
            }
        }
    }

    /// The server answered ready: start the X11 window manager on it.
    fn ready(
        &mut self,
        handle: &LoopHandle<'static, State>,
        state: &mut State,
        socket: std::os::unix::net::UnixStream,
        now: Instant,
    ) {
        let Some(client) = self.client.take() else {
            self.fail(state, now, "the server answered ready twice");
            return;
        };
        let number = self.process.as_ref().map_or(0, XWayland::display_number);
        self.deadline = None;
        self.ready_watch = None;
        self.session.ready(number, now);
        match X11Wm::start_wm(handle.clone(), &state.display_handle, socket, client) {
            Ok(wm) => {
                log::info!(area = "xwayland", display_number = number, "ready");
                self.wm = Some(wm);
                match RootWatch::start(handle, number) {
                    Ok(root) => self.root = Some(root),
                    Err(reason) => log::warn!(
                        area = "xwayland",
                        %reason,
                        "close and move-resize messages are not heard, and X11 windows are given no keyboard focus"
                    ),
                }
                self.publish_settings();
                self.publish_pointer(state);
            }
            Err(error) => {
                let reason = format!("the X11 window manager could not start: {error}");
                self.fail(state, now, &reason);
            }
        }
    }

    /// Gives the X root window the theme's arrow at the size the client scale calls for ([`RootWatch::set_pointer`]), so
    /// an X11 window whose client chose no cursor shows the pointer the rest of the desktop does.
    fn publish_pointer(&self, state: &State) {
        let Some(root) = self.root.as_ref() else {
            return;
        };
        let images = state.cursor_chain.lookup("default", state.cursor_size, self.scale);
        if let Err(reason) = root.set_pointer(&images) {
            log::warn!(area = "xwayland", %reason, "X11 windows that choose no pointer keep the X server's own");
        }
    }

    /// Hands the XSETTINGS owner's values to the X connection, and reports the answer.
    fn publish_settings(&mut self) {
        let settings = with_scale(self.session.settings(), self.scale);
        let Some(wm) = self.wm.as_mut() else {
            return;
        };
        let any = !settings.is_empty();
        if !any && !self.published {
            return;
        }
        let values = settings.into_iter().map(|(name, value)| {
            let value = match value {
                x11::Setting::Integer(value) => SettingValue::Integer(value),
                x11::Setting::Text(value) => SettingValue::String(value),
                x11::Setting::Colour([red, green, blue, alpha]) => SettingValue::Color([
                    u16::from(red) * 257,
                    u16::from(green) * 257,
                    u16::from(blue) * 257,
                    u16::from(alpha) * 257,
                ]),
            };
            (name, value)
        });
        // `set_xsettings` only adds and replaces, so a list that lost a setting (the scale went back to one) would keep
        // the old values on the root window: what was published before is cleared first.
        let cleared = if self.published {
            wm.clear_xsettings().map_err(|error| error.to_string())
        } else {
            Ok(())
        };
        self.published = any;
        let result = cleared.and_then(|()| {
            if any {
                wm.set_xsettings(values).map_err(|error| error.to_string())
            } else {
                Ok(())
            }
        });
        if let Err(reason) = &result {
            log::debug!(area = "xwayland", %reason, "XSETTINGS were not published");
        }
        self.session.settings_published(result);
    }

    /// Gives Xwayland's client the scale the outputs call for now, and tells the toolkits.
    ///
    /// Called when an output's scale or supersample factor changes, or when one appears or goes. Nothing happens while
    /// no server is up (the next start reads the outputs) or when the scale did not change. A window that is already
    /// open keeps the pixels it has: a client that follows the XSETTINGS it is sent redraws at the new density, and one
    /// that does not appears at the new size until it is reopened.
    fn rescale(&mut self, state: &mut State) {
        let scale = client_scale(self.fixed_scale, &state.x11_output_scales());
        if scale == self.scale {
            return;
        }
        self.scale = scale;
        if let Some(data) = self
            .scale_client
            .as_ref()
            .and_then(|client| client.get_data::<XWaylandClientData>())
        {
            data.compositor_state.set_client_scale(scale.as_f64());
        }
        log::info!(
            area = "xwayland",
            scale = scale.as_f64(),
            "the X11 client scale follows the outputs"
        );
        if self.wm.is_some() {
            self.publish_settings();
            self.publish_pointer(state);
        }
    }

    /// Ends the attempt, removes its windows and schedules the next one.
    fn fail(&mut self, state: &mut State, now: Instant, why: &str) {
        let number = self.display();
        // The root watcher goes first: dropping it removes its event source before the process handle is dropped.
        // The window manager's source cannot be removed (Smithay keeps no handle to it), so events its connection
        // already read still arrive; unless the connection is known closed, the manager is retired to receive them.
        self.root = None;
        if let Some(wm) = self.wm.take()
            && !self.dead
        {
            state.retired_xwms.push(wm);
        }
        self.client = None;
        self.scale_client = None;
        let client = self.client_id.take();
        self.process = None;
        if let Some(client) = client {
            state.release_client(&client);
        }
        self.deadline = None;
        self.ready_watch = None;
        self.dead = false;
        // A new server has no XSETTINGS property, so there is nothing of ours left to replace.
        self.published = false;
        let gone: Vec<_> = self.surfaces.keys().copied().collect();
        for window in gone {
            state.x11_window_gone(window);
        }
        self.surfaces.clear();
        match self.session.failed(now) {
            Restart::RetryAfter(after) => {
                log::warn!(area = "xwayland", %why,
                    display_number = number,
                    retry_ms = after.as_millis(),
                    "the X11 clients of the old display are gone"
                );
                self.next_start = Some(now + after);
            }
            Restart::Stop(reason) => {
                log::error!(area = "xwayland", %why, "{reason}");
                self.stopped = true;
                self.next_start = None;
            }
        }
    }
}

impl State {
    /// Builds the session state for the configured Xwayland session.
    pub(crate) fn start_xwayland(&mut self, session: XwaylandSession) {
        self.x11 = Some(Running::new(session.session, session.windows));
    }

    /// What each output contributes to the scale Xwayland's client is given.
    pub(crate) fn x11_output_scales(&self) -> Vec<OutputScale> {
        self.outputs
            .iter()
            .map(|entry| OutputScale {
                scale: entry.scale,
                supersample: entry.supersample,
            })
            .collect()
    }

    /// Follows a change of the outputs: Xwayland's client gets the scale they call for now.
    pub(crate) fn refresh_x11_scale(&mut self) {
        let Some(mut running) = self.x11.take() else {
            return;
        };
        running.rescale(self);
        self.x11 = Some(running);
    }

    /// Follows a change of the cursor theme or size: X11 windows that chose no pointer show the new one.
    pub(crate) fn refresh_x11_pointer(&mut self) {
        let Some(running) = self.x11.take() else {
            return;
        };
        running.publish_pointer(self);
        self.x11 = Some(running);
    }

    /// Replaces the X11 session with `session` from the loop: `None` stops the running server.
    ///
    /// A server with X11 windows open is kept and the call says why, so a window is never
    /// closed under its client. The Xwayland-only globals are created the first time a session
    /// is configured; once created they stay advertised, and no X11 client can bind them
    /// without a server.
    pub(crate) fn reconcile_xwayland(&mut self, session: Option<XwaylandSession>) -> Result<(), String> {
        if self.x11.as_ref().is_some_and(|running| !running.surfaces.is_empty()) {
            return Err("X11 windows are open; close them, then commit the settings again".to_owned());
        }
        // Dropping the running attempt drops its server, which ends the X server process. Its window manager is
        // retired first, so the events its connection still holds are read and ignored (module doc, failure mode 8).
        let stopped = self.x11.take().and_then(|mut running| {
            if let Some(wm) = running.wm.take()
                && !running.dead
            {
                self.retired_xwms.push(wm);
            }
            running.client_id.clone()
        });
        if let Some(client) = stopped {
            self.release_client(&client);
        }
        let Some(session) = session else {
            return Ok(());
        };
        if self.xwayland_shell_state.is_none() {
            self.xwayland_shell_state = Some(XWaylandShellState::new::<Self>(&self.display_handle));
        }
        if self.keyboard_grab_state.is_none() {
            self.keyboard_grab_state = Some(XWaylandKeyboardGrabState::new::<Self>(&self.display_handle));
        }
        self.start_xwayland(session);
        Ok(())
    }

    /// Releases the client of a server that was just dropped. The server removes the
    /// connection only in a cleanup that runs on a dispatch of that client, and nothing else
    /// wakes the loop for it, so the old process would linger until some other client event.
    fn release_client(&mut self, client: &ClientId) {
        let Some(mut display) = self.take_display() else {
            return;
        };
        let result = display.backend().dispatch_single_client(self, client.clone());
        self.restore_display(display);
        if let Err(error) = result {
            log::warn!(
                area = "xwayland",
                "releasing the stopped Xwayland client failed: {error}"
            );
        }
    }

    /// Drives the session: one call per loop turn.
    pub(crate) fn poll_xwayland(&mut self, handle: &LoopHandle<'static, State>, now: Instant) {
        let Some(mut running) = self.x11.take() else {
            return;
        };
        running.advance(handle, self, now);
        self.x11 = Some(running);
    }

    /// How long from `now` until the Xwayland session needs a turn though nothing it watches fires, or [`None`] when
    /// it needs none ([`Running::next_wake`]).
    pub(crate) fn xwayland_wake(&self, now: Instant) -> Option<Duration> {
        self.x11.as_ref().and_then(|running| running.next_wake(now))
    }

    /// Whether an X11 window manager is running.
    #[must_use]
    pub fn xwayland_ready(&self) -> bool {
        self.x11.as_ref().is_some_and(Running::is_ready)
    }

    /// The display number X11 clients can connect to, while the server is up.
    #[must_use]
    pub fn xwayland_display(&self) -> Option<u32> {
        self.x11.as_ref().and_then(Running::display)
    }

    /// Removes an X11 window from the record after its server went away.
    pub(crate) fn x11_window_gone(&mut self, window: WindowId) {
        // The composer may still hold a window the record has forgotten at its unmap, fading
        // or hidden, so it is closed before the record is asked.
        self.composer.close_window(window);
        if self.windows.remove(&window).is_none() {
            return;
        }
        for output in &self.outputs {
            if let Some(running) = self.x11.as_ref()
                && let Some(surface) = running.surface(window)
                && let Some(wl_surface) = surface.wl_surface()
            {
                output.output.leave(&wl_surface);
            }
        }
        self.release_window(window);
        self.window_closed(window);
        self.publish();
    }

    /// Asks the policy what an X11 event means and performs the answer.
    fn x11_event(&mut self, event: WindowEvent<'_>, surface: Option<&X11Surface>) {
        let Some(mut running) = self.x11.take() else {
            return;
        };
        // Smithay restacks a window it maps or unmaps on its own, so the order last sent is no longer known to hold.
        running.x11_stack.clear();
        let destroyed = match &event {
            WindowEvent::Destroyed(x11) => running.windows.managed_window(*x11),
            _ => None,
        };
        let outcome = running.windows.handle(event);
        // The record hears the changes that place and remove windows first, as it does for a toplevel: the
        // scene learns a window with the geometry the record gave it.
        let mut effects = Vec::new();
        // What the record decided for a window no plugin decides: applied whole, because nothing else will place it.
        let mut decided_here = Vec::new();
        for change in &outcome.changes {
            match change {
                NodeChange::Opened(opened) => {
                    let opened = self.with_seat(|wm, seat| wm.open(open_of(opened), seat));
                    match opened {
                        Ok(opened) => effects.extend(opened),
                        Err(refusal) => log::debug!(area = "xwayland", ?refusal, "an X11 window is left unmanaged"),
                    }
                }
                NodeChange::Closed { window } => self.window_closed(*window),
                NodeChange::Geometry { window, geometry } => match self.wm.move_resize(*window, *geometry) {
                    // A window the plugin has no node for yet is the record's to place, so its configure is applied
                    // even while the plugin host holds the tree: an Xt client maps at 1x1 and draws nothing until it is
                    // granted its real size, so no node would ever come for the plugin to decide on.
                    Ok(moved) if self.decider(*window) == Decider::Provider => decided_here.extend(moved),
                    Ok(moved) => effects.extend(moved),
                    Err(refusal) => log::warn!(
                        area = "xwayland",
                        %window,
                        ?refusal,
                        "the window manager refused an X11 window's geometry; the client is answered with the geometry it has"
                    ),
                },
                NodeChange::Activate { .. }
                | NodeChange::Asked { .. }
                | NodeChange::Title { .. }
                | NodeChange::AppId { .. } => {}
            }
        }
        if let (Some(window), Some(surface)) = (outcome.window, surface) {
            running.surfaces.insert(window, surface.clone());
            if !self.windows.contains_key(&window) {
                // A window the record refused has no geometry; it is inserted at the empty rectangle and stays
                // unmanaged.
                let geometry = self.wm.window(window).map_or(Rect::EMPTY, |managed| managed.geometry);
                self.windows
                    .insert(window, crate::state::WindowEntry::x11(surface.clone()));
                self.composer.insert_window(window, geometry);
                self.composer
                    .set_window_x11(window, &surface.class(), &surface.instance());
                effects.extend(self.publish_x11_role(window, surface));
                self.apply_decoration(window);
            }
        }
        let mut asks = Vec::new();
        for change in &outcome.changes {
            match change {
                NodeChange::Opened(Opened {
                    window, app_id, title, ..
                }) => self.set_x11_text(*window, Some(title), Some(app_id)),
                NodeChange::Title { window, title } => self.set_x11_text(*window, Some(title), None),
                NodeChange::AppId { window, app_id } => self.set_x11_text(*window, None, Some(app_id)),
                NodeChange::Activate { window } => self.x11_activated(*window),
                NodeChange::Asked { window, ask } => asks.push((*window, *ask)),
                NodeChange::Closed { .. } | NodeChange::Geometry { .. } => {}
            }
        }
        self.apply_decided(effects);
        self.apply(decided_here);
        for command in outcome.commands {
            running.send(command);
        }
        // A destroy closes the window: the composer fades it out and forgets it. An unmap
        // only hides it: the composer fades the last picture and keeps the node and the X11
        // surface, so a remap reuses them. The destroyed window is named before the table
        // forgets it in `handle`.
        if let Some(window) = destroyed {
            self.windows.remove(&window);
            self.composer.close_window(window);
            self.release_window(window);
            running.surfaces.remove(&window);
        } else if let Some(window) = outcome.window
            && self.wm.window(window).is_none()
        {
            self.windows.remove(&window);
            self.composer.unmap_window(window);
            self.release_window(window);
        }
        self.x11 = Some(running);
        // A focus the answer moved while the session was taken out (a window that opened took the keyboard) found no
        // session to give the X focus through, so it is given now.
        let focus = self.keyboard.current_focus();
        self.sync_x11_focus(focus.as_ref());
        // A client's own state request is the request an `xdg_toplevel` makes for the same thing, so it goes
        // through the same entry. It runs with the session put back: a close the record decides is sent through it.
        for (window, ask) in asks {
            self.window_request(window, request_of_ask(ask));
        }
        // A window that opened or closed can be the one a menu or tooltip belongs to.
        self.resolve_x11_unmanaged();
        self.publish();
    }

    /// An X11 client asked to change its own window's state, or to close it. The policy decides whether the window
    /// is one the compositor manages, and the compositor routes the ask as it routes an `xdg_toplevel` request.
    fn x11_ask(&mut self, window: &X11Surface, ask: WindowAsk) {
        self.x11_event(
            WindowEvent::Asked {
                x11: window.window_id(),
                ask,
            },
            Some(window),
        );
    }

    /// An X11 client asked the window manager to move or resize its window (`_NET_WM_MOVERESIZE`), as a toolkit does when
    /// its own title bar or border is dragged. The request takes the path an `xdg_toplevel.move` or `.resize` takes
    /// ([`State::window_request_to_plugin`]): the plugin that decides for the window runs the drag from where the press that
    /// holds the pointer went down, a resize from the edge the client named, and the pointer is held from the client until
    /// the release (`crate::request_drag`). The button the message names is not passed on: the held press is the drag's
    /// button, as for a Wayland client. A window the compositor does not manage, such as an override-redirect menu, gets
    /// nothing.
    fn x11_drag_request(&mut self, window: &X11Surface, request: TreeRequest) {
        let (what, cursor) = match request {
            TreeRequest::Resize(edge) => ("resize", resize_cursor(edge)),
            _ => ("move", CursorIcon::Grabbing),
        };
        if self.client_drag_holds_pointer(what) {
            return;
        }
        if let Some(managed) = self.x11_window(window.window_id()) {
            self.window_request_to_plugin(managed, request, cursor);
        }
    }

    /// Answers an X11 client's `ConfigureRequest` once the policy has seen it (ICCCM 4.1.5): the client waits for a
    /// `ConfigureNotify` that tells it the geometry it got, and a toolkit such as Xt that maps at a placeholder size
    /// does not draw until that geometry is the one it asked for.
    ///
    /// Who grants what:
    /// - A window nothing manages yet (it has not mapped) is its client's own: the request is applied.
    /// - A window the plugin decides is granted the size it asks for while it floats, at the position the plugin gave it
    ///   (see [`crate::window_request::x11_grant`]); the plugin's own writes decide a maximised, fullscreen or tiled one.
    /// - Any other window was decided by the record in `x11_event`, which applied what it granted.
    ///
    /// Whatever was not granted is answered by the synthetic `ConfigureNotify` Smithay sends after this handler with the
    /// geometry the window last had, so the client is never left waiting.
    fn answer_configure_request(&mut self, surface: &X11Surface, asked: Rect, size_asked: bool) {
        let x11 = surface.window_id();
        let managed = self.x11.as_ref().and_then(|running| running.window_for_x11(x11));
        let grant = match managed {
            None => Some(asked),
            Some(window) if self.decider(window) == Decider::Plugin => crate::window_request::x11_grant(
                self.composer.window_frame(window),
                self.composer.plugin_window_flags(window),
                self.composer.plugin_window_tiled(window),
                asked,
                size_asked,
            ),
            Some(_) => None,
        };
        if let Some(rect) = grant
            && let Err(error) = surface.configure(Some(x11_geometry(rect)))
        {
            log::warn!(area = "xwayland", %error, window = x11, "the X11 configure answering a request failed");
        }
    }

    /// A root-window message Smithay's window manager does not decode: the policy answers it as it answers the
    /// events it does.
    pub(crate) fn x11_root_message(&mut self, message: RootMessage) {
        match message {
            RootMessage::Close { window } => self.x11_event(
                WindowEvent::Asked {
                    x11: window,
                    ask: WindowAsk::Close,
                },
                None,
            ),
            RootMessage::MoveResize {
                window,
                x,
                y,
                width,
                height,
            } => {
                let last_asked = self
                    .x11
                    .as_ref()
                    .and_then(|running| running.window_for_x11(window).and_then(|id| running.surface(id)))
                    .map_or(Rect::EMPTY, |surface| rect_of(surface.last_configure()));
                self.x11_event(
                    WindowEvent::ConfigureRequested {
                        x11: window,
                        geometry: asked_rect(last_asked, x, y, width, height),
                    },
                    None,
                );
            }
            RootMessage::FrameExtents { .. } => {}
        }
    }

    /// Records the title and application id an X11 event gave a window, and publishes them on its node. A
    /// window the session holds no entry for takes nothing.
    fn set_x11_text(&mut self, window: WindowId, title: Option<&str>, app_id: Option<&str>) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        if let Some(title) = title {
            title.clone_into(&mut entry.title);
        }
        if let Some(app_id) = app_id {
            app_id.clone_into(&mut entry.app_id);
        }
        let (title, app_id) = (entry.title.clone(), entry.app_id.clone());
        self.composer.set_window_text(window, &title, &app_id);
    }

    /// An X11 window asked for focus, or was shown again, which is the same request. The record focuses and
    /// raises it; while the plugin host holds the tree the request is its to answer, and a window it has no node for yet
    /// is the plugin's to focus when it is ready.
    /// Publishes the sizes an X11 window says it can be drawn at (`WM_NORMAL_HINTS`) on its node's `size_hints`, in logical pixels:
    /// its least and most size, its base (its least size when it states none, as ICCCM says) and its resize increment.
    fn publish_x11_size_hints(&mut self, surface: &X11Surface) {
        let Some(running) = self.x11.as_ref() else {
            return;
        };
        let Some(window) = running.window_for_x11(surface.window_id()) else {
            return;
        };
        let scale = running.scale.as_f64();
        let pair = |size: Option<smithay::utils::Size<i32, smithay::utils::Logical>>| {
            size.map_or([0.0; 2], |size| [f64::from(size.w.max(0)), f64::from(size.h.max(0))])
        };
        let [min_width, min_height] = pair(surface.min_size());
        let [max_width, max_height] = pair(surface.max_size());
        let [base_width, base_height] = pair(surface.base_size());
        let [width_step, height_step] = surface
            .size_hints()
            .and_then(|hints| hints.size_increment)
            .map_or([0.0; 2], |(width, height)| {
                [f64::from(width.max(0)) / scale, f64::from(height.max(0)) / scale]
            });
        self.composer.set_window_size_hints(
            window,
            [
                min_width,
                min_height,
                max_width,
                max_height,
                base_width,
                base_height,
                width_step,
                height_step,
            ],
        );
    }

    fn x11_activated(&mut self, window: WindowId) {
        if self.composer.holder_attached() {
            if let Some(node) = self.composer.window_node(window) {
                self.tree.event(node, crate::tree_frame::TreeRequest::Activate);
            }
            return;
        }
        let effects = self.with_seat(|wm, seat| wm.activate(window, true, seat));
        self.apply(effects);
    }

    /// Gives the X server's input focus to the X11 window whose surface now holds the seat's keyboard, or takes it from
    /// the X11 window that held it when the keyboard went to anything else.
    ///
    /// Xwayland hands the keys it is sent to the X window that holds the X focus, and that focus is the window
    /// manager's to set. Smithay sets it when an `X11Surface` is the keyboard's focus target, but this seat's target is
    /// the window's `wl_surface`, which has already been sent `wl_keyboard.enter`: so the X half of the focus is
    /// given here, and the surface is not entered a second time. Called with the keyboard's focus after every move.
    pub(crate) fn sync_x11_focus(&mut self, focus: Option<&WlSurface>) {
        let Some(running) = self.x11.as_mut() else {
            return;
        };
        let target = focus.and_then(|surface| {
            running
                .surfaces
                .values()
                .find(|window| window.wl_surface().as_ref() == Some(surface))
        });
        let surface = target.and(focus).cloned();
        if surface == running.x11_focus {
            return;
        }
        let Some(root) = running.root.as_ref() else {
            return;
        };
        root.focus(target.map(|window| (window.window_id(), window.input_model())));
        running.x11_focus = surface;
    }

    /// Stacks the X11 windows in the X server in the order the session draws them, `stack` being every window,
    /// topmost first.
    ///
    /// Xwayland hands a pointer event to the X window it finds at the pointer's place on the X root, in its own
    /// stacking order. Two windows a person sees one over the other overlap there as well, so a server that keeps them
    /// in the order they mapped hands a click on the window drawn on top to the one under it. Nothing is sent while the
    /// X11 windows' order in `stack` is the one the server was last given.
    pub(crate) fn sync_x11_stacking(&mut self, stack: &[WindowId]) {
        let Some(running) = self.x11.as_mut() else {
            return;
        };
        let Running {
            wm: Some(wm),
            surfaces,
            x11_stack,
            ..
        } = running
        else {
            return;
        };
        let bottom_first = || stack.iter().rev().filter_map(|window| surfaces.get(window));
        if bottom_first().map(X11Surface::window_id).eq(x11_stack.iter().copied()) {
            return;
        }
        if let Err(error) = wm.update_stacking_order_upwards(bottom_first()) {
            log::warn!(area = "xwayland", %error, "the X11 windows could not be restacked");
            return;
        }
        x11_stack.clear();
        x11_stack.extend(bottom_first().map(X11Surface::window_id));
    }

    /// [`State::sync_x11_stacking`] with the stack the composer draws now, for a frame whose transactions may have
    /// restacked windows. A session with no X11 window reads no stack.
    pub(crate) fn follow_x11_stacking(&mut self) {
        if self.x11.as_ref().is_none_or(|running| running.surfaces.is_empty()) {
            return;
        }
        let stack = self.composer.window_stack();
        self.sync_x11_stacking(&stack);
    }

    /// An X11 window's surface committed: its content, text and state reach its node.
    ///
    /// The commit is where an X11 window's node first has pixels, so it is also where the
    /// plugin hears the window is ready, exactly as for a toplevel's first buffer, and where a
    /// window focused before its surface was named is given the keyboard.
    pub(crate) fn x11_committed(&mut self, window: WindowId, surface: &WlSurface) {
        self.set_x11_text(window, None, None);
        self.publish_window_state(window);
        self.sync_content(window, surface);
        // The hints a window set before it mapped reach its node once it has one: its first commit makes it.
        if let Some(x11) = self.x11.as_ref().and_then(|running| running.surface(window)).cloned() {
            self.publish_x11_size_hints(&x11);
        }
        self.focus_window_with_new_surface(window);
        self.publish();
    }

    /// Asks the X11 policy to close a window: the same answer a person closing it gets.
    /// The policy names the close and the surface sends it. `false` when no X11 session
    /// holds the window, so nothing was asked.
    pub(crate) fn close_x11_window(&mut self, window: WindowId) -> bool {
        let Some(mut running) = self.x11.take() else {
            return false;
        };
        let outcome = running.windows.close(window);
        let known = outcome.window.is_some();
        for command in outcome.commands {
            running.send(command);
        }
        self.x11 = Some(running);
        self.publish();
        known
    }
}

/// The streams Xwayland writes to: both ends of one pipe, which a thread of its own reads until Xwayland and the
/// programs it runs (the keymap compiler) have closed it, logging each line at the level its X server mark calls for
/// ([`gnoblin_backend::x11::output`]). Inherited instead, the lines reached the log through the guardian's raw capture,
/// every one a warning. When the pipe or the thread cannot be made, the compositor's own streams are passed on as
/// before, so the output is never lost.
fn output_streams() -> (Stdio, Stdio) {
    let piped = std::io::pipe().and_then(|(reader, writer)| {
        let second = writer.try_clone()?;
        std::thread::Builder::new()
            .name("xwayland-output".to_owned())
            .spawn(move || log_output(reader))?;
        Ok((Stdio::from(writer), Stdio::from(second)))
    });
    piped.unwrap_or_else(|error| {
        log::warn!(area = "xwayland", %error, "Xwayland's output is not read here; it goes to the compositor's streams");
        (Stdio::inherit(), Stdio::inherit())
    })
}

/// Logs each line read from `reader` at the level [`OutputLevels`] gives it, until every writer is gone.
fn log_output(reader: std::io::PipeReader) {
    use std::io::BufRead as _;
    let mut reader = std::io::BufReader::new(reader);
    let mut levels = OutputLevels::default();
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        match reader.read_until(b'\n', &mut bytes) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) => {
                log::warn!(area = "xwayland", %error, "Xwayland's output could not be read any further");
                break;
            }
        }
        let text = String::from_utf8_lossy(&bytes);
        let line = text.trim_end_matches(['\n', '\r']);
        match levels.level(line) {
            OutputLevel::Debug => log::debug!(area = "xwayland", "{line}"),
            OutputLevel::Info => log::info!(area = "xwayland", "{line}"),
            OutputLevel::Warn => log::warn!(area = "xwayland", "{line}"),
            OutputLevel::Error => log::error!(area = "xwayland", "{line}"),
        }
    }
}

/// What the record is told of an X11 window that opened: a client's transient parent makes it a dialog.
fn open_of(opened: &Opened) -> Open {
    Open {
        id: opened.window,
        kind: if opened.transient_for.is_some() {
            WindowKind::Dialog
        } else {
            WindowKind::Normal
        },
        transient_for: opened.transient_for,
        requested: Some(opened.requested),
    }
}

/// The plain data the policy reads from a Smithay surface.
struct Meta {
    x11: u32,
    class: String,
    instance: String,
    title: String,
    transient_for: Option<u32>,
    override_redirect: bool,
    geometry: Rect,
}

impl Meta {
    fn of(window: &X11Surface) -> Self {
        let geometry = window.geometry();
        Self {
            x11: window.window_id(),
            class: window.class(),
            instance: window.instance(),
            title: window.title(),
            transient_for: window.is_transient_for(),
            override_redirect: window.is_override_redirect(),
            geometry: rect_of(geometry),
        }
    }

    fn borrowed(&self) -> WindowMeta<'_> {
        WindowMeta {
            x11: self.x11,
            class: &self.class,
            instance: &self.instance,
            title: &self.title,
            transient_for: self.transient_for,
            override_redirect: self.override_redirect,
            geometry: self.geometry,
        }
    }
}

/// The rectangle an X11 client asks for (a `ConfigureRequest` or `_NET_MOVERESIZE_WINDOW`), each field it left alone
/// being the one in `last_asked`: what the compositor last asked the window for, which Smithay records as each configure
/// is sent. The server's `ConfigureNotify` and the committed buffer both lag while a configure is on its way, so a field
/// taken from them would ask the window back to a rectangle it already left.
fn asked_rect(last_asked: Rect, x: Option<i32>, y: Option<i32>, width: Option<u32>, height: Option<u32>) -> Rect {
    Rect::new(
        x.unwrap_or(last_asked.x),
        y.unwrap_or(last_asked.y),
        width.unwrap_or(last_asked.width).max(1),
        height.unwrap_or(last_asked.height).max(1),
    )
}

/// An X11 rectangle in the policy's coordinates.
///
/// Smithay's window manager already states every geometry in logical pixels: it divides what X says by the client
/// scale on the way in and multiplies on the way out, so this is a type conversion and not a scale.
fn rect_of(rectangle: Rectangle<i32, Logical>) -> Rect {
    Rect::new(
        rectangle.loc.x,
        rectangle.loc.y,
        u32::try_from(rectangle.size.w).unwrap_or(1).max(1),
        u32::try_from(rectangle.size.h).unwrap_or(1).max(1),
    )
}

/// The side or corner a `_NET_WM_MOVERESIZE` size action names, as Smithay decodes it.
const fn x11_edge(edge: ResizeEdge) -> RequestEdge {
    match edge {
        ResizeEdge::Top => RequestEdge::Top,
        ResizeEdge::Bottom => RequestEdge::Bottom,
        ResizeEdge::Left => RequestEdge::Left,
        ResizeEdge::Right => RequestEdge::Right,
        ResizeEdge::TopLeft => RequestEdge::TopLeft,
        ResizeEdge::TopRight => RequestEdge::TopRight,
        ResizeEdge::BottomLeft => RequestEdge::BottomLeft,
        ResizeEdge::BottomRight => RequestEdge::BottomRight,
    }
}

/// An override-redirect window that is mapped: a menu, a tooltip or a combo list of an X11 app.
///
/// It is never a window: the window table never manages it, so it takes no focus, gets no frame, is on no workspace and
/// is no window to the plugins. It is drawn as a popup of the X11 window it belongs to, at the place its client gave it,
/// and takes the pointer where it is drawn ([`State::x11_unmanaged_of`]).
#[derive(Clone, Debug)]
struct Unmanaged {
    /// The window.
    surface: X11Surface,
    /// The X11 window it is drawn with ([`State::x11_unmanaged_parent`]), while one is open.
    parent: Option<WindowId>,
}

impl State {
    /// An override-redirect window was mapped. It goes over the others: a toolkit raises a menu as it maps it.
    fn x11_unmanaged_mapped(&mut self, window: &X11Surface) {
        let Some(running) = self.x11.as_mut() else {
            return;
        };
        let x11 = window.window_id();
        let before = running
            .unmanaged
            .iter()
            .position(|entry| entry.surface.window_id() == x11)
            .map(|index| running.unmanaged.remove(index));
        running.unmanaged.push(Unmanaged {
            surface: window.clone(),
            parent: None,
        });
        if let Some(parent) = before.and_then(|entry| entry.parent) {
            self.mark_surface_tree_dirty(TreeOwner::Window(parent));
        }
        self.resolve_x11_unmanaged();
    }

    /// An X11 window was unmapped or destroyed: an override-redirect one leaves the popups of the window it was drawn with.
    fn x11_unmanaged_gone(&mut self, x11: u32) {
        let Some(running) = self.x11.as_mut() else {
            return;
        };
        let Some(index) = running
            .unmanaged
            .iter()
            .position(|entry| entry.surface.window_id() == x11)
        else {
            return;
        };
        if let Some(parent) = running.unmanaged.remove(index).parent {
            self.mark_surface_tree_dirty(TreeOwner::Window(parent));
        }
    }

    /// An X11 window moved, changed size or was restacked (`above` is the window now directly under it, `None` at the
    /// bottom). An override-redirect window keeps its place among the others as the X server has it, and is drawn again
    /// where it is; a managed window that moved moves the place of what is drawn with it, so each is drawn again.
    fn x11_unmanaged_configured(&mut self, x11: u32, above: Option<u32>) {
        let Some(running) = self.x11.as_mut() else {
            return;
        };
        if let Some(index) = running
            .unmanaged
            .iter()
            .position(|entry| entry.surface.window_id() == x11)
        {
            let entry = running.unmanaged.remove(index);
            // A window under it that is not one of these (a managed window) says nothing of its place among them.
            let at = match above {
                None => 0,
                Some(sibling) => running
                    .unmanaged
                    .iter()
                    .position(|other| other.surface.window_id() == sibling)
                    .map_or(index, |below| below + 1),
            };
            running.unmanaged.insert(at, entry);
        }
        let parents: Vec<WindowId> = running.unmanaged.iter().filter_map(|entry| entry.parent).collect();
        for parent in parents {
            self.mark_surface_tree_dirty(TreeOwner::Window(parent));
        }
    }

    /// Gives each mapped override-redirect window that has no open X11 window to be drawn with one, and draws again the
    /// windows that gained or lost one. A window keeps the one it was given while it is open, so a menu does not move to
    /// another window as the focus or the stacking changes.
    fn resolve_x11_unmanaged(&mut self) {
        let count = self.x11.as_ref().map_or(0, |running| running.unmanaged.len());
        for index in 0..count {
            let Some(before) = self
                .x11
                .as_ref()
                .and_then(|running| running.unmanaged.get(index))
                .map(|entry| entry.parent)
            else {
                continue;
            };
            if before.is_some_and(|parent| self.windows.contains_key(&parent)) {
                continue;
            }
            let after = self.x11_unmanaged_parent(index);
            if after == before {
                continue;
            }
            if let Some(entry) = self.x11.as_mut().and_then(|running| running.unmanaged.get_mut(index)) {
                entry.parent = after;
            }
            for parent in before.into_iter().chain(after) {
                self.mark_surface_tree_dirty(TreeOwner::Window(parent));
            }
        }
    }

    /// The open X11 window the override-redirect window at `index` belongs to:
    ///
    /// 1. the window it names in `WM_TRANSIENT_FOR`, or the one the menu it names belongs to (a submenu);
    /// 2. else a window of the same X client: the one with the X input focus, else the topmost shown, else the topmost;
    /// 3. else, for a client with no window of its own, any X11 window by the same order.
    ///
    /// `None` while no X11 window is open: the window is then not drawn, as a popup with no parent is not.
    fn x11_unmanaged_parent(&self, index: usize) -> Option<WindowId> {
        let running = self.x11.as_ref()?;
        let surface = &running.unmanaged.get(index)?.surface;
        let open = |window: &WindowId| self.windows.contains_key(window);
        if let Some(owner) = surface.is_transient_for() {
            let named = running.windows.managed_window(owner).filter(open).or_else(|| {
                running
                    .unmanaged
                    .iter()
                    .find(|entry| entry.surface.window_id() == owner)
                    .and_then(|entry| entry.parent)
                    .filter(open)
            });
            if named.is_some() {
                return named;
            }
        }
        // The X11 windows, topmost first.
        let windows: Vec<WindowId> = self
            .composer
            .window_stack()
            .into_iter()
            .filter(|window| running.surfaces.contains_key(window) && open(window))
            .collect();
        let focused = running.x11_focus.as_ref().and_then(|focus| {
            running
                .surfaces
                .iter()
                .find(|(_, window)| window.wl_surface().as_ref() == Some(focus))
                .map(|(window, _)| *window)
        });
        let pick = |candidates: &[WindowId]| {
            focused
                .filter(|window| candidates.contains(window))
                .or_else(|| {
                    candidates
                        .iter()
                        .copied()
                        .find(|window| self.window_is_pickable(*window))
                })
                .or_else(|| candidates.first().copied())
        };
        let own: Vec<WindowId> = running.root.as_ref().map_or_else(Vec::new, |root| {
            let client = root.client_of(surface.window_id());
            windows
                .iter()
                .copied()
                .filter(|window| {
                    running
                        .surfaces
                        .get(window)
                        .is_some_and(|other| root.client_of(other.window_id()) == client)
                })
                .collect()
        });
        pick(&own).or_else(|| pick(&windows))
    }

    /// The override-redirect windows drawn as popups of the X11 window `window`, bottom first, each with its surface and its
    /// place relative to the window's surface: where the client put it on the X root, less where the window is there. Empty
    /// for any other window.
    pub(crate) fn x11_unmanaged_of(&self, window: WindowId) -> Vec<(WlSurface, Point<i32, Logical>)> {
        let Some(running) = self.x11.as_ref() else {
            return Vec::new();
        };
        let Some(parent) = running.surfaces.get(&window) else {
            return Vec::new();
        };
        let origin = parent.last_configure().loc;
        running
            .unmanaged
            .iter()
            .filter(|entry| entry.parent == Some(window))
            .filter_map(|entry| Some((entry.surface.wl_surface()?, entry.surface.last_configure().loc - origin)))
            .collect()
    }

    /// The X11 window an override-redirect window's surface is drawn with, when `surface` is one.
    pub(crate) fn x11_unmanaged_owner(&self, surface: &WlSurface) -> Option<WindowId> {
        let running = self.x11.as_ref()?;
        let client = smithay::reexports::wayland_server::Resource::client(surface)?;
        if Some(client.id()) != running.client_id {
            return None;
        }
        running
            .unmanaged
            .iter()
            .find(|entry| entry.surface.wl_surface().as_ref() == Some(surface))?
            .parent
    }

    /// Answers the frame callbacks of every mapped override-redirect window. Xwayland draws a window again only once its
    /// last frame was answered, so a menu that was never answered would never show its highlight move.
    pub(crate) fn answer_x11_unmanaged_frame_callbacks(&self, time: u32) {
        let Some(running) = self.x11.as_ref() else {
            return;
        };
        for entry in &running.unmanaged {
            if let Some(surface) = entry.surface.wl_surface() {
                Self::done_frame_callbacks(&surface, time);
            }
        }
    }

    /// Raises the mapped override-redirect windows over every managed one in the X server, keeping their order. They are
    /// drawn above every window, and Xwayland hands the pointer to the X window it finds on top at the pointer's place: a
    /// window that maps goes on top of the X stack, and over a menu it would take the presses meant for the menu.
    fn raise_x11_unmanaged(&self) {
        let Some(running) = self.x11.as_ref() else {
            return;
        };
        if let Some(root) = running.root.as_ref()
            && !running.unmanaged.is_empty()
        {
            root.raise(running.unmanaged.iter().map(|entry| entry.surface.window_id()));
        }
    }
}

impl State {
    /// The X11 window manager, when an Xwayland session has one running.
    pub(crate) fn x11_wm(&mut self) -> Option<&mut X11Wm> {
        self.x11.as_mut()?.wm.as_mut()
    }

    /// The X11 window whose surface `surface` is, when it is one of Xwayland's. A surface of any other client is
    /// answered without a search, so the pointer's every motion pays for one only over an X11 window.
    pub(crate) fn x11_surface_of(&self, surface: &WlSurface) -> Option<X11Surface> {
        let running = self.x11.as_ref()?;
        let client = smithay::reexports::wayland_server::Resource::client(surface)?;
        if Some(client.id()) != running.client_id {
            return None;
        }
        running
            .surfaces
            .values()
            .find(|window| window.wl_surface().as_ref() == Some(surface))
            .cloned()
    }

    /// Makes an X11 client's selection the Wayland one: a compositor-owned source that
    /// offers `mime_types`. A paste from it is answered by the X11 owner.
    fn offer_x11_selection(&mut self, target: SelectionTarget, mime_types: Vec<String>) {
        // The host of a nested session is offered an X11 client's copy as it is a Wayland client's.
        self.announce_to_backend(target, Some(&mime_types));
        match target {
            SelectionTarget::Clipboard => {
                set_data_device_selection(&self.display_handle, &self.seat, mime_types.clone(), ());
            }
            SelectionTarget::Primary => {
                set_primary_selection(&self.display_handle, &self.seat, mime_types.clone(), ());
            }
        }
        self.record_selection(target, Some(mime_types));
    }

    /// Clears the Wayland selection after the X11 owner of its mirror gave it up.
    fn clear_wayland_selection(&mut self, target: SelectionTarget) {
        self.announce_to_backend(target, None);
        match target {
            SelectionTarget::Clipboard => clear_data_device_selection(&self.display_handle, &self.seat),
            SelectionTarget::Primary => clear_primary_selection(&self.display_handle, &self.seat),
        }
        self.record_selection(target, None);
    }
}

/// Sets the X11 owner of `selection` (`None` gives it up), and does not return until the
/// request has left for the X server.
///
/// Smithay's `new_selection` only queues `SetSelectionOwner` in the connection's write
/// buffer. A reader that sends `ConvertSelection` before that buffer is written finds no
/// owner and reads zero bytes. Waiting for any reply flushes the buffer first, so the
/// read-only query below is the flush: its failure is logged and changes nothing, since
/// the owner request was already written when the query ran.
pub(crate) fn set_x11_selection_owner(
    wm: &mut X11Wm,
    selection: SelectionTarget,
    mime_types: Option<Vec<String>>,
) -> Result<(), smithay::reexports::x11rb::errors::ReplyOrIdError> {
    wm.new_selection(selection, mime_types)?;
    if let Err(error) = wm.get_randr_primary_output() {
        log::warn!(area = "selection", %error, "the X11 write buffer could not be flushed");
    }
    Ok(())
}

/// Returns from an [`XwmHandler`] callback when the event is from a window manager that is no longer the running
/// one. Such an event was read from a server whose attempt has ended, and what it describes is not in the session.
macro_rules! ignore_stale_xwm {
    ($state:expr, $xwm:expr) => {
        if !$state.xwm_is_current($xwm) {
            return;
        }
    };
}

impl State {
    /// Publishes an X11 window's role on its node (`kind`, `parent_window`) and tells the record. A window with a transient
    /// parent is a dialog of it, as an `xdg_toplevel` with a parent is, and a modal one while its client has
    /// `_NET_WM_STATE_MODAL` set; a window with no parent is a normal one whatever its state says. Returns what the record
    /// decided for the new role.
    fn publish_x11_role(&mut self, window: WindowId, surface: &X11Surface) -> Vec<WmEffect> {
        let Some(managed) = self.wm.window(window) else {
            return Vec::new();
        };
        let transient_for = managed.transient_for;
        let current = managed.kind;
        let role = match transient_for {
            Some(_) if surface.is_modal() => WindowKind::Modal,
            Some(_) => WindowKind::Dialog,
            None => WindowKind::Normal,
        };
        self.composer.set_window_kind(window, role.name());
        self.composer.set_window_parent(window, transient_for);
        if role == current {
            return Vec::new();
        }
        self.with_seat(|wm, seat| wm.set_role(window, role, transient_for, seat))
    }

    /// A client mapped, or asked to change, its `_NET_WM_STATE_MODAL`: the state is set as asked and the node follows.
    fn x11_modal_changed(&mut self, surface: &X11Surface, modal: bool) {
        if let Err(error) = surface.set_modal(modal) {
            log::warn!(area = "xwayland", %error, "the X11 modal state could not be set");
            return;
        }
        let Some(window) = self
            .x11
            .as_ref()
            .and_then(|running| running.window_for_x11(surface.window_id()))
        else {
            return;
        };
        let effects = self.publish_x11_role(window, surface);
        self.apply_decided(effects);
        self.publish();
    }
}

impl State {
    /// Whether `xwm` is the window manager of the running attempt.
    fn xwm_is_current(&self, xwm: XwmId) -> bool {
        self.x11
            .as_ref()
            .and_then(|running| running.wm.as_ref())
            .is_some_and(|wm| wm.id() == xwm)
    }
}

impl XwmHandler for State {
    fn xwm_state(&mut self, xwm: XwmId) -> &mut X11Wm {
        // Every manager that has a source in the loop is either the running one or retired until its connection
        // closes, and a source delivers nothing after the close, so the lookup cannot miss.
        if let Some(index) = self.retired_xwms.iter().position(|wm| wm.id() == xwm) {
            return &mut self.retired_xwms[index];
        }
        self.x11
            .as_mut()
            .and_then(|running| running.wm.as_mut())
            .filter(|wm| wm.id() == xwm)
            .expect("an X11 event came from a window manager that is neither running nor retired")
    }

    fn allow_selection_access(&mut self, xwm: XwmId, selection: SelectionTarget) -> bool {
        if !self.xwm_is_current(xwm) {
            return false;
        }
        let allowed = self.selection_allowed();
        self.selection_owners.allow_x11_read(selection, allowed)
    }

    fn send_selection(&mut self, xwm: XwmId, selection: SelectionTarget, mime_type: String, fd: OwnedFd) {
        if !self.xwm_is_current(xwm) {
            drop(fd);
            return;
        }
        let allowed = self.selection_allowed();
        if !self.selection_owners.allow_x11_read(selection, allowed) {
            // Dropping the write end is an empty read, the honest answer to a refused read.
            drop(fd);
            return;
        }
        // The data-device and primary-selection modules each define their own error type, so both are
        // reduced to their message here.
        let result: Result<(), String> = match selection {
            SelectionTarget::Clipboard => {
                request_data_device_client_selection(&self.seat, mime_type, fd).map_err(|error| error.to_string())
            }
            SelectionTarget::Primary => {
                request_primary_client_selection(&self.seat, mime_type, fd).map_err(|error| error.to_string())
            }
        };
        if let Err(error) = result {
            log::warn!(
                area = "selection",
                ?selection,
                %error,
                "a Wayland selection could not be read for X11"
            );
        }
    }

    fn new_selection(&mut self, xwm: XwmId, selection: SelectionTarget, mime_types: Vec<String>) {
        ignore_stale_xwm!(self, xwm);
        let allowed = self.selection_allowed();
        match self
            .selection_owners
            .x11_changed(selection, Some(mime_types.as_slice()), allowed)
        {
            ToWayland::Offer(types) => self.offer_x11_selection(selection, types),
            ToWayland::Clear => self.clear_wayland_selection(selection),
            ToWayland::Nothing => {}
        }
    }

    fn cleared_selection(&mut self, xwm: XwmId, selection: SelectionTarget) {
        ignore_stale_xwm!(self, xwm);
        match self.selection_owners.x11_cleared(selection) {
            ToWayland::Clear => self.clear_wayland_selection(selection),
            ToWayland::Offer(_) | ToWayland::Nothing => {}
        }
    }

    fn new_window(&mut self, xwm: XwmId, window: X11Surface) {
        ignore_stale_xwm!(self, xwm);
        let meta = Meta::of(&window);
        self.x11_event(WindowEvent::Created(meta.borrowed()), Some(&window));
    }

    fn new_override_redirect_window(&mut self, xwm: XwmId, window: X11Surface) {
        ignore_stale_xwm!(self, xwm);
        let meta = Meta::of(&window);
        self.x11_event(WindowEvent::Created(meta.borrowed()), Some(&window));
    }

    fn map_window_request(&mut self, xwm: XwmId, window: X11Surface) {
        ignore_stale_xwm!(self, xwm);
        let meta = Meta::of(&window);
        // A window that maps holding `_NET_WM_STATE_FULLSCREEN` or `_MAXIMIZED_*`, or asking for an iconic start, is
        // asking for that state. The flags are read before the open, which tells the window the state the record
        // gave it and so overwrites them.
        let initial = X11Flags::of(&window).asks();
        // The window has no frame, and says so before it is shown.
        if let Some(root) = self.x11.as_ref().and_then(|running| running.root.as_ref()) {
            root.set_frame_extents(window.window_id());
        }
        self.x11_event(WindowEvent::MapRequested(meta.borrowed()), Some(&window));
        self.publish_x11_size_hints(&window);
        for ask in initial {
            self.x11_event(
                WindowEvent::Asked {
                    x11: window.window_id(),
                    ask,
                },
                Some(&window),
            );
        }
    }

    fn map_window_notify(&mut self, xwm: XwmId, window: X11Surface) {
        ignore_stale_xwm!(self, xwm);
        self.x11_event(WindowEvent::Mapped(window.window_id()), Some(&window));
        // The window went on top of the X stack, over any menu that is open.
        self.raise_x11_unmanaged();
    }

    fn mapped_override_redirect_window(&mut self, xwm: XwmId, window: X11Surface) {
        ignore_stale_xwm!(self, xwm);
        let meta = Meta::of(&window);
        self.x11_event(WindowEvent::MapRequested(meta.borrowed()), Some(&window));
        self.x11_unmanaged_mapped(&window);
    }

    fn unmapped_window(&mut self, xwm: XwmId, window: X11Surface) {
        ignore_stale_xwm!(self, xwm);
        self.x11_event(WindowEvent::Unmapped(window.window_id()), Some(&window));
        self.x11_unmanaged_gone(window.window_id());
    }

    fn destroyed_window(&mut self, xwm: XwmId, window: X11Surface) {
        ignore_stale_xwm!(self, xwm);
        self.x11_event(WindowEvent::Destroyed(window.window_id()), Some(&window));
        self.x11_unmanaged_gone(window.window_id());
    }

    fn configure_request(
        &mut self,
        xwm: XwmId,
        window: X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _reorder: Option<Reorder>,
    ) {
        ignore_stale_xwm!(self, xwm);
        let geometry = asked_rect(rect_of(window.last_configure()), x, y, w, h);
        let size_asked = w.is_some() || h.is_some();
        self.x11_event(
            WindowEvent::ConfigureRequested {
                x11: window.window_id(),
                geometry,
            },
            Some(&window),
        );
        self.answer_configure_request(&window, geometry, size_asked);
    }

    fn configure_notify(
        &mut self,
        xwm: XwmId,
        window: X11Surface,
        geometry: Rectangle<i32, Logical>,
        above: Option<u32>,
    ) {
        ignore_stale_xwm!(self, xwm);
        self.x11_event(
            WindowEvent::Configured {
                x11: window.window_id(),
                geometry: rect_of(geometry),
            },
            Some(&window),
        );
        self.x11_unmanaged_configured(window.window_id(), above);
    }

    fn property_notify(&mut self, xwm: XwmId, window: X11Surface, property: WmWindowProperty) {
        ignore_stale_xwm!(self, xwm);
        match property {
            WmWindowProperty::Title => {
                let title = window.title();
                self.x11_event(
                    WindowEvent::TitleChanged {
                        x11: window.window_id(),
                        title: &title,
                    },
                    Some(&window),
                );
            }
            WmWindowProperty::Class => {
                let meta = Meta::of(&window);
                self.x11_event(WindowEvent::ClassChanged(meta.borrowed()), Some(&window));
            }
            WmWindowProperty::TransientFor => {
                let meta = Meta::of(&window);
                self.x11_event(WindowEvent::ClassChanged(meta.borrowed()), Some(&window));
            }
            WmWindowProperty::NormalHints => self.publish_x11_size_hints(&window),
            // A client that sets or clears its Motif hints after it mapped says whether it draws its own frame.
            WmWindowProperty::MotifHints => {
                if let Some(id) = self
                    .x11
                    .as_ref()
                    .and_then(|running| running.window_for_x11(window.window_id()))
                {
                    self.apply_decoration(id);
                }
            }
            WmWindowProperty::WindowType
            | WmWindowProperty::FrameExtents
            | WmWindowProperty::Hints
            | WmWindowProperty::Protocols
            | WmWindowProperty::Opacity
            | WmWindowProperty::StartupId
            | WmWindowProperty::Pid
            | WmWindowProperty::Other(_) => {}
        }
    }

    fn active_window_request(
        &mut self,
        xwm: XwmId,
        window: X11Surface,
        _timestamp: u32,
        _currently_active_window: Option<X11Surface>,
    ) {
        ignore_stale_xwm!(self, xwm);
        self.x11_event(WindowEvent::ActivationRequested(window.window_id()), Some(&window));
    }

    fn maximize_request(&mut self, xwm: XwmId, window: X11Surface) {
        ignore_stale_xwm!(self, xwm);
        self.x11_ask(&window, WindowAsk::Maximise(true));
    }

    fn unmaximize_request(&mut self, xwm: XwmId, window: X11Surface) {
        ignore_stale_xwm!(self, xwm);
        self.x11_ask(&window, WindowAsk::Maximise(false));
    }

    fn fullscreen_request(&mut self, xwm: XwmId, window: X11Surface) {
        ignore_stale_xwm!(self, xwm);
        self.x11_ask(&window, WindowAsk::Fullscreen(true));
    }

    fn unfullscreen_request(&mut self, xwm: XwmId, window: X11Surface) {
        ignore_stale_xwm!(self, xwm);
        self.x11_ask(&window, WindowAsk::Fullscreen(false));
    }

    fn modal_request(&mut self, xwm: XwmId, window: X11Surface) {
        ignore_stale_xwm!(self, xwm);
        self.x11_modal_changed(&window, true);
    }

    fn unmodal_request(&mut self, xwm: XwmId, window: X11Surface) {
        ignore_stale_xwm!(self, xwm);
        self.x11_modal_changed(&window, false);
    }

    fn minimize_request(&mut self, xwm: XwmId, window: X11Surface) {
        ignore_stale_xwm!(self, xwm);
        self.x11_ask(&window, WindowAsk::Minimise(true));
    }

    fn unminimize_request(&mut self, xwm: XwmId, window: X11Surface) {
        ignore_stale_xwm!(self, xwm);
        self.x11_ask(&window, WindowAsk::Minimise(false));
    }

    fn resize_request(&mut self, xwm: XwmId, window: X11Surface, button: u32, resize_edge: ResizeEdge) {
        ignore_stale_xwm!(self, xwm);
        log::debug!(
            area = "xwayland",
            window = window.window_id(),
            button = button,
            ?resize_edge,
            "an X11 window asks to be resized"
        );
        self.x11_drag_request(&window, TreeRequest::Resize(Some(x11_edge(resize_edge))));
    }

    fn move_request(&mut self, xwm: XwmId, window: X11Surface, button: u32) {
        ignore_stale_xwm!(self, xwm);
        log::debug!(
            area = "xwayland",
            window = window.window_id(),
            button = button,
            "an X11 window asks to be moved"
        );
        self.x11_drag_request(&window, TreeRequest::Move);
    }

    fn disconnected(&mut self, xwm: XwmId) {
        if let Some(index) = self.retired_xwms.iter().position(|wm| wm.id() == xwm) {
            // The connection's last event: nothing more can arrive for this manager.
            self.retired_xwms.swap_remove(index);
            return;
        }
        if let Some(running) = self.x11.as_mut()
            && running.wm.as_ref().is_some_and(|wm| wm.id() == xwm)
        {
            running.dead = true;
        }
    }
}

impl XWaylandShellHandler for State {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        // The global is created with the session, and only the Xwayland client can bind
        // it, so a request cannot arrive without one.
        self.xwayland_shell_state
            .as_mut()
            .expect("xwayland-shell-v1 exists with the session that binds it")
    }

    /// A window and its surface were paired. Xwayland commits a window's first buffer before
    /// it names the pairing, so the commit that carried the pixels found no window; the pairing
    /// is the moment the window's node can first be given them. A surface that has not
    /// committed yet is a no-op here: its commit follows.
    fn surface_associated(&mut self, xwm: XwmId, wl_surface: WlSurface, _surface: X11Surface) {
        ignore_stale_xwm!(self, xwm);
        if let Some(window) = self.window_of(&wl_surface) {
            self.x11_committed(window, &wl_surface);
        } else if let Some(parent) = self.x11_unmanaged_owner(&wl_surface) {
            // A menu's first buffer: the window it is drawn with draws it.
            self.mark_surface_tree_dirty(TreeOwner::Window(parent));
        }
    }
}

impl XWaylandKeyboardGrabHandler for State {
    fn grab(&mut self, surface: WlSurface, seat: Seat<Self>, grab: XWaylandKeyboardGrab<Self>) {
        let allowed = self.x11.as_mut().is_some_and(|running| {
            running
                .surfaces
                .values()
                .find(|window| window.wl_surface().as_ref() == Some(&surface))
                .is_some_and(|window| running.windows.grab_allowed(&window.class(), &window.instance()))
        });
        if !allowed {
            // A grab the configuration refused is not installed: the key that opened a
            // menu reaches the focused window instead.
            log::debug!(area = "xwayland", "a keyboard grab was refused");
            return;
        }
        if let Some(keyboard) = seat.get_keyboard() {
            keyboard.set_grab(self, grab, SERIAL_COUNTER.next_serial());
        }
    }

    fn keyboard_focus_for_xsurface(&self, surface: &WlSurface) -> Option<Self::KeyboardFocus> {
        Some(surface.clone())
    }
}

/// What an X11 window's open, close and role do to the record, over the provider a core with none runs.
#[cfg(test)]
mod core_tests {
    use super::*;

    use gnoblin_types::OutputId;
    use gnoblin_wm_api::{NullWm, Standing, WindowManager, WmEffect};

    fn session() -> NullWm {
        let mut record = NullWm::default();
        let seat = Standing {
            stack: &[],
            focus: None,
        };
        record.output_added(OutputId::new(1), Rect::new(0, 0, 1920, 1080), seat);
        record
    }

    fn id(x11: u64) -> WindowId {
        WindowId::new((1 << 63) | x11)
    }

    fn open(x11: u64, title: &str, transient_for: Option<WindowId>) -> Opened {
        Opened {
            window: id(x11),
            app_id: "XTerm".to_owned(),
            title: title.to_owned(),
            transient_for,
            requested: Rect::new(0, 0, 300, 200),
        }
    }

    /// Opening is what takes an X11 window into management, and the record's answer is the geometry the client is
    /// told to adopt: with no placement policy, the origin at the size the client asked for.
    #[test]
    fn an_opened_window_is_managed_and_told_where_to_sit() {
        let mut record = session();
        let seat = Standing {
            stack: &[],
            focus: None,
        };

        let effects = record
            .open(open_of(&open(3, "kieran@fsociety", None)), seat)
            .expect("the window opens");

        let managed = record.window(id(3)).expect("the window is managed");
        assert_eq!(managed.geometry, Rect::new(0, 0, 300, 200));
        assert!(effects.contains(&WmEffect::Configure {
            window: id(3),
            geometry: managed.geometry,
            state: managed.state,
        }));
    }

    /// A closed window leaves the record, and the focus it held is dropped rather than left pointing at it.
    #[test]
    fn a_closed_window_leaves_the_record() {
        let mut record = session();
        record
            .open(
                open_of(&open(4, "t", None)),
                Standing {
                    stack: &[],
                    focus: None,
                },
            )
            .expect("opens");
        let stack = [id(4)];

        let effects = record.close(
            id(4),
            Standing {
                stack: &stack,
                focus: Some(id(4)),
            },
        );

        assert!(record.window(id(4)).is_none(), "the record holds no window");
        assert_eq!(effects, [WmEffect::Focus(None)]);
    }

    /// A dialog is a dialog of the window it is transient for, on the same output.
    #[test]
    fn a_transient_window_follows_its_parent() {
        let mut record = session();
        record
            .open(
                open_of(&open(6, "main", None)),
                Standing {
                    stack: &[],
                    focus: None,
                },
            )
            .expect("opens");

        record
            .open(
                open_of(&open(7, "open file", Some(id(6)))),
                Standing {
                    stack: &[id(6)],
                    focus: None,
                },
            )
            .expect("opens");

        let child = record.window(id(7)).expect("the dialog is managed");
        assert_eq!(child.transient_for, Some(id(6)));
        assert_eq!(child.kind, WindowKind::Dialog);
        assert_eq!(
            child.output,
            record.window(id(6)).expect("the parent is managed").output
        );
    }
}

/// The same paths over the stock provider (`gnoblin-std-wm`), whose placement and focus policy the assertions name.
#[cfg(test)]
mod tests {
    use super::*;

    use gnoblin_std_wm::Fallback;
    use gnoblin_types::OutputId;
    use gnoblin_wm_api::{Standing, WindowManager, WmEffect};

    fn session() -> Fallback {
        let mut fallback = Fallback::default();
        let seat = Standing {
            stack: &[],
            focus: None,
        };
        fallback.output_added(OutputId::new(1), Rect::new(0, 0, 1920, 1080), seat);
        fallback
    }

    fn id(x11: u64) -> WindowId {
        WindowId::new((1 << 63) | x11)
    }

    fn open(x11: u64, app_id: &str, title: &str) -> Opened {
        Opened {
            window: id(x11),
            app_id: app_id.to_owned(),
            title: title.to_owned(),
            transient_for: None,
            requested: Rect::new(0, 0, 300, 200),
        }
    }

    /// The rectangle the record told a window to use, if it told it anything.
    fn configured(effects: &[WmEffect], window: WindowId) -> Option<Rect> {
        effects.iter().find_map(|effect| match effect {
            WmEffect::Configure {
                window: configured,
                geometry,
                ..
            } if *configured == window => Some(*geometry),
            _ => None,
        })
    }

    fn seat(stack: &[WindowId], focus: Option<WindowId>) -> Standing<'_> {
        Standing { stack, focus }
    }

    /// Opening is what takes an X11 window into management, and the record's answer is the geometry the client is
    /// told to adopt.
    #[test]
    fn an_opened_window_is_managed_and_told_where_to_sit() {
        let mut fallback = session();

        let effects = fallback
            .open(open_of(&open(3, "XTerm", "kieran@fsociety")), seat(&[], None))
            .expect("the window opens");

        let managed = fallback.window(id(3)).expect("the window is managed");
        assert_eq!(configured(&effects, id(3)), Some(managed.geometry));
        assert_eq!(managed.geometry, Rect::new(32, 32, 300, 200));
    }

    /// A closed window leaves the record: no window, no focus, no ghost.
    #[test]
    fn a_closed_window_leaves_the_record() {
        let mut fallback = session();
        fallback
            .open(open_of(&open(4, "XTerm", "t")), seat(&[], None))
            .expect("opens");
        let stack = [id(4)];
        let activate = fallback.activate(id(4), true, seat(&stack, None));
        assert_eq!(activate, [WmEffect::Focus(Some(id(4)))], "the window takes focus");

        let effects = fallback.close(id(4), seat(&stack, Some(id(4))));

        assert!(fallback.window(id(4)).is_none(), "the record holds no window");
        assert_eq!(effects, [WmEffect::Focus(None)]);
    }

    /// A geometry change goes through the record, and the record keeps nothing inside an area: with no plugin to say
    /// otherwise, the answer is exactly the geometry the client asked for, wherever it is.
    #[test]
    fn a_geometry_change_goes_through_the_record() {
        let mut fallback = session();
        fallback
            .open(open_of(&open(5, "XTerm", "t")), seat(&[], None))
            .expect("opens");
        let before = fallback.window(id(5)).expect("managed").geometry;

        // Far outside the output: nothing in the record pulls it back.
        let effects = fallback
            .move_resize(id(5), Rect::new(9_000, 9_000, 600, 400))
            .expect("a floating window moves");

        let managed = fallback.window(id(5)).expect("still managed");
        assert_ne!(managed.geometry, before, "the request moved the window");
        assert_eq!(managed.geometry, Rect::new(9_000, 9_000, 600, 400));
        assert_eq!(configured(&effects, id(5)), Some(managed.geometry));
    }

    /// A dialog follows the window it is transient for instead of being placed on its own, which is what keeps a
    /// file chooser over the application that opened it.
    #[test]
    fn a_transient_window_follows_its_parent() {
        let mut fallback = session();
        fallback
            .open(open_of(&open(6, "App", "main")), seat(&[], None))
            .expect("opens");
        let mut dialog = open(7, "App", "open file");
        dialog.transient_for = Some(id(6));

        fallback.open(open_of(&dialog), seat(&[id(6)], None)).expect("opens");

        let child = fallback.window(id(7)).expect("the dialog is managed");
        assert_eq!(child.transient_for, Some(id(6)));
        assert_eq!(child.kind, WindowKind::Dialog);
        assert_eq!(
            child.output,
            fallback.window(id(6)).expect("the parent is managed").output
        );
    }
}

/// What an X11 client's request asks for.
#[cfg(test)]
mod request_tests {
    use super::*;

    /// Each field the client left alone is the one the compositor last asked for, field by field: a request that sets
    /// only x keeps the last y, and one that sets only the size keeps the last position.
    #[test]
    fn a_field_left_alone_is_the_one_last_asked_for() {
        let last = Rect::new(120, 90, 400, 300);

        assert_eq!(
            asked_rect(last, Some(10), None, None, None),
            Rect::new(10, 90, 400, 300)
        );
        assert_eq!(
            asked_rect(last, None, None, Some(500), Some(350)),
            Rect::new(120, 90, 500, 350)
        );
        assert_eq!(asked_rect(last, None, None, None, None), last);
        assert_eq!(
            asked_rect(last, None, None, Some(0), None).width,
            1,
            "a size is never zero"
        );
    }
}

/// What the session waits for when no server runs. A running server needs the real Xwayland, which the end-to-end
/// tests of the compositor start.
#[cfg(test)]
mod wake_tests {
    use super::*;

    struct Policy;

    impl Session for Policy {
        fn start(&mut self, _now: Instant) -> Start {
            Start::Disabled("a test policy starts nothing".to_owned())
        }

        fn ready(&mut self, _display: u32, _now: Instant) {}

        fn failed(&mut self, _now: Instant) -> Restart {
            Restart::Stop("a test policy gives up".to_owned())
        }

        fn startup_deadline(&self) -> Duration {
            Duration::from_secs(10)
        }
    }

    struct Table;

    impl x11::Windows for Table {
        fn handle(&mut self, _event: WindowEvent<'_>) -> x11::EventOutcome {
            x11::EventOutcome::nothing()
        }

        fn close(&mut self, _window: WindowId) -> x11::EventOutcome {
            x11::EventOutcome::nothing()
        }

        fn allow_grabs(&self) -> bool {
            true
        }

        fn grab_allowed(&self, _class: &str, _instance: &str) -> bool {
            true
        }

        fn managed_window(&self, _xwindow: u32) -> Option<WindowId> {
            None
        }
    }

    fn running() -> Running {
        Running::new(Box::new(Policy), Box::new(Table))
    }

    /// A session that has not started yet starts on the next turn, which needs no sleep to be reached.
    #[test]
    fn a_session_about_to_start_waits_for_no_time() {
        assert_eq!(running().next_wake(Instant::now()), None);
    }

    /// A failed attempt is tried again when the policy's delay is over, and nothing else turns the loop for it.
    #[test]
    fn a_failed_attempt_waits_for_its_restart_delay() {
        let now = Instant::now();
        let mut session = running();
        session.next_start = Some(now + Duration::from_secs(5));
        assert_eq!(session.next_wake(now), Some(Duration::from_secs(5)));
        assert_eq!(
            session.next_wake(now + Duration::from_secs(2)),
            Some(Duration::from_secs(3))
        );
        assert_eq!(
            session.next_wake(now + Duration::from_secs(9)),
            Some(Duration::ZERO),
            "a delay that is over is a turn at once"
        );
    }

    /// A session that gave up waits for nothing: a restart delay it left behind does not wake the loop.
    #[test]
    fn a_session_that_gave_up_waits_for_nothing() {
        let now = Instant::now();
        let mut session = running();
        session.next_start = Some(now + Duration::from_secs(5));
        session.stopped = true;
        assert_eq!(session.next_wake(now), None);
    }
}
