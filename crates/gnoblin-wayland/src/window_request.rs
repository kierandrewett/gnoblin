//! Window requests: what a client, a taskbar or the control surface asks of a toplevel, and how the answer reaches
//! the client.
//!
//! While the plugin host holds the tree and the session is not locked, the plugin is the policy authority. Every request
//! becomes a `request` event on the window's node ([`TreeRequest`]) and nothing else happens: the plugin decides, and
//! answers by writing the node's `maximised`, `fullscreen`, `minimised`, `width` and `height`, or by calling its
//! `close`. The compositor turns those writes into the window's configure ([`State::answer_window_writes`]) and runs
//! the call ([`State::run_window_calls`]). A request the plugin leaves alone changes nothing. A Wayland toplevel is
//! told through its `xdg_toplevel` states and size, an X11 window through its `_NET_WM_STATE` and a configure.
//! A state the client asks for before its window has a node (a toolkit that opens maximised asks before its first buffer)
//! waits for the node and becomes its `request` event once the node is announced, so the plugin decides it too.
//!
//! With no plugin attached the provider decides ([`gnoblin_wm_api::WindowManager`]): the request is applied directly.
//! The protocol files name a [`WindowRequest`] and never reach the record themselves.

use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::utils::Size as SmithaySize;
use smithay::wayland::shell::xdg::ToplevelSurface;
use smithay::xwayland::xwm::X11Surface;

use gnoblin_backend::x11::WindowAsk;
use gnoblin_render::transaction::TreeCall;
use gnoblin_types::{NodeId, OutputId, Rect, Size, WindowId};
use gnoblin_wayland_types::window::WindowRequest;
use gnoblin_wm_api::WindowState;

use crate::extension::{Titlebar, TitlebarGesture};
use crate::observation::{MenuAnchor, MenuSource, WindowChangeRefusal};
use crate::placement_hold::Resend;
use crate::state::{Managed, PendingConfigure, client_size, committed_content, set_flag, x11_geometry};
use crate::tree_frame::TreeRequest;
use crate::{State, log};

/// The request an X11 client's own ask is: the one an `xdg_toplevel` makes for the same thing.
pub(crate) const fn request_of_ask(ask: WindowAsk) -> WindowRequest {
    match ask {
        WindowAsk::Maximise(on) => WindowRequest::Maximise(on),
        WindowAsk::Fullscreen(on) => WindowRequest::Fullscreen(on),
        WindowAsk::Minimise(on) => WindowRequest::Minimise(on),
        WindowAsk::Close => WindowRequest::Close,
    }
}

/// The request event the plugin reads.
const fn tree_request(request: WindowRequest) -> TreeRequest {
    match request {
        WindowRequest::Maximise(true) => TreeRequest::Maximize,
        WindowRequest::Maximise(false) => TreeRequest::Unmaximize,
        WindowRequest::Fullscreen(true) => TreeRequest::Fullscreen,
        WindowRequest::Fullscreen(false) => TreeRequest::Unfullscreen,
        WindowRequest::Minimise(true) => TreeRequest::Minimize,
        WindowRequest::Minimise(false) => TreeRequest::Unminimize,
        WindowRequest::Close => TreeRequest::Close,
        WindowRequest::Activate => TreeRequest::Activate,
        WindowRequest::Raise => TreeRequest::Raise,
        WindowRequest::Lower => TreeRequest::Lower,
    }
}

impl State {
    /// Whether a window is one the compositor manages.
    pub(crate) fn is_managed(&self, window: WindowId) -> bool {
        self.wm.window(window).is_some()
    }

    /// Whether a window holds the seat's keyboard focus, which is the plugin's to give while it holds the tree.
    pub(crate) fn is_focused_window(&self, window: WindowId) -> bool {
        self.keyboard_focus_window() == Some(window)
    }

    /// A window's state, as it stands now: the plugin's node values while the plugin host holds the tree, the record's
    /// otherwise. `None` for a window that is gone.
    pub(crate) fn window_flags(&self, window: WindowId) -> Option<WindowState> {
        let state = self.wm.window(window)?.state;
        Some(self.effective_state(window, state))
    }

    /// `state` with `fullscreen`, `maximised` and `minimised` read from the window's node when a plugin holds the
    /// tree: the node is where the plugin writes them, so the record's copy must not be published over it.
    pub(crate) fn effective_state(&self, window: WindowId, mut state: WindowState) -> WindowState {
        if let Some([fullscreen, maximised, minimised]) = self.composer.plugin_window_flags(window) {
            state.fullscreen = fullscreen;
            state.maximised = maximised;
            state.minimised = minimised;
        }
        state
    }

    /// Whether the window is drawn: it is on an output and not minimised, as the plugin says while it holds the tree.
    pub(crate) fn window_shown(&self, window: WindowId) -> bool {
        self.wm.window(window).is_some_and(|managed| managed.output.is_some())
            && self.window_flags(window).is_some_and(|state| !state.minimised)
    }

    /// Who decides this window's requests, placement and focus: the plugin while the session is unlocked, a holder is
    /// attached to the tree and the window has a node, the window-manager provider otherwise. It is the one place
    /// that asks the question for a window; a question about the holder alone (a control request) reads the scene's
    /// `holder_attached`.
    pub(crate) fn decider(&self, window: WindowId) -> Decider {
        decide(
            self.lock.state() == gnoblin_lock::State::Unlocked,
            self.composer.holder_attached(),
            self.composer.window_node(window).is_some(),
        )
    }

    /// Hands a request to whoever decides it: the plugin as an event on the window's node, or the provider directly
    /// when no holder decides. A state asked for before the window has a node, while the plugin would decide it, waits for the
    /// node ([`State::deliver_asks_before_node`]): a toolkit that opens a window maximised asks before its first buffer, and the
    /// provider answering in the plugin's place put a maximised size in the initial configure that the plugin's node then took
    /// back, so the client left maximised at a size no plugin placed.
    pub(crate) fn window_request(&mut self, window: WindowId, request: WindowRequest) {
        if self.decider(window) == Decider::Plugin
            && let Some(node) = self.composer.window_node(window)
        {
            self.tree.event(node, tree_request(request));
            return;
        }
        // Whether the plugin would decide the request if the window had a node.
        let plugin_would_decide = decide(
            self.lock.state() == gnoblin_lock::State::Unlocked,
            self.composer.holder_attached(),
            true,
        ) == Decider::Plugin;
        if asks_state(request)
            && plugin_would_decide
            && let Some(entry) = self.windows.get_mut(&window)
        {
            entry.asked_before_node.push(request);
            return;
        }
        self.window_request_directly(window, request);
    }

    /// The window's node was announced to the plugin: the states its client asked for before the node existed reach the plugin now,
    /// as requests on the node, in the order they were asked, so the plugin answers them in the batch that tells it of the window.
    pub(crate) fn deliver_asks_before_node(&mut self, node: NodeId) {
        let Some(window) = self.composer.window_of_node(node) else {
            return;
        };
        let asked = self
            .windows
            .get_mut(&window)
            .map(|entry| std::mem::take(&mut entry.asked_before_node))
            .unwrap_or_default();
        for request in asked {
            self.window_request(window, request);
        }
    }

    /// Hands a click on a window's own titlebar to the plugin, as a `titlebar_*` request on the window's node (std
    /// answers as `window_state.titlebar_*` says). With no plugin nothing answers it: a titlebar click has no built-in
    /// action.
    pub(crate) fn titlebar_gesture(&mut self, window: WindowId, gesture: TitlebarGesture) -> Titlebar {
        if self.window_flags(window).is_none() {
            return Titlebar::Unavailable("the window is not managed");
        }
        if self.decider(window) == Decider::Plugin
            && let Some(node) = self.composer.window_node(window)
        {
            self.tree.event(
                node,
                match gesture {
                    TitlebarGesture::DoubleClick => TreeRequest::TitlebarDoubleClick,
                    TitlebarGesture::MiddleClick => TreeRequest::TitlebarMiddleClick,
                    TitlebarGesture::RightClick => TreeRequest::TitlebarRightClick,
                },
            );
            return Titlebar::Performed;
        }
        Titlebar::Unavailable("no plugin answers titlebar clicks")
    }

    /// Applies a request through the record, for a session with no plugin. A request that changes nothing
    /// (maximising a maximised window) is dropped, and a window that is gone is a no-op.
    fn window_request_directly(&mut self, window: WindowId, request: WindowRequest) {
        if self.wm.window(window).is_none() {
            log::trace!(area = "toplevel", %window, ?request, "a request for a window that is gone");
            return;
        }
        let effects = match request {
            WindowRequest::Maximise(on) => self.wm.set_maximised(window, on),
            WindowRequest::Fullscreen(on) => self.with_seat(|wm, seat| wm.set_fullscreen(window, on, seat)),
            WindowRequest::Minimise(on) => self.with_seat(|wm, seat| wm.set_minimised(window, on, seat)),
            WindowRequest::Activate => {
                // The caller is privileged (a taskbar's click, or an earned token): the plan's rule against a
                // client demanding focus is about a client, not about the user's own action.
                log::debug!(area = "toplevel", %window, "activated");
                self.with_seat(|wm, seat| wm.activate(window, true, seat))
            }
            WindowRequest::Raise => self.with_seat(|wm, seat| wm.raise(window, seat)),
            WindowRequest::Lower => self.with_seat(|wm, seat| wm.lower(window, seat)),
            WindowRequest::Close => {
                self.close_window(window);
                return;
            }
        };
        self.apply(effects);
        self.publish();
    }

    /// Moves and resizes a window for a control request. Refused while the plugin host holds the tree: it places its own
    /// windows. Otherwise the record keeps the rectangle inside the work area, as a drag would.
    pub(crate) fn place_by_command(&mut self, window: WindowId, geometry: Rect) -> Result<(), WindowChangeRefusal> {
        if self.composer.holder_attached() {
            return Err(WindowChangeRefusal::Refused);
        }
        let effects = self.wm.move_resize(window, geometry).map_err(Self::refusal_of)?;
        self.apply(effects);
        self.publish();
        Ok(())
    }

    /// Moves a window, and its transients, to another output for a control request, with the same rule as
    /// [`State::place_by_command`].
    pub(crate) fn move_to_output_by_command(
        &mut self,
        window: WindowId,
        output: OutputId,
    ) -> Result<(), WindowChangeRefusal> {
        if self.composer.holder_attached() {
            return Err(WindowChangeRefusal::Refused);
        }
        let effects = self.wm.move_to_output(window, output).map_err(Self::refusal_of)?;
        self.apply(effects);
        self.publish();
        Ok(())
    }

    /// Asks a window's client to close: `xdg_toplevel.close` for a Wayland window, the X11 policy's close
    /// otherwise. `false` when nothing was asked.
    pub(crate) fn close_window(&mut self, window: WindowId) -> bool {
        if self.toplevel_of(window).is_some() {
            self.toplevel_close(window);
            true
        } else {
            self.close_x11_window(window)
        }
    }

    /// Sends SIGKILL to the process behind a window's client, as the plugin's `kill` call asks. The signal goes through
    /// a pidfd opened for the process the client connected as, so a pid that was reused since is never signalled; the
    /// compositor's own process and init are refused, as are a window whose process is unknown or has disconnected.
    /// `false` when nothing was signalled.
    pub(crate) fn kill_window(&mut self, window: WindowId) -> bool {
        let identity = match self.window_process_for_control(window) {
            Some(crate::WindowProcess::Connected(identity)) => identity,
            other => {
                log::debug!(area = "toplevel", %window, ?other, "a kill for a window with no process the compositor can name");
                return false;
            }
        };
        match identity.kill_target() {
            Ok(target) => target.kill(),
            Err(refusal) => {
                log::debug!(area = "toplevel", %window, ?refusal, "a kill was refused");
                false
            }
        }
    }

    /// Runs the method calls the plugin made on window nodes. `close` asks the client to close, and the client
    /// decides whether it exits. `kill` ends its process. `show_menu` asks for the window menu at the pointer, as the
    /// client's own request does. `release` lets a closed window the plugin kept for its animation go (`linger_ms`).
    pub(crate) fn run_window_calls(&mut self, calls: Vec<TreeCall>) {
        for call in calls {
            let Some(window) = self.composer.window_of_node(call.node) else {
                continue;
            };
            match call.method.as_str() {
                "close" => {
                    self.close_window(window);
                }
                "kill" => {
                    self.kill_window(window);
                }
                "release" => {
                    self.composer.release_lingering(window);
                }
                "show_menu" => {
                    let at = self.pointer_position;
                    let anchor = MenuAnchor::point(at.x.round() as i32, at.y.round() as i32);
                    self.request_window_menu(window, anchor, MenuSource::Extension);
                }
                other => log::trace!(area = "toplevel", %window, method = other, "a window call nothing answers"),
            }
        }
    }

    /// Answers the plugin's writes to window nodes with configures: the node's `maximised`, `fullscreen`, `minimised`
    /// and size become the toplevel's pending state, and one configure goes out when any of it changed.
    pub(crate) fn answer_window_writes(&mut self, nodes: Vec<NodeId>) {
        if nodes.is_empty() {
            return;
        }
        for node in nodes {
            if let Some(window) = self.composer.window_of_node(node) {
                self.configure_from_node(window);
            }
        }
        // The taskbars' lists and the snapshot follow the flags the plugin wrote.
        self.publish();
    }

    /// The room the output a window is on gives windows, which its client is told as its bounds: the rectangle a plugin wrote on
    /// the output's screen node (`area`), else the whole output. `None` when the window has no output.
    pub(crate) fn area_of(&self, window: WindowId) -> Option<Rect> {
        let output = self.wm.window(window)?.output?;
        self.composer
            .screen_area(output)
            .or_else(|| self.wm.output(output).map(|output| output.rect))
    }

    /// Brings one window's pending configure in line with its node.
    fn configure_from_node(&mut self, window: WindowId) {
        self.configure_from_node_sized(window, None);
    }

    /// [`Self::configure_from_node`], telling the client `told` as its size when there is one: a size the plugin wrote that waited
    /// for the pictures of the window's frame (`size_hold`) goes out as it was written, not as the node has it by now.
    pub(crate) fn configure_from_node_sized(&mut self, window: WindowId, told: Option<(u32, u32)>) {
        let Some(managed) = self.wm.window(window) else {
            return;
        };
        let state = self.effective_state(window, managed.state);
        let size = self
            .composer
            .window_node_size(window)
            .filter(|&(width, height)| width > 0 && height > 0);
        let Some(toplevel) = self.toplevel_of(window) else {
            self.configure_x11_from_node(window, state, told.or(size), told.is_none());
            return;
        };
        // The node is the size the client drew; a client behind the plugin's writes drew a size the plugin has passed. It is
        // asked for the size the plugin last wrote, so a late commit never goes back to it as a new size to draw.
        let size = self
            .composer
            .window_asked_size(window)
            .filter(|&(width, height)| width > 0 && height > 0)
            .or(size);
        let size = told.or(size);
        // A minimised window is hidden: its client is told it is suspended and leaves the outputs, as a window on
        // another workspace does.
        let suspended = toplevel.with_pending_state(|pending| pending.states.contains(xdg_toplevel::State::Suspended));
        if suspended != state.minimised {
            self.set_visible(window, !state.minimised);
        }
        // A tiled window is told all four edges and is sent the area as its bounds, so its client drops the border and rounding
        // it draws for itself and fits the area. Every window's first configure carries the area too, from
        // `State::toplevel_committed`.
        // The edges the plugin wrote to `tiled_edges` are told the same way, alone (a window snapped to a part of the work area fills
        // it), with no bounds.
        let tiled = self.composer.plugin_window_tiled(window);
        let edges = if tiled {
            [true; 4]
        } else {
            self.composer.plugin_window_tiled_edges(window)
        };
        let bounds = if tiled { self.area_of(window) } else { None };
        // While the window is held for its placement, the plugins write its first size, and a client that has been told no size
        // chose its own. A node that holds that size (the layout kept it, or wrote back the size it had) asks nothing new of it: the
        // size is left out of the configure the hold ends with, so it stays the client's to choose and the client does not redraw
        // for a size it has. A maximised, fullscreen or tiled window is always told its size, and so is a placed window whose plugin
        // writes a size.
        let size = size.filter(|&size| {
            !self.configures_held(window)
                || state.maximised
                || state.fullscreen
                || edges.contains(&true)
                || toplevel.with_pending_state(|pending| pending.size.is_some())
                || client_size(toplevel.wl_surface()) != Some(size)
        });
        // A size that the pictures of the window's frame are not painted for waits for them; the state that goes with it waits too. The
        // size the toplevel was last told, or else the size its client has drawn, is no new size.
        if told.is_none() {
            let known = crate::size_hold::pending_size(&toplevel).or_else(|| client_size(toplevel.wl_surface()));
            if self.hold_size_for_pictures(window, size, known) {
                return;
            }
        }
        if write_pending(&toplevel, state, size, edges, bounds)
            && toplevel.is_initial_configure_sent()
            && let Some(serial) = self.send_toplevel_configure(window, &toplevel, Resend::IfChanged)
        {
            // The next drawn frame waits, briefly, for the client to commit it; a newer configure replaces an older one.
            self.configured.retain(|(configured, _)| *configured != window);
            self.configured
                .push((window, PendingConfigure::Toplevel(toplevel.clone(), serial)));
        }
        log::debug!(
            area = "toplevel",
            %window,
            maximised = state.maximised,
            fullscreen = state.fullscreen,
            minimised = state.minimised,
            ?size,
            tiled,
            ?edges,
            "configured from the plugin's node"
        );
    }

    /// The size an X11 window was last told, or has: what its last configure named while Xwayland has not drawn it, else its
    /// geometry.
    fn x11_told_size(&self, window: WindowId) -> Option<(u32, u32)> {
        if let Some((_, PendingConfigure::X11(_, sent))) = self.configured.iter().find(|(held, _)| *held == window) {
            return Some((sent.width, sent.height));
        }
        let Some(Managed::X11(surface)) = self.windows.get(&window).map(|entry| &entry.surface) else {
            return None;
        };
        let size = surface.geometry().size;
        Some((u32::try_from(size.w).ok()?, u32::try_from(size.h).ok()?))
    }

    /// Brings an X11 window in line with its node: the three flags become its `_NET_WM_STATE`, and the frame
    /// the plugin placed it in becomes its configure, so the client hears where it is and how big. A new size is
    /// waited for as a toplevel's configure is: the frame that sent it draws the client's commit of it, and the frame
    /// parts the plugin lays out for it, rather than the content of the new size under a titlebar of the old one. A size is also
    /// held for the pictures of the window's frame, as a toplevel's is (`size_hold`); `holdable` is false for the configure that
    /// ends a hold, which goes out as it is. A move that comes while a size waits goes out with it.
    fn configure_x11_from_node(
        &mut self,
        window: WindowId,
        state: WindowState,
        size: Option<(u32, u32)>,
        holdable: bool,
    ) {
        // A new size waits for the pictures of the window's frame, and the flags and the move wait with it, as a toplevel's state does.
        if holdable && !state.minimised && self.hold_size_for_pictures(window, size, self.x11_told_size(window)) {
            return;
        }
        let answer = x11_answer(state, self.composer.window_frame(window), size);
        // `_NET_WM_STATE_HIDDEN` follows the window's visibility, which `set_visible` owns below.
        self.sync_x11_flags(window, |flags| X11Flags {
            maximised: answer.maximised,
            fullscreen: answer.fullscreen,
            ..flags
        });
        let Some(Managed::X11(surface)) = self.windows.get(&window).map(|entry| &entry.surface) else {
            return;
        };
        if let Some(rect) = answer.frame {
            match surface.configure(Some(x11_geometry(rect))) {
                Ok(()) => {
                    let sent = Size::new(rect.width, rect.height);
                    // A window with content of another size draws this one next; a move leaves nothing to wait for.
                    let resized = surface
                        .wl_surface()
                        .and_then(|surface| committed_content(&surface))
                        .is_some_and(|(_, content)| content.size != sent);
                    let pending = resized.then(|| PendingConfigure::X11(surface.clone(), sent));
                    self.configured.retain(|(configured, _)| *configured != window);
                    if let Some(pending) = pending {
                        self.configured.push((window, pending));
                    }
                }
                Err(error) => log::debug!(area = "toplevel", %error, %window, "the X11 configure failed"),
            }
        }
        self.set_visible(window, !answer.hidden);
        log::debug!(
            area = "toplevel",
            %window,
            maximised = answer.maximised,
            fullscreen = answer.fullscreen,
            minimised = answer.hidden,
            rect = ?answer.frame,
            "configured an X11 window from the plugin's node"
        );
    }

    /// Writes the `_NET_WM_STATE` flags an X11 window is told. `update` turns the flags the window holds into the
    /// ones it should, and only the atoms that differ are written, so each caller owns the flags it names and
    /// leaves the rest as they are: a window the table holds no X11 surface for is left alone.
    pub(crate) fn sync_x11_flags(&self, window: WindowId, update: impl FnOnce(X11Flags) -> X11Flags) {
        let Some(Managed::X11(surface)) = self.windows.get(&window).map(|entry| &entry.surface) else {
            return;
        };
        let writes = X11Flags::of(surface).writes_to(update(X11Flags::of(surface)));
        if let Some(maximised) = writes.maximised
            && let Err(error) = surface.set_maximized(maximised)
        {
            log::debug!(area = "toplevel", %error, %window, "the X11 maximised state was not sent");
        }
        if let Some(fullscreen) = writes.fullscreen
            && let Err(error) = surface.set_fullscreen(fullscreen)
        {
            log::debug!(area = "toplevel", %error, %window, "the X11 fullscreen state was not sent");
        }
        if let Some(hidden) = writes.hidden
            && let Err(error) = surface.set_hidden(hidden)
        {
            log::debug!(area = "toplevel", %error, %window, "the X11 hidden state was not sent");
        }
    }
}

/// Who decides a window's requests, placement and focus ([`State::decider`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decider {
    /// The plugin, through an event on the window's node.
    Plugin,
    /// The window-manager provider, applied directly. `NullWm` when the session has none.
    Provider,
}

/// Whether the plugin decides: the session is unlocked, a holder is attached to the tree and the window has a node.
const fn decide(unlocked: bool, holder_attached: bool, has_node: bool) -> Decider {
    if unlocked && holder_attached && has_node {
        Decider::Plugin
    } else {
        Decider::Provider
    }
}

/// Whether a request asks for a state of the window (maximised, fullscreen, minimised), which a client may ask for before its
/// window has a node.
const fn asks_state(request: WindowRequest) -> bool {
    matches!(
        request,
        WindowRequest::Maximise(_) | WindowRequest::Fullscreen(_) | WindowRequest::Minimise(_)
    )
}

/// What an X11 window is told for the state its node holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct X11Answer {
    /// `_NET_WM_STATE_MAXIMIZED_*`.
    maximised: bool,
    /// `_NET_WM_STATE_FULLSCREEN`.
    fullscreen: bool,
    /// `_NET_WM_STATE_HIDDEN`.
    hidden: bool,
    /// The configure to send: the node's frame with the size the plugin wrote, or `None` when the node has no frame.
    frame: Option<Rect>,
}

/// The rectangle an X11 client is granted when it asks for a size while a plugin decides its placement.
///
/// The plugin owns where a window is and what state it is in, and an X11 client owns how big it draws, as a Wayland
/// client's committed size is its own: a floating window is granted the size it asked for at the frame the plugin
/// placed it in. A maximised or fullscreen window, or one the plugin tiled, has a size the plugin wrote, so it is
/// granted nothing and the client is told the geometry it has. `None` also for a request that did not ask for a size
/// and for a window with no frame.
pub(crate) fn x11_grant(
    frame: Option<Rect>,
    plugin_flags: Option<[bool; 3]>,
    tiled: bool,
    asked: Rect,
    size_asked: bool,
) -> Option<Rect> {
    let [fullscreen, maximised, _minimised] = plugin_flags.unwrap_or_default();
    if !size_asked || tiled || fullscreen || maximised {
        return None;
    }
    let frame = frame?;
    Some(Rect::new(frame.x, frame.y, asked.width.max(1), asked.height.max(1)))
}

/// The X11 answer for the plugin's flags, the node's frame and the size the plugin wrote.
fn x11_answer(state: WindowState, frame: Option<Rect>, size: Option<(u32, u32)>) -> X11Answer {
    let frame = match (frame, size) {
        (Some(frame), Some((width, height))) => Some(Rect::new(frame.x, frame.y, width, height)),
        (frame, _) => frame,
    };
    X11Answer {
        maximised: state.maximised,
        fullscreen: state.fullscreen,
        hidden: state.minimised,
        frame,
    }
}

/// The `_NET_WM_STATE` flags the compositor owns on an X11 window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct X11Flags {
    /// `_NET_WM_STATE_MAXIMIZED_VERT` and `_HORZ`.
    pub(crate) maximised: bool,
    /// `_NET_WM_STATE_FULLSCREEN`.
    pub(crate) fullscreen: bool,
    /// `_NET_WM_STATE_HIDDEN`.
    pub(crate) hidden: bool,
}

/// The flags to write to an X11 window: `None` for one that already holds the wanted value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct X11Writes {
    pub(crate) maximised: Option<bool>,
    pub(crate) fullscreen: Option<bool>,
    pub(crate) hidden: Option<bool>,
}

impl X11Flags {
    /// The writes that take a window holding `self` to `wanted`.
    pub(crate) fn writes_to(self, wanted: Self) -> X11Writes {
        let change = |current: bool, wanted: bool| (current != wanted).then_some(wanted);
        X11Writes {
            maximised: change(self.maximised, wanted.maximised),
            fullscreen: change(self.fullscreen, wanted.fullscreen),
            hidden: change(self.hidden, wanted.hidden),
        }
    }

    /// What a window that maps with these flags already set is asking for: one ask per flag it holds.
    pub(crate) fn asks(self) -> Vec<WindowAsk> {
        let mut asks = Vec::new();
        if self.maximised {
            asks.push(WindowAsk::Maximise(true));
        }
        if self.fullscreen {
            asks.push(WindowAsk::Fullscreen(true));
        }
        if self.hidden {
            asks.push(WindowAsk::Minimise(true));
        }
        asks
    }

    /// The flags an X11 surface holds now.
    pub(crate) fn of(surface: &X11Surface) -> Self {
        Self {
            maximised: surface.is_maximized(),
            fullscreen: surface.is_fullscreen(),
            hidden: surface.is_hidden(),
        }
    }
}

/// Writes the plugin's answer into a toplevel's pending state. Returns whether it changed, so a write that says what
/// the client already has sends nothing.
fn write_pending(
    toplevel: &ToplevelSurface,
    state: WindowState,
    size: Option<(u32, u32)>,
    tiled: [bool; 4],
    bounds: Option<Rect>,
) -> bool {
    toplevel.with_pending_state(|pending| {
        let mut changed = false;
        for (edge, tiled) in [
            xdg_toplevel::State::TiledLeft,
            xdg_toplevel::State::TiledRight,
            xdg_toplevel::State::TiledTop,
            xdg_toplevel::State::TiledBottom,
        ]
        .into_iter()
        .zip(tiled)
        {
            if pending.states.contains(edge) != tiled {
                set_flag(&mut pending.states, edge, tiled);
                changed = true;
            }
        }
        let bounds = bounds.map(|area| SmithaySize::from((area.width as i32, area.height as i32)));
        if pending.bounds != bounds {
            pending.bounds = bounds;
            changed = true;
        }
        for (flag, on) in [
            (xdg_toplevel::State::Maximized, state.maximised),
            (xdg_toplevel::State::Fullscreen, state.fullscreen),
        ] {
            if pending.states.contains(flag) != on {
                set_flag(&mut pending.states, flag, on);
                changed = true;
            }
        }
        if let Some((width, height)) = size {
            let size = SmithaySize::from((width as i32, height as i32));
            if pending.size != Some(size) {
                pending.size = Some(size);
                changed = true;
            }
        }
        changed
    })
}

#[cfg(test)]
mod tests {
    use gnoblin_backend::x11::WindowAsk;
    use gnoblin_types::Rect;
    use gnoblin_wm_api::WindowState;

    use super::{Decider, X11Answer, X11Flags, X11Writes, decide, request_of_ask, tree_request, x11_answer};
    use crate::tree_frame::TreeRequest;
    use gnoblin_wayland_types::window::WindowRequest;

    const FRAME: Rect = Rect::new(40, 50, 300, 200);

    // An X11 window's maximise, fullscreen and minimise requests, from a client, a taskbar or the control surface,
    // are the same node requests a Wayland toplevel's are: the plugin reads them by name.
    #[test]
    fn an_x11_window_state_request_becomes_the_node_request_the_plugin_reads() {
        let named = |request: WindowRequest| tree_request(request).name();
        assert_eq!(named(WindowRequest::Maximise(true)), "maximize");
        assert_eq!(named(WindowRequest::Maximise(false)), "unmaximize");
        assert_eq!(named(WindowRequest::Fullscreen(true)), "fullscreen");
        assert_eq!(named(WindowRequest::Fullscreen(false)), "unfullscreen");
        assert_eq!(named(WindowRequest::Minimise(true)), "minimize");
        assert_eq!(named(WindowRequest::Minimise(false)), "unminimize");
        assert_eq!(named(WindowRequest::Close), "close");
        assert_eq!(tree_request(WindowRequest::Activate), TreeRequest::Activate);
        assert_eq!(tree_request(WindowRequest::Raise), TreeRequest::Raise);
        assert_eq!(tree_request(WindowRequest::Lower), TreeRequest::Lower);
    }

    // With a holder attached the request is the plugin's; with none, a locked session or a window with no node it is
    // the provider's, which applies it (`gnoblin-wm-api` holds the contract, `gnoblin-std-wm` the stock provider).
    #[test]
    fn a_request_goes_to_the_plugin_only_while_it_holds_the_tree_unlocked_and_the_window_has_a_node() {
        assert_eq!(decide(true, true, true), Decider::Plugin);
        assert_eq!(decide(true, false, true), Decider::Provider, "no holder is attached");
        assert_eq!(decide(false, true, true), Decider::Provider, "the session is covered");
        assert_eq!(
            decide(true, true, false),
            Decider::Provider,
            "the window has no node yet"
        );
    }

    // The plugin writes the three flags and a size; an X11 window hears them as its `_NET_WM_STATE` and a configure
    // at the frame the plugin placed it in.
    #[test]
    fn the_plugins_flags_and_size_become_the_x11_windows_state_and_frame() {
        let state = WindowState {
            maximised: true,
            fullscreen: false,
            minimised: false,
        };
        assert_eq!(
            x11_answer(state, Some(FRAME), Some((640, 480))),
            X11Answer {
                maximised: true,
                fullscreen: false,
                hidden: false,
                frame: Some(Rect::new(40, 50, 640, 480)),
            },
            "the size the plugin wrote replaces the frame's, and the position stays"
        );
        let fullscreen = WindowState {
            maximised: false,
            fullscreen: true,
            minimised: false,
        };
        let answer = x11_answer(fullscreen, Some(FRAME), Some((1920, 1080)));
        assert!(answer.fullscreen && !answer.maximised && !answer.hidden);
    }

    #[test]
    fn a_minimised_x11_window_is_told_it_is_hidden() {
        let state = WindowState {
            minimised: true,
            ..WindowState::default()
        };
        let answer = x11_answer(state, Some(FRAME), None);
        assert!(answer.hidden);
        assert_eq!(
            answer.frame,
            Some(FRAME),
            "with no size written the frame is kept as it is"
        );
        assert!(!x11_answer(WindowState::default(), Some(FRAME), None).hidden);
    }

    // A window whose node has no frame yet is sent its flags and no configure: there is nowhere to put it.
    #[test]
    fn an_x11_window_with_no_frame_is_sent_no_configure() {
        let answer = x11_answer(WindowState::default(), None, Some((640, 480)));
        assert_eq!(answer.frame, None);
    }

    // An X11 client's own ask is the request an `xdg_toplevel` makes for the same thing, so a plugin reads one name
    // for both and the record applies one rule to both.
    #[test]
    fn an_x11_clients_own_ask_is_the_request_an_xdg_toplevel_makes() {
        assert_eq!(request_of_ask(WindowAsk::Maximise(true)), WindowRequest::Maximise(true));
        assert_eq!(
            request_of_ask(WindowAsk::Maximise(false)),
            WindowRequest::Maximise(false)
        );
        assert_eq!(
            request_of_ask(WindowAsk::Fullscreen(true)),
            WindowRequest::Fullscreen(true)
        );
        assert_eq!(
            request_of_ask(WindowAsk::Fullscreen(false)),
            WindowRequest::Fullscreen(false)
        );
        assert_eq!(request_of_ask(WindowAsk::Minimise(true)), WindowRequest::Minimise(true));
        assert_eq!(
            request_of_ask(WindowAsk::Minimise(false)),
            WindowRequest::Minimise(false)
        );
        assert_eq!(request_of_ask(WindowAsk::Close), WindowRequest::Close);
        assert_eq!(
            tree_request(request_of_ask(WindowAsk::Maximise(true))).name(),
            "maximize"
        );
        assert_eq!(
            tree_request(request_of_ask(WindowAsk::Minimise(true))).name(),
            "minimize"
        );
    }

    // Only the `_NET_WM_STATE` atoms that differ are written: a state the window already has costs the X server no
    // property change, and a flag the caller does not own is left as the window has it.
    #[test]
    fn only_the_x11_flags_that_change_are_written() {
        let current = X11Flags {
            maximised: true,
            fullscreen: false,
            hidden: false,
        };
        assert_eq!(
            current.writes_to(current),
            X11Writes::default(),
            "nothing changed, nothing written"
        );
        assert_eq!(
            current.writes_to(X11Flags {
                maximised: false,
                fullscreen: true,
                hidden: false,
            }),
            X11Writes {
                maximised: Some(false),
                fullscreen: Some(true),
                hidden: None,
            }
        );
        assert_eq!(
            current.writes_to(X11Flags {
                hidden: true,
                ..current
            }),
            X11Writes {
                hidden: Some(true),
                ..X11Writes::default()
            }
        );
    }

    // A window that maps with `_NET_WM_STATE` already set, or with `WM_HINTS` initial state iconic, is asking for
    // that state: each flag it holds is the ask the same message would have made, and a plain window asks nothing.
    #[test]
    fn a_window_that_maps_with_state_set_asks_for_it() {
        assert_eq!(X11Flags::default().asks(), Vec::<WindowAsk>::new());
        assert_eq!(
            X11Flags {
                maximised: true,
                fullscreen: true,
                hidden: true,
            }
            .asks(),
            vec![
                WindowAsk::Maximise(true),
                WindowAsk::Fullscreen(true),
                WindowAsk::Minimise(true)
            ]
        );
    }
}
