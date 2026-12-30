//! The compositor state: the Smithay protocol state, the window record and the
//! translation between them.
//!
//! Every protocol handler in [`crate::protocols`] turns a request into a call on the window-manager provider
//! ([`WindowManager`], which holds the record of windows and outputs) or, while the plugin host holds the tree, into an event
//! on the window's node. The decisions the provider returns come back here, where they become client configures, seat
//! focus and output enter/leave. The provider decides nothing while a plugin is attached: the plugin does
//! ([`State::decider`]).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use smithay::backend::input::{Axis, AxisSource, ButtonState, InputTime, TouchSlot};
use smithay::backend::renderer::utils::with_renderer_surface_state;
use smithay::desktop::utils::{bbox_from_surface_tree, under_from_surface_tree};
use smithay::desktop::{PopupManager, WindowSurfaceType};
use smithay::input::keyboard::KeyboardHandle;
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, CursorIcon, CursorImageStatus, MotionEvent, RelativeMotionEvent,
};
use smithay::input::touch::{DownEvent, MotionEvent as TouchMotionEvent, TouchHandle, UpEvent};
use smithay::input::{Seat, SeatState, pointer::PointerHandle};
use smithay::output::{Mode, Output, PhysicalProperties, Scale as OutputScale, Subpixel};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::Display;
use smithay::reexports::wayland_server::backend::{GlobalId, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, DisplayHandle, Resource};
use smithay::utils::{Logical, Point as SmithayPoint, Rectangle, SERIAL_COUNTER, Serial, Size as SmithaySize};
use smithay::wayland::compositor::{
    CompositorState, SurfaceAttributes, TraversalAction, with_states, with_surface_tree_downward,
};
use smithay::wayland::content_type::ContentTypeState;
use smithay::wayland::cursor_shape::CursorShapeManagerState;
use smithay::wayland::foreign_toplevel_list::ForeignToplevelListState;
use smithay::wayland::idle_inhibit::IdleInhibitManagerState;
use smithay::wayland::input_method::{InputMethodManagerState, PopupSurface};
use smithay::wayland::keyboard_shortcuts_inhibit::{KeyboardShortcutsInhibitState, KeyboardShortcutsInhibitor};
use smithay::wayland::output::OutputManagerState;
use smithay::wayland::pointer_constraints::PointerConstraintsState;
use smithay::wayland::pointer_gestures::PointerGesturesState;
use smithay::wayland::presentation::PresentationState;
use smithay::wayland::relative_pointer::RelativePointerManagerState;
use smithay::wayland::security_context::SecurityContextState;
use smithay::wayland::selection::data_device::DataDeviceState;
use smithay::wayland::selection::ext_data_control::DataControlState as ExtDataControlState;
use smithay::wayland::selection::primary_selection::PrimarySelectionState;
use smithay::wayland::selection::wlr_data_control::DataControlState as WlrDataControlState;
use smithay::wayland::session_lock::SessionLockManagerState;
use smithay::wayland::shell::wlr_layer::WlrLayerShellState;
use smithay::wayland::shell::xdg::decoration::XdgDecorationState;
use smithay::wayland::shell::xdg::dialog::ToplevelDialogHint;
use smithay::wayland::shell::xdg::{
    ToplevelState, ToplevelStateSet, ToplevelSurface, XdgShellState, XdgToplevelSurfaceData,
};
use smithay::wayland::shm::ShmState;
use smithay::wayland::single_pixel_buffer::SinglePixelBufferState;
use smithay::wayland::text_input::TextInputManagerState;
use smithay::wayland::xdg_activation::XdgActivationState;
use smithay::wayland::xdg_system_bell::XdgSystemBellState;
use smithay::wayland::xdg_toplevel_icon::{ToplevelIconCachedState, XdgToplevelIconManager};
use smithay::wayland::xdg_toplevel_tag::{XdgToplevelTagManager, XdgToplevelTagSurfaceData};
use smithay::wayland::xwayland_keyboard_grab::XWaylandKeyboardGrabState;
use smithay::wayland::xwayland_shell::XWaylandShellState;
use smithay::xwayland::xwm::X11Surface;

use gnoblin_backend::render::compose::{BufferDamage, Composer, Content, Landing, ScreenInfo, Setting, TreeOwner};
use gnoblin_backend::{Host, InputEvent, TouchPhase};
use gnoblin_config::{Protocol, Protocols};
use gnoblin_input::Activity;
use gnoblin_lock::{Embargo, Lock, State as LockState};
use gnoblin_render::transaction::PointerInput;
use gnoblin_render::{Band, Mat4};
use gnoblin_render_frame::frame::{ColourMatrix, Layer, OutputFrame, View};
use gnoblin_types::{NodeId, OutputId, PointF, Rect, RectF, Size, Tick, WindowId, WorkspaceId};
use gnoblin_wayland_types::decoration::DecorationWanted;
use gnoblin_wm_api::{NewWindowFocus, Open, Standing, WindowKind, WindowManager, WindowState, WmEffect, WmRefusal};

use crate::extension::Extension;
use crate::frame_policy::{CallbackPacer, Pacing};
use crate::keyboard::KeyboardTables;
use crate::layer_draw::Over;
use crate::modal::{Modal, ModalEvent};
use crate::observation::{
    LockObservation, MenuAnchor, MenuRequest, MenuSource, ObservedWindow, Observer, PresentAnswer, SessionSnapshot,
    WindowChange, WindowChangeRefusal, WindowVisual, WindowVisualRefusal,
};
use crate::output_control::OutputControlState;
use crate::placement_hold::Resend;
use crate::protocols::capture_shared::CaptureTables;
use crate::server::StartupError;
use crate::session_lock::ExtSessionLockV1Tables;
use crate::tree_frame::{TreeFrame, TreeHooks, TreeInput, TreeRequest};
use crate::window_request::{Decider, X11Flags};
use gnoblin_wayland_api::access::{Access, ClientRole, Global};
use gnoblin_wayland_protocols::ext_idle_notify_v1::{ExtIdleNotifyV1Tables, IDLE_PUBLISH_MS, IdleNotifyExt as _};
use gnoblin_wayland_protocols::wl_data_device_manager::WlDataDeviceManagerSelections;
use gnoblin_wayland_protocols::wp_fractional_scale_v1::FractionalScaleExt as _;
use gnoblin_wayland_protocols::wp_presentation_time::WpPresentationTimeTables;
use gnoblin_wayland_protocols::wp_tearing_control_v1::WpTearingControlV1Hint;
use gnoblin_wayland_protocols::xdg_activation_v1::XdgActivationV1;
use gnoblin_wayland_protocols::zwlr_foreign_toplevel_management_v1::ForeignToplevels;
use gnoblin_wayland_protocols::zwlr_layer_shell_v1::ZwlrLayerShellV1Layers;
use gnoblin_wayland_protocols::zwlr_output_management_v1::ZwlrOutputManagementV1State;
use gnoblin_wayland_protocols::zwp_keyboard_shortcuts_inhibit_v1::ShortcutInhibitExt as _;
use gnoblin_wayland_protocols::zwp_pointer_constraints_v1::{
    PointerConstraintsExt as _, ZwpPointerConstraintsV1Tables,
};
use gnoblin_wayland_protocols::zxdg_output_v1::XdgOutputExt as _;
use gnoblin_wayland_types::window::WindowRequest;

use crate::log;

/// The number every `workspace` object's id counts up from: the first workspace the desktop names is 2. The compositor keeps no
/// workspace of its own (1 was its implicit one, which is gone), so the ids of the desktop's workspaces stay as they were.
const WORKSPACE_ID_FLOOR: u64 = 1;

/// The Linux evdev code of the left button, which a touch stands for when the plugin is told of it.
const BTN_LEFT: u32 = 0x110;

/// How many window menu requests the session keeps for a reader to catch up on. A reader
/// that polls slower than requests arrive loses the oldest, so the bound is generous: a
/// request is a human action, not a stream.
const MENU_REQUESTS_KEPT: usize = 32;

/// The keyboard repeat settings a session starts with: the delay before a held key
/// repeats, and the gap between repeats, both in milliseconds. These are the values the
/// configuration reference defaults to.
pub(crate) const KEY_REPEAT_DELAY: i32 = 200;
/// The gap, in milliseconds, between repeats once a key repeat has started.
pub(crate) const KEY_REPEAT_INTERVAL: i32 = 40;

/// How long the session must be free of input before a window may be presented. A focus
/// change while the user is typing moves their keystrokes to another window, so a present
/// waits for this much quiet, in milliseconds.
pub(crate) const PRESENT_QUIET_MS: u64 = 250;

/// How long a frame that told the plugin of a drag's motion waits for the plugin's answer before it is drawn without it.
/// Bounded, so a plugin that is busy, or that does not answer this drag at all, delays a frame by no more than this: a
/// fifth of a 60 Hz refresh.
const DRAG_ANSWER_WAIT: std::time::Duration = std::time::Duration::from_millis(3);

/// How the plugin has answered the drag in progress: whether the next frame that tells it of the drag's motion waits
/// [`DRAG_ANSWER_WAIT`] for its answer. A drag starts `Prompt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragAnswer {
    /// It answered every wait so far: the next frame waits.
    Prompt,
    /// The last frame's wait ran out. The next frame that is drawn tells which kind of plugin this is: one whose answer
    /// arrived since then is [`Self::Slow`], one that sent nothing is [`Self::Quiet`].
    Missed,
    /// It does not answer this drag's motion (a press on one of its buttons, a move still under its threshold): no frame
    /// waits until it sends work again, and then the frames wait again.
    Quiet,
    /// It answers, but later than the wait: no frame of this drag waits again.
    Slow,
}

/// How long a frame that sent a window a configure waits for the client to commit it before it is drawn without the
/// commit. A quick client (foot answers in 1-2 ms) then shows its new size in the frame the plugin's resize lands in,
/// rather than one frame later; a client that misses it costs a frame this much of its 16 ms.
const COMMIT_WAIT: std::time::Duration = std::time::Duration::from_millis(4);

/// How many frames in a row a window may miss [`COMMIT_WAIT`] before frames stop waiting for it: a client that draws
/// slower than the wait (or allocates a new GPU buffer per size, whose creation is answered on the next turn) costs at
/// most this many waits in a row.
const COMMIT_MISSES: u8 = 2;

/// Once a window has missed [`COMMIT_MISSES`] waits in a row, one frame in this many of those that sent it a configure
/// waits for it again, and the others are drawn without waiting. A client that is slow only at the start of a drag (GTK
/// draws its first sizes late, then answers in 1-2 ms) is caught up again within this many frames rather than drawn a
/// frame late for the rest of the drag; one that stays slow costs one wait in this many frames.
const COMMIT_SKIPS: u8 = 4;

/// How long, from the start of the commit wait, a frame that sent a window a size the plugin wrote waits for the plugin's
/// next transaction: the one that lays the window's frame out for that size. std's toolkit lays its frames out in a turn
/// after its answer, and its transactions go one at a time, so the titlebar for a new size reaches the compositor 2-6 ms
/// after the size and the client's commit; without the wait the frame draws the client at the new size under a titlebar
/// for the old one.
const FRAME_PARTS_WAIT: std::time::Duration = std::time::Duration::from_millis(6);

/// How many frames in a row the plugin may miss [`FRAME_PARTS_WAIT`] before frames stop waiting for it: a plugin that
/// lays nothing out for a size costs at most this many waits in a row.
const FRAME_PARTS_MISSES: u8 = 2;

/// Once the plugin has missed [`FRAME_PARTS_MISSES`] waits in a row, one frame in this many of those that sent a size it
/// wrote waits for it again, and the others are drawn without waiting. std sends nothing after some sizes of a drag
/// (in a foot resize, often every other frame for a stretch), and two misses in a row used to end the waits for the
/// rest of the drag: its titlebar was then a size behind the content in about half the frames of a resize.
const FRAME_PARTS_SKIPS: u8 = 4;

/// The protocol object behind a managed window.
///
/// A Wayland window is its `xdg_toplevel`; an X11 window is the X11 surface the window
/// manager created for it, and its `wl_surface` exists only once Xwayland has associated
/// one. Keeping both in one enum is what lets the rest of this module treat "a managed
/// window" without knowing which protocol it came from.
///
/// The X11 surface is boxed because it is four times the size of a toplevel and the two
/// live in the same table: an unboxed enum would pay for the larger variant on every
/// Wayland window in the session.
pub(crate) enum Managed {
    /// An `xdg_toplevel`.
    Wayland(ToplevelSurface),
    /// An X11 window managed through Xwayland.
    X11(Box<X11Surface>),
}

impl Managed {
    /// The Wayland surface behind the window, when one exists yet.
    pub(crate) fn wl_surface(&self) -> Option<WlSurface> {
        match self {
            Self::Wayland(surface) => Some(surface.wl_surface().clone()),
            Self::X11(surface) => surface.wl_surface(),
        }
    }

    /// The toplevel, for a window that is a Wayland one.
    pub(crate) fn toplevel(&self) -> Option<&ToplevelSurface> {
        match self {
            Self::Wayland(surface) => Some(surface),
            Self::X11(_) => None,
        }
    }
}

/// A touch point the seat holds: the window it went down on and where it is now.
struct TouchPoint {
    surface: WlSurface,
    location: SmithayPoint<f64, Logical>,
}

/// One toplevel the server is managing.
pub(crate) struct WindowEntry {
    /// The protocol object the client owns.
    pub(crate) surface: Managed,
    /// Whether the client has committed a buffer, which is what "mapped" means for
    /// a toplevel.
    pub(crate) mapped: bool,
    /// The application id the client last sent.
    pub(crate) app_id: String,
    /// The title the client last sent.
    pub(crate) title: String,
    /// The toplevel icon name the client set, if any (`xdg-toplevel-icon-v1`).
    pub(crate) icon_name: Option<String>,
    /// How many icon buffers the client attached (`xdg-toplevel-icon-v1`).
    pub(crate) icon_buffer_count: usize,
    /// The toplevel tag the client set (`xdg-toplevel-tag-v1`), if any.
    pub(crate) tag: Option<String>,
    /// What the client asked with `xdg-decoration` or KDE's `server_decoration`, or `None` while it has no decoration
    /// object (it never bound either protocol, or the window is an X11 one).
    pub(crate) decoration_asked: Option<DecorationWanted>,
    /// Whether the ask came through an `xdg-decoration` object, whose answer is part of the toplevel's configure. A
    /// KDE object's answer is its own `mode` event and changes nothing in the toplevel's state.
    pub(crate) xdg_decoration: bool,
    /// The rectangle the window was drawn at when [`State::follow_popup_parents`] last looked, `None` before it first did.
    pub(crate) popup_parent: Option<Rect>,
    /// The configure the commit that mapped the toplevel acknowledged, by serial: one acknowledged later was sent to the mapped
    /// window. `None` before the toplevel first maps, and for an X11 window.
    pub(crate) mapped_ack: Option<Serial>,
    /// The states the client asked for (maximised, fullscreen, minimised) before the window had a node, while a plugin holds the
    /// tree: they are the plugin's to decide, so they wait for the node and reach the plugin as its requests once the node is
    /// announced ([`State::deliver_asks_before_node`]).
    pub(crate) asked_before_node: Vec<WindowRequest>,
}

impl WindowEntry {
    /// An entry for an X11 window the manager took in.
    ///
    /// An X11 window is mapped when the manager tells the server it is, so it starts
    /// mapped: the entry exists from that point on, and an unmap removes it.
    pub(crate) fn x11(surface: X11Surface) -> Self {
        Self {
            surface: Managed::X11(Box::new(surface)),
            mapped: true,
            app_id: String::new(),
            title: String::new(),
            icon_name: None,
            icon_buffer_count: 0,
            tag: None,
            decoration_asked: None,
            xdg_decoration: false,
            popup_parent: None,
            mapped_ack: None,
            asked_before_node: Vec::new(),
        }
    }
}

/// One output the server presents on.
pub(crate) struct OutputEntry {
    /// The backend's identity for the output.
    pub(crate) backend: OutputId,
    /// The mode being driven, as the backend reported it.
    pub(crate) mode: gnoblin_output::DisplayMode,
    /// The scale the output composes at, before supersampling: the one the layout derives its logical size from.
    pub(crate) scale: gnoblin_types::Scale,
    /// The supersample factor the output composes at. Clients are told `scale * supersample`.
    pub(crate) supersample: gnoblin_types::Scale,
    /// How the output is turned, as the backend reported it: the `wl_output` transform clients are told.
    pub(crate) orientation: gnoblin_types::Orientation,
    /// How the output is driven in HDR10, as the backend reported it, `None` for SDR: what
    /// `wp_color_management_output_v1` tells clients the output expects.
    pub(crate) hdr: Option<gnoblin_render_frame::colour::HdrLevels>,
    /// Why the backend refused the signal the output's configuration section asked for (HDR10 or SDR), `None` when the
    /// output is driven as its section asks: the `output` object's `hdr_refused`.
    pub(crate) hdr_refused: Option<String>,
    /// Whether this output carries the layout's primary logical monitor.
    pub(crate) primary: bool,
    /// The Smithay output, which owns the `wl_output` global.
    pub(crate) output: Output,
    /// The global the output created.
    global: GlobalId,
    /// The logical rectangle the layout assigned.
    pub(crate) rect: Rect,
}

/// The compositor state every protocol handler receives.
///
/// The fields are private: a handler asks for what it needs through the accessor
/// methods below, so a protocol module cannot reach into another one's table.
pub struct State {
    /// The handle every protocol handler needs to create objects and globals.
    pub(crate) display_handle: DisplayHandle,
    /// The Wayland display, taken out for the duration of a dispatch.
    ///
    /// `Display::dispatch_clients` needs `&mut Display` and `&mut State` at the
    /// same time, and the state is the type the display is generic over, so the
    /// two cannot be borrowed at once through `&mut self`. Taking the display out
    /// and putting it back is the safe way to hand both to the dispatcher; the
    /// alternative is an `unsafe` `get_mut` on an event source, which this
    /// workspace forbids.
    display: Option<Display<State>>,

    // The Smithay protocol state, one field per protocol module.
    /// The `wl_compositor` state, which every `wl_surface` is created through.
    pub(crate) compositor_state: CompositorState,
    /// The `xdg_wm_base` state, the plugin that every toplevel and popup is created from.
    pub(crate) xdg_shell_state: XdgShellState,
    /// The `wl_shm` state, which advertises the shared-memory formats clients can use.
    pub(crate) shm_state: ShmState,
    /// The seat protocol state, which owns the seat globals and its client list.
    pub(crate) seat_state: SeatState<State>,
    /// The wl_seat globals the owner created as seat nodes, by node id. Each is removed when its
    /// node leaves the scene.
    pub(crate) extra_seats: std::collections::BTreeMap<gnoblin_types::NodeId, Seat<State>>,
    /// The popup tree for `xdg_popup` surfaces, so they are stacked over their parents.
    pub(crate) popups: PopupManager,
    /// The popup grabs the seats hold, so a window that takes the keyboard from a grabbed popup can end the grab.
    pub(crate) popup_grabs: Vec<crate::popup::HeldGrab>,
    /// The windows whose surface trees are to be built again, and the surfaces that committed since they were.
    pub(crate) surface_trees: crate::surface_tree::SurfaceTrees,
    /// The popups the plugin placed, so one it stops placing is put back where the protocol says.
    pub(crate) surface_overrides: crate::surface_override::SurfaceOverrides,
    /// Whether a popup committed since the last frame, so its frame callbacks are answered at the end of this
    /// iteration even when no frame was drawn.
    pub(crate) callbacks_due: bool,
    /// Whether this iteration's frame callbacks were answered already, when the first frame was described
    /// ([`Host::frame`]), so the frame hook does not answer them again at its end. The answer the commit wait sends
    /// before it ([`State::await_configured_commits`]) does not count: what the wait takes after it is the frame's to
    /// answer.
    pub(crate) frame_answered: bool,
    /// Whether a backend will draw this turn's frame if it changes: set by the frame path before the frame begins, so
    /// the frame waits for the plugin's answer to a drag only when that answer can reach the screen in this frame.
    pub(crate) frame_due: bool,
    /// How often the outputs' clients may be answered, when no display clocks the outputs: the period of their refresh.
    /// [`None`] when a display or a parent compositor does ([`gnoblin_backend::Backend::frame_period`]).
    frame_period: Option<std::time::Duration>,
    /// How the plugin has answered the drag in progress, which decides whether a frame waits for its answer.
    drag_answer: DragAnswer,
    /// The windows sent a configure since the last drawn frame, the newest per window: that frame waits for them to
    /// commit it ([`State::await_configured_commits`]).
    pub(crate) configured: Vec<(WindowId, PendingConfigure)>,
    /// Per window, how many frames in a row its client missed [`COMMIT_WAIT`]; from [`COMMIT_MISSES`] on, it also counts
    /// the frames that did not wait for it, up to the one that tries again ([`COMMIT_SKIPS`]).
    commit_misses: HashMap<WindowId, u8>,
    /// How many frames in a row the plugin missed [`FRAME_PARTS_WAIT`]; from [`FRAME_PARTS_MISSES`] on, it also counts
    /// the frames that did not wait for it, up to the one that tries again ([`FRAME_PARTS_SKIPS`]).
    frame_parts_misses: u8,
    /// How the plugin paces each window's frame callbacks, and what the pacing remembers between frames.
    pub(crate) frame_pacer: CallbackPacer,
    /// Kept alive so the `wl_output` machinery stays registered. The `zxdg_output_manager_v1` global is not
    /// Smithay's: see `gnoblin-wayland-zxdg-output-v1`.
    #[allow(dead_code)]
    pub(crate) output_manager_state: OutputManagerState,
    /// The `zxdg_output_v1` objects clients hold.
    pub(crate) xdg_outputs: gnoblin_wayland_protocols::zxdg_output_v1::XdgOutputs,
    /// The surfaces that have a `wp_fractional_scale_v1` object, so an output's new scale can be sent to them. Weak, so
    /// a gone client's surfaces (and the icon buffers their state names) are not kept here.
    pub(crate) fractional_surfaces: Vec<smithay::reexports::wayland_server::Weak<WlSurface>>,
    /// Kept alive so the `zxdg_decoration_manager_v1` global stays registered, while the configuration offers it; the
    /// handler in [`crate::decoration`] answers its requests.
    #[allow(dead_code)]
    pub(crate) decoration_state: Option<XdgDecorationState>,
    /// Whether the plugin's decorations were available when the windows last heard what the compositor answers
    /// `xdg-decoration`. A change re-sends the answer to every window.
    pub(crate) decorations_seen: bool,
    /// The decoration objects that are alive and the managers that made them, so a toplevel destroyed before its
    /// decoration can be answered with the protocol's `orphaned` error: Smithay keeps the object where nothing else
    /// can read it.
    pub(crate) decoration_links: gnoblin_wayland_protocols::zxdg_decoration_v1::DecorationLinks,
    /// `org_kde_kwin_server_decoration_manager`: the global, its managers and the objects clients made
    /// ([`gnoblin_wayland_protocols::org_kde_kwin_server_decoration`]).
    pub(crate) kde_decorations: gnoblin_wayland_protocols::org_kde_kwin_server_decoration::KdeDecorations,
    /// `org_kde_kwin_appmenu_manager`: the global and the objects clients made ([`gnoblin_wayland_protocols::org_kde_kwin_appmenu`]).
    pub(crate) kde_appmenus: gnoblin_wayland_protocols::org_kde_kwin_appmenu::KdeAppmenus,
    /// `ext_workspace_manager_v1`: the global and the managers clients bound ([`gnoblin_wayland_protocols::ext_workspace_v1`]).
    pub(crate) workspace_protocol: gnoblin_wayland_protocols::ext_workspace_v1::Workspaces,
    /// Kept alive so the `ext_session_lock_manager_v1` global stays registered; the
    /// handler in [`crate::session_lock`] answers its requests.
    pub(crate) session_lock_state: SessionLockManagerState,
    /// Kept alive so `xwayland-shell-v1` stays registered. Only the Xwayland client can
    /// bind it, so the global is invisible to every other one; it is created only when a
    /// session is configured, and the handler below is only reachable with one.
    pub(crate) xwayland_shell_state: Option<XWaylandShellState>,
    /// Kept alive so `zwp_xwayland_keyboard_grab_manager_v1` stays registered. Privileged
    /// in the same way: Xwayland is its only client.
    #[allow(dead_code)]
    pub(crate) keyboard_grab_state: Option<XWaylandKeyboardGrabState>,
    /// The Xwayland session, when one is configured.
    pub(crate) x11: Option<crate::xwayland::Running>,
    /// The X11 window managers of attempts that ended while their connection still had events in flight, until the
    /// connection reports it closed. See [`crate::xwayland`] for why they outlive the attempt.
    pub(crate) retired_xwms: Vec<smithay::xwayland::xwm::X11Wm>,
    /// The layer shell, which places bars and docks against output edges and feeds
    /// their exclusive zones to the window manager as reserved insets.
    pub(crate) layer_shell_state: WlrLayerShellState,
    /// The standardised toplevel list, which a plugin reads through
    /// `gnoblin-wayland-ext-foreign-toplevel-list-v1`.
    pub(crate) foreign_toplevel_list_state: ForeignToplevelListState,
    /// The activation tokens, decided by `gnoblin-authority`.
    pub(crate) activation_state: XdgActivationState,
    /// The clipboard and the primary selection; both have sources kept beside them.
    pub(crate) data_device_state: DataDeviceState,
    /// The primary selection (middle-click paste) state.
    pub(crate) primary_selection_state: PrimarySelectionState,
    /// The privileged clipboard managers. They are created even when the
    /// configuration hides them, because a state that does not exist cannot be
    /// re-advertised on a reload; the global itself is removed instead.
    pub(crate) ext_data_control_state: ExtDataControlState,
    /// The `wlr-data-control` clipboard manager state.
    pub(crate) wlr_data_control_state: WlrDataControlState,
    /// Application sandboxes: a client that arrives through one is marked sandboxed
    /// and sees no privileged global.
    #[allow(dead_code)]
    pub(crate) security_context_state: SecurityContextState,

    // The seat and its keyboard features. One field per protocol, as above.
    /// Kept alive so `wp_cursor_shape_manager_v1` stays registered.
    #[allow(dead_code)]
    pub(crate) cursor_shape_state: CursorShapeManagerState,
    /// Kept alive so `zwp_relative_pointer_manager_v1` stays registered.
    #[allow(dead_code)]
    pub(crate) relative_pointer_state: RelativePointerManagerState,
    /// Kept alive so `zwp_pointer_constraints_v1` stays registered; the handler in
    /// `gnoblin-wayland-zwp-pointer-constraints-v1` decides which constraints are active.
    #[allow(dead_code)]
    pub(crate) pointer_constraints_state: PointerConstraintsState,
    /// Kept alive so `zwp_pointer_gestures_v1` stays registered.
    #[allow(dead_code)]
    pub(crate) pointer_gestures_state: PointerGesturesState,
    /// The tablets, their tools and pads, and the `zwp_tablet_manager_v2` global.
    pub(crate) tablets: gnoblin_wayland_protocols::zwp_tablet_v2::TabletTables<State>,
    /// The `wp_fractional_scale_manager_v1` global, kept so a session can stop offering it ([`State::withdraw_fractional_scale`]).
    fractional_scale_global: GlobalId,
    /// Kept alive so `zwp_idle_inhibit_manager_v1` stays registered; the handler in `src/glue/idle_inhibit.rs`
    /// records the inhibitors through `gnoblin-wayland-zwp-idle-inhibit-v1`.
    #[allow(dead_code)]
    pub(crate) idle_inhibit_state: IdleInhibitManagerState,
    /// Kept alive so `zwp_keyboard_shortcuts_inhibit_manager_v1` stays registered, and
    /// read by the handler that decides whether a request may activate.
    pub(crate) shortcuts_inhibit_state: KeyboardShortcutsInhibitState,
    /// Kept alive so `wp_presentation` stays registered.
    #[allow(dead_code)]
    pub(crate) presentation_state: PresentationState,
    /// Kept alive so `wp_content_type_manager_v1` stays registered.
    #[allow(dead_code)]
    pub(crate) content_type_state: ContentTypeState,
    /// Kept alive so `wp_single_pixel_buffer_manager_v1` stays registered.
    #[allow(dead_code)]
    pub(crate) single_pixel_buffer_state: SinglePixelBufferState,
    /// `zwp_linux_dmabuf_v1`: the global, once the backend reports a renderer that imports GPU
    /// buffers, and the buffers waiting for its answer. See `gnoblin-wayland-zwp-linux-dmabuf-v1`.
    pub(crate) dmabuf: gnoblin_wayland_protocols::zwp_linux_dmabuf_v1::DmabufServing,
    /// `wp_linux_drm_syncobj_manager_v1`: the global, once the backend can honour explicit sync, and the release points
    /// held until the GPU is done. See `gnoblin-wayland-wp-linux-drm-syncobj-v1`.
    pub(crate) syncobj: gnoblin_wayland_protocols::wp_linux_drm_syncobj_v1::SyncobjServing,
    /// The event loop's handle, for a hook that must wait on a file descriptor from inside a
    /// protocol handler (a dmabuf's fences). Set by [`crate::Server`] right after the state exists.
    pub(crate) loop_handle: Option<smithay::reexports::calloop::LoopHandle<'static, State>>,
    /// Kept alive so `wp_tearing_control_manager_v1` stays registered; the handler in
    /// `gnoblin-wayland-wp-tearing-control-v1` records the hints.
    #[allow(dead_code)]
    pub(crate) tearing_control_global: GlobalId,
    /// Kept alive so `wp_color_representation_manager_v1` stays registered; what each surface commits is read with its
    /// buffer (`glue/wp_color_representation_v1.rs`).
    #[allow(dead_code)]
    pub(crate) color_representation_global: GlobalId,
    /// Kept alive so `wp_color_manager_v1` stays registered; what each surface commits is read with its buffer, and
    /// output and feedback objects are answered from the outputs (`glue/wp_color_management_v1.rs`).
    #[allow(dead_code)]
    pub(crate) color_management_global: GlobalId,
    /// The `wp_color_manager_v1` objects told about output and preferred descriptions, refreshed when an output's HDR
    /// state changes.
    pub(crate) color_management: gnoblin_wayland_protocols::wp_color_management_v1::ColorManagement,
    /// Kept alive so `zxdg_exporter_v2` and `zxdg_importer_v2` stay registered; the protocol,
    /// including the handle table, is in `gnoblin-wayland-xdg-foreign`.
    #[allow(dead_code)]
    pub(crate) xdg_foreign_globals: (GlobalId, GlobalId),
    /// The handle table for `zxdg_exporter_v2` and `zxdg_importer_v2`; the protocol is in
    /// `gnoblin-wayland-xdg-foreign`.
    pub(crate) xdg_foreign: gnoblin_wayland_protocols::xdg_foreign::XdgForeign,
    /// Kept alive so `xdg_wm_dialog_v1` stays registered; the protocol is in `gnoblin-wayland-xdg-dialog-v1`.
    #[allow(dead_code)]
    pub(crate) xdg_dialog_global: GlobalId,
    /// Kept alive so `xdg_toplevel_icon_manager_v1` stays registered; the handler is in
    /// `gnoblin-wayland-xdg-toplevel-icon-v1`.
    #[allow(dead_code)]
    pub(crate) xdg_toplevel_icon_manager: XdgToplevelIconManager,
    /// Kept alive so `xdg_toplevel_tag_manager_v1` stays registered; the handler is in
    /// `gnoblin-wayland-xdg-toplevel-tag-v1`.
    #[allow(dead_code)]
    pub(crate) xdg_toplevel_tag_manager: XdgToplevelTagManager,
    /// Kept alive so `xdg_system_bell_v1` stays registered; the handler is in `src/glue/system_bell.rs`,
    /// which forwards to `gnoblin-wayland-xdg-system-bell-v1`.
    #[allow(dead_code)]
    pub(crate) xdg_system_bell_state: XdgSystemBellState,
    /// Kept alive so `wp_fifo_manager_v1` stays registered; its barriers are released by
    /// `gnoblin-wayland-wp-fifo-v1` on each frame tick.
    #[allow(dead_code)]
    pub(crate) fifo_manager_state: smithay::wayland::fifo::FifoManagerState,
    /// Kept alive so `wp_alpha_modifier_v1` stays registered; the factor each surface commits
    /// is read in [`State::sync_content`] and applied by the composer.
    #[allow(dead_code)]
    pub(crate) alpha_modifier_state: smithay::wayland::alpha_modifier::AlphaModifierState,
    /// Kept alive so `ext_idle_notifier_v1` stays registered; the handler in
    /// `gnoblin-wayland-ext-idle-notify-v1` answers its notifications.
    #[allow(dead_code)]
    pub(crate) idle_notify_global: GlobalId,
    /// Kept alive so `ext_background_effect_manager_v1` stays registered; the bind is
    /// gated by the access roster in `gnoblin-wayland-ext-background-effect-v1`.
    #[allow(dead_code)]
    pub(crate) background_effect_global: GlobalId,
    /// Per-output gamma and power control, applied through [`crate::output_control`].
    pub(crate) output_controls: OutputControlState,
    /// The `zwlr_output_management_v1` state, which answers client requests to read and
    /// change output configuration.
    pub(crate) output_manager: ZwlrOutputManagementV1State,
    /// Kept alive so `zwp_text_input_manager_v3` stays registered.
    #[allow(dead_code)]
    pub(crate) text_input_state: TextInputManagerState,
    /// Kept alive so `zwp_input_method_manager_v2` stays registered.
    #[allow(dead_code)]
    pub(crate) input_method_state: InputMethodManagerState,
    /// Kept alive so `zwp_virtual_keyboard_manager_v1` stays registered; the bind is gated by
    /// the access roster in `gnoblin-wayland-zwp-virtual-keyboard-v1`.
    #[allow(dead_code)]
    pub(crate) virtual_keyboard_global: GlobalId,
    /// The `zwlr_virtual_pointer_manager_v1` global and the pointers clients made
    /// ([`gnoblin_wayland_protocols::zwlr_virtual_pointer_v1`]).
    pub(crate) virtual_pointer: gnoblin_wayland_protocols::zwlr_virtual_pointer_v1::VirtualPointers,

    /// The seat the keyboard and pointer belong to, which is what the text-input and
    /// shortcut-inhibit handles hang off.
    pub(crate) seat: Seat<State>,
    /// Keyboard and pointer handles for the one seat this slice creates.
    pub(crate) keyboard: KeyboardHandle<State>,
    /// The pointer handle of the seat, the target of pointer focus and motion.
    pub(crate) pointer: PointerHandle<State>,
    /// The touch handle of the seat, the target of touch focus and touch points.
    pub(crate) touch: TouchHandle<State>,
    /// What each connection is allowed to be, shared with the globals' filters.
    pub(crate) access: Arc<Access>,
    /// The layer surfaces and what they reserve.
    pub(crate) layers: ZwlrLayerShellV1Layers,
    /// The published toplevel list.
    pub(crate) foreign_toplevels: ForeignToplevels,
    /// The activation tokens.
    pub(crate) activation: XdgActivationV1,
    /// The identity the object graph gives each workspace the desktop has named, by the desktop's id for it, so one desktop
    /// workspace keeps one `workspace` object across snapshots. They count up after [`WORKSPACE_ID_FLOOR`] and are never given
    /// to another workspace: one the desktop drops gets its number back should it return.
    workspace_ids: BTreeMap<String, WorkspaceId>,
    /// The workspaces the last snapshot published, so a frame whose transactions changed what they are (the desktop's seat
    /// lists) publishes again.
    published_workspaces: Vec<crate::observation::ObservedWorkspace>,
    /// How many times a client rang the bell. The count is published so a reader can
    /// see that it happened; the visual bell is `gnoblin-a11y`'s and the audible one
    /// is the plugin's.
    bells: u64,
    /// The window menu requests made recently, oldest first. Bounded by
    /// `MENU_REQUESTS_KEPT`; the sequence number is what a reader publishes by.
    menu_requests: VecDeque<MenuRequest>,
    /// The last sequence number handed to a menu request.
    menu_seq: u64,
    /// The name the seat was created with, reported in each menu request.
    pub(crate) seat_name: String,
    /// The current clipboard and primary selections.
    pub(crate) selections: WlDataDeviceManagerSelections,
    /// Which side owns each selection while the X11 bridge is running.
    pub(crate) selection_owners: crate::selection_bridge::SelectionOwners,
    /// What the loop has to tell or ask the backend about the selections after a turn.
    pub(crate) backend_selection: Vec<crate::glue::BackendSelection>,
    /// Sandbox listeners waiting for the event loop to watch them.
    ///
    /// `wp_security_context_v1` hands the compositor a listening socket during a
    /// dispatch, and only the loop can watch one, so the source is queued here and
    /// taken by [`crate::Server`] on the same turn.
    pub(crate) pending_contexts: Vec<gnoblin_wayland_protocols::wp_security_context_v1::PendingContext>,
    /// The session's turn counter: the only clock the protocol side reads, so a token's
    /// lifetime is measured in the work the session did rather than in seconds.
    pub(crate) turn: Tick,

    /// The seat's keyboard features: sources, layout memory and delivery order.
    pub(crate) keyboard_tables: KeyboardTables,
    /// The pointer constraints a client holds.
    pub(crate) constraint_tables: ZwpPointerConstraintsV1Tables<State>,
    /// The idle notifications and inhibitors.
    pub(crate) idle_tables: ExtIdleNotifyV1Tables,
    /// The presentation feedback bookkeeping.
    pub(crate) presentation_tables: WpPresentationTimeTables,
    /// The feedback of the frames each output has queued for a page flip, oldest first, each answered when the backend
    /// says it was shown (`Host::presented`), on a backend that reports presentation.
    pub(crate) flips_pending:
        std::collections::HashMap<OutputId, std::collections::VecDeque<crate::presentation::PendingPresentation>>,
    /// The shortcut inhibitors the compositor granted, so it can revoke them.
    pub(crate) shortcuts_held: Vec<KeyboardShortcutsInhibitor>,
    /// The input method popups, so a renderer can draw one.
    pub(crate) input_method_popups: Vec<PopupSurface>,
    /// The text inputs the focused client has already been told about.
    ///
    /// `enter` is sent when the keyboard focus moves, and Smithay only sends it when a
    /// text input is *created* if an input method already exists. A text input that
    /// arrives afterwards therefore has to be found by the compositor, and this is what
    /// keeps that search from sending `enter` twice for one object.
    pub(crate) announced_text_inputs: HashSet<ObjectId>,
    /// What text inputs asked while no input method was bound, kept for the one that binds.
    ///
    /// Smithay discards a text input's requests when there is no input method, and an input method that starts after an
    /// application enabled its text field would otherwise never hear of it.
    pub(crate) held_text_inputs: HashMap<ObjectId, gnoblin_wayland_protocols::zwp_text_input_v3::HeldTextInput>,
    /// What each text input asked as of its commits, with or without an input method: whether it is enabled and where its caret
    /// is. The seat's `text_input` and `caret` properties are read from it (`text_caret.rs`).
    pub(crate) text_fields: HashMap<ObjectId, gnoblin_wayland_protocols::zwp_text_input_v3::TextField>,
    /// The last cursor image a client set, or the shape a drag a client asked for shows (`request_drag.rs`).
    pub(crate) cursor_image: CursorImageStatus,
    /// The shape a drag a client asked for shows while it holds the pointer; no client sets the cursor until it ends.
    pub(crate) request_drag_cursor: Option<CursorIcon>,
    /// The surface `cursor_image` names, if it names one, with its picture (`cursor_surface.rs`).
    pub(crate) surface_cursor: Option<crate::cursor_surface::SurfaceCursor>,
    /// The client drag and drop under way, if any (`glue/wl_data_device_manager.rs`).
    pub(crate) client_drag: crate::glue::ClientDrag,
    /// The icon the client drag under way draws at the drag point, if it gave one (`drag_icon.rs`).
    pub(crate) drag_icon: Option<crate::drag_icon::DragIcon>,
    /// Set when a client changes the pointer image; the composer is told at the next frame.
    pub(crate) cursor_shape_changed: bool,
    /// The logical cursor size in pixels, from the configuration.
    pub(crate) cursor_size: u16,
    /// The cursor chain that resolves a named shape to the image drawn for it.
    pub(crate) cursor_chain: gnoblin_cursor::CursorChain,
    /// The tearing hints clients set, keyed by surface.
    pub(crate) tearing: Vec<(WlSurface, WpTearingControlV1Hint)>,
    /// The session clock, in milliseconds, which idle and the router read.
    pub(crate) clock: Tick,
    /// The configured touchpad bindings and the gesture in flight.
    pub(crate) touchpad_gestures: crate::touchpad::TouchpadGestures,
    /// The input activity the idle state is derived from.
    pub(crate) activity: Activity,
    /// The liveness pings and the clients that have missed them.
    pub(crate) liveness: crate::liveness::Liveness,
    /// The process every window reports to a kill instead of its client's connection: a test names its victim here
    /// (`Config::window_process_override`). `None` in a real session.
    pub(crate) window_process_override: Option<crate::WindowProcess>,

    /// The window-manager provider: the record of windows and outputs, and the decisions applied while no plugin
    /// holds the tree. `NullWm` when the session was started with no provider.
    ///
    /// Crate-visible because every protocol module turns a request into a call on it; while a plugin holds
    /// the tree the record is kept current and its decisions are not applied.
    pub(crate) wm: Box<dyn WindowManager>,
    /// The window that holds focus: the keyboard's, or, while a layer surface or the lock holds the
    /// keyboard, the one it returns to.
    pub(crate) focus: Option<WindowId>,
    /// The window that held the keyboard when the plugin took it onto one of its own nodes: where the keyboard goes back to when
    /// that node is destroyed, as it is when the plugin that made it stops.
    pub(crate) focus_before_plugin: Option<WindowId>,
    /// The protocol objects of the managed windows, keyed by policy identity.
    pub(crate) windows: BTreeMap<WindowId, WindowEntry>,
    /// The outputs, in connection order.
    pub(crate) outputs: Vec<OutputEntry>,
    /// What the session remembers about outputs between layouts: profiles, mirrors and outputs that are off.
    pub(crate) output_policy: crate::output_policy::OutputPolicy,
    /// The next window identity to hand out.
    next_window: u32,
    /// The clients an embedder adopted through [`State::adopt_client`], by the tag it was handed.
    adopted: HashMap<u64, Client>,
    /// The last pointer position the backend reported, in global logical
    /// coordinates.
    pub(crate) pointer_position: SmithayPoint<f64, Logical>,
    /// Where the surface the pointer is over has its origin, as the pointer last learned it, so a surface that moves
    /// under a pointer that has not is noticed.
    pub(crate) pointer_origin: Option<SmithayPoint<f64, Logical>>,
    /// Whether a device has put the pointer anywhere yet. Until it has, the pointer is at the layout's corner by
    /// default and no surface is under it in any sense a client should hear of.
    pointer_placed: bool,
    /// The plugin node the pointer ray is over, when the plugin's tree picks one. Its edges are
    /// sent to the plugin; no client holds the pointer while it is set.
    plugin_hover: Option<NodeId>,
    /// The plugin node a button press landed on and the button that did, until that button is released. While it is
    /// set the node is sent the pointer's motion and the release wherever the pointer goes, and no client hears the
    /// pointer.
    plugin_grab: Option<(NodeId, u32)>,
    /// The seat input the plugin holds: its grab, its button claims and the presses each took.
    pub(crate) input_tables: crate::seat_grab::SeatInputTables,
    /// The cursor the plugin chose over the client's, and the image it decoded to.
    pub(crate) plugin_cursor: crate::plugin_cursor::PluginCursorState,
    /// What the compositor did with the plugin's `powered` and `black_out` screen switches.
    pub(crate) screen_switches: crate::screen_switches::ScreenSwitchState,
    /// The timing of each output's presented frames (`frame_timing.rs`).
    pub(crate) frame_timing: crate::frame_timing::FrameTimings,
    /// What draws each output, as its screen node holds it (`renderer_identity.rs`).
    pub(crate) renderers: crate::renderer_identity::PublishedRenderers,
    /// The touch points the seat holds, by device slot: the window each went down on and
    /// where it is now.
    touch_points: HashMap<u32, TouchPoint>,

    /// The plugins' synchronous hooks and protocols (`crate::plugin_hooks`): the one place plugin code runs on this thread.
    pub(crate) plugin_hooks: crate::PluginHooks,
    /// The globals of the protocols plugins serve that are advertised now, by the registration that serves each.
    pub(crate) plugin_globals: HashMap<u64, wayland_backend::server::GlobalId>,
    /// Whether the event being routed came out of the input filters already, so the routing of it does not filter it again.
    pub(crate) input_filtered: bool,
    /// The outputs whose frame hooks asked for the next frame, due when the frame being drawn is done (`crate::plugin_frames`).
    pub(crate) plugin_frame_redraws: HashSet<OutputId>,
    /// The tree node of the main seat, which the composer made when the state was built: what a plugin's protocol names a
    /// `wl_seat` by (`crate::plugin_protocols`).
    pub(crate) seat_node: Option<NodeId>,

    /// The scene the frame path composes from: window nodes, stacking and damage.
    pub(crate) composer: Composer,
    /// The tree's queue, schema and publish hook. Its transactions apply at the start of each frame.
    pub(crate) tree: TreeFrame,
    /// The modal overlay, if one is set; it takes input from the clients while it stands.
    pub(crate) modal: Option<Modal>,
    /// The modal events queued since the last take, in the order they arrived.
    pub(crate) modal_events: Vec<ModalEvent>,
    /// The output whose frame the host described last, and its damage, so the frame
    /// hook can record what was drawn.
    pub(crate) last_frame: Option<(OutputId, Vec<Rect>)>,
    /// The timer that wakes the loop for a switched-off shader pass: see [`crate::shader_wake`].
    pub(crate) shader_wake: crate::shader_wake::ShaderWake,
    /// The timer that wakes the loop when a closed window the plugin keeps runs out of time: see [`crate::linger`].
    pub(crate) linger_wake: crate::linger::LingerWake,
    /// The configures of windows held for their placement, sent as one when the hold ends: see [`crate::placement_hold`].
    pub(crate) held_configures: crate::placement_hold::HeldConfigures,
    /// The sizes of windows that wait for the pictures of their frames: see [`crate::size_hold`].
    pub(crate) size_holds: crate::size_hold::SizeHolds,
    /// The corners and edges the plugin claimed, and the timer that ends a dwell: see [`crate::hot_region`].
    pub(crate) hot_regions: crate::hot_region::HotRegions,
    /// The touchscreen gestures the plugin claimed and the touch stream being recognised: see [`crate::touch_gesture`].
    pub(crate) touch_gestures: crate::touch_gesture::TouchGestures,
    /// Where the plugin's `Seat.send_*` calls go (the composition root's EIS endpoint); [`None`] refuses them.
    pub(crate) seat_injector: Option<crate::seat_inject::SeatInjector>,
    /// The plugin's read-only copies of the seat's input: see [`crate::seat_observe`].
    pub(crate) seat_observers: crate::seat_observe::SeatObservers,
    /// What a renderer's worker thread calls to wake the event loop when it asks for another frame
    /// ([`gnoblin_render_frame::redraw::RedrawSignal`]). The session sets it once; every turn installs it on each output's target.
    pub(crate) redraw_waker: Option<gnoblin_render_frame::redraw::Waker>,

    /// The session lock and protection-cover policy. Every request, output change
    /// and committed lock surface is an event for it, and the effects it returns are
    /// what the protocol side in [`crate::session_lock`] performs.
    pub(crate) lock: Lock,
    /// The embargo the lock last announced. It is what the capture and selection
    /// queries answer, so a consumer reads what the lock decided rather than a second
    /// opinion about it.
    pub(crate) lock_embargo: Embargo,
    /// The protocol bookkeeping the lock needs: held confirmations, lock surfaces, the
    /// cover generation and the presentation barrier.
    pub(crate) lock_tables: ExtSessionLockV1Tables,
    /// The lock's password checks: the `authenticate` calls the plugin makes are run here,
    /// off the loop, and settle the session's unlock (see [`crate::lock_auth`]).
    pub(crate) lock_auth: crate::lock_auth::LockAuth,

    /// The capture sessions, the pixels a capture copies from and the capture globals.
    /// It is one value so the compositor's own fields stay a short list, and so the whole
    /// of the capture state reads in one place (`protocols::capture_shared`).
    pub(crate) capture: CaptureTables,

    /// When the per-output memory numbers were last published (`gpu_memory.rs`).
    pub(crate) gpu_memory: crate::gpu_memory::Publisher,
    /// A digest of the numbers last published, to tell whether the ones a quiet turn reads differ and wait for the next
    /// publication.
    pub(crate) gpu_memory_digest: u64,
    /// When each output's frame figures (`frame_*`) are next published: see [`crate::frame_stats`].
    pub(crate) frame_stats: crate::gpu_memory::Publisher,
    /// The main seat's pointer and keyboard and the session's counts, as last read: see [`crate::seat_figures`].
    pub(crate) seat_figures: crate::seat_figures::SeatFigures,
    /// How often each window's client commits: see [`crate::window_rates`].
    pub(crate) commit_rates: crate::window_rates::CommitRates,

    /// What each client holds and the bounds on it (`gpu_memory/ledger.rs`). Shared, so the request screen reads it
    /// through `&State` and an embedder reads it from outside the loop.
    pub(crate) gpu_ledger: Arc<crate::gpu_memory::Ledger>,

    /// The snapshot tests read.
    observation: Arc<Mutex<SessionSnapshot>>,
    /// A reader outside the loop that is told when the snapshot changed. It is the
    /// compositor's own seam: the object graph it publishes is fed from the same
    /// snapshot every other reader sees, so no second description of the window
    /// state can drift from this one.
    observer: Option<Arc<dyn Observer>>,
}

impl State {
    /// Builds the state, its globals and its outputs.
    ///
    /// # Errors
    ///
    /// [`StartupError::Keyboard`] when xkbcommon cannot build a keymap — a machine
    /// with no XKB data cannot run a seat with a keyboard.
    // Seven arguments, because a session is assembled from seven independent answers:
    // the display, its outputs, the seat, the workspaces, Xwayland,
    // the observer and the protocol configuration. A struct would only move the list.
    /// Builds the state for one session and creates every protocol global it advertises,
    /// after which the session's seat, outputs and window manager are wired to it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        display: Display<State>,
        backend_outputs: &[gnoblin_backend::Output],
        seat_name: &str,
        xwayland: Option<crate::xwayland::XwaylandSession>,
        observer: Option<Arc<dyn Observer>>,
        tree: TreeHooks,
        protocols: &Protocols,
        cursor: crate::server::CursorSettings,
        extensions: &[Arc<dyn Extension>],
        lock_auth: crate::lock_auth::LockAuth,
        wm: Box<dyn WindowManager>,
    ) -> Result<Self, StartupError> {
        let display_handle = display.handle();
        // Every privileged global takes its per-client filter from this one roster, so
        // a protocol cannot forget the policy: the registrar is the only way a protocol crate gets
        // one, and the roster is the only answer it gives.
        let access = Arc::new(Access::new());
        let registrar = gnoblin_wayland_api::Registrar::new(&display_handle, &access);
        let output_manager = ZwlrOutputManagementV1State::new(display_handle.clone());

        let compositor_state = gnoblin_wayland_protocols::wl_compositor::register::<Self>(&registrar);
        let xdg_shell_state = gnoblin_wayland_protocols::xdg_shell::register::<Self>(&registrar);
        let shm_state = gnoblin_wayland_protocols::wl_shm::register::<Self>(&registrar);
        let output_manager_state = OutputManagerState::new();
        gnoblin_wayland_protocols::zxdg_output_v1::register::<Self>(&registrar);
        gnoblin_wayland_protocols::wp_viewporter::register::<Self>(&registrar);
        // `protocols.xdg-decoration = false` keeps the global out of the registry, so a client sees a compositor that has
        // no `xdg-decoration` and draws its own frame.
        let decoration_offered = protocols.toggles.get(&Protocol::XdgDecoration).copied().unwrap_or(true);
        let decoration_state =
            decoration_offered.then(|| gnoblin_wayland_protocols::zxdg_decoration_v1::register::<Self>(&registrar));
        // `protocols.kde-server-decoration = false` does the same for KDE's older protocol.
        let kde_offered = protocols
            .toggles
            .get(&Protocol::KdeServerDecoration)
            .copied()
            .unwrap_or(true);
        let kde_decorations =
            gnoblin_wayland_protocols::org_kde_kwin_server_decoration::register::<Self>(&registrar, kde_offered);
        let kde_appmenus = gnoblin_wayland_protocols::org_kde_kwin_appmenu::register::<Self>(&registrar);
        // The lock global is advertised to every client: the standard protocol makes
        // the socket the admission boundary, and `docs/guides/lock-screen.md` states that
        // the first request owns the lock.
        let session_lock_state = gnoblin_wayland_protocols::ext_session_lock_v1::register::<Self>(&registrar);
        // The two Xwayland-only globals exist only with a session: `xwayland-shell-v1`
        // and the keyboard grab manager are bound by Xwayland alone. The data device is
        // not one of them: it is the clipboard, which every session serves, and
        // Smithay's X11 window manager reaches it through the same state.
        let (xwayland_shell_state, keyboard_grab_state) = match &xwayland {
            Some(_) => (
                Some(XWaylandShellState::new::<Self>(&display_handle)),
                Some(XWaylandKeyboardGrabState::new::<Self>(&display_handle)),
            ),
            None => (None, None),
        };

        let layer_shell_state = gnoblin_wayland_protocols::zwlr_layer_shell_v1::register::<Self>(&registrar);
        let foreign_toplevel_list_state =
            gnoblin_wayland_protocols::ext_foreign_toplevel_list_v1::register::<Self>(&registrar);
        let activation_state = gnoblin_wayland_protocols::xdg_activation_v1::register::<Self>(&registrar);
        let data_device_state = gnoblin_wayland_protocols::wl_data_device_manager::register::<Self>(&registrar);
        let primary_selection_state = gnoblin_wayland_protocols::zwp_primary_selection_v1::register::<Self>(&registrar);
        let ext_data_control_state =
            gnoblin_wayland_protocols::ext_data_control_v1::register::<Self>(&registrar, &primary_selection_state);
        let wlr_data_control_state =
            gnoblin_wayland_protocols::zwlr_data_control_v1::register::<Self>(&registrar, &primary_selection_state);
        let security_context_state = gnoblin_wayland_protocols::wp_security_context_v1::register::<Self>(&registrar);

        let foreign_toplevel_global =
            gnoblin_wayland_protocols::zwlr_foreign_toplevel_management_v1::register::<Self>(&registrar);
        let background_effect_global =
            gnoblin_wayland_protocols::ext_background_effect_v1::register::<Self>(&registrar);
        // Created when the configuration advertises them; whether the host can honour
        // them is checked at start-up, before any client connects.
        let gamma_global = Global::GammaControl
            .is_advertised(protocols)
            .then(|| gnoblin_wayland_protocols::zwlr_gamma_control_v1::register::<Self>(&registrar));
        let power_global = Global::OutputPower
            .is_advertised(protocols)
            .then(|| gnoblin_wayland_protocols::zwlr_output_power_management_v1::register::<Self>(&registrar));
        if Global::OutputManagement.is_advertised(protocols) {
            gnoblin_wayland_protocols::zwlr_output_management_v1::register::<Self>(&registrar);
        }

        // A global the configuration turned off is removed rather than skipped, so
        // every protocol state exists for its handler and no client sees it.
        let capture = CaptureTables::new(&registrar);
        remove_disabled_globals(
            &display_handle,
            protocols,
            &[
                (Global::LayerShell, layer_shell_state.shell_global()),
                (Global::Screencopy, capture.screencopy_global()),
                (Global::ImageCopyCapture, capture.image_copy_global()),
                (Global::ForeignToplevelList, foreign_toplevel_list_state.global()),
                (Global::ForeignToplevelList, foreign_toplevel_list_state.global()),
                (Global::ForeignToplevelManagement, foreign_toplevel_global),
                (Global::DataControl, ext_data_control_state.global()),
                (Global::WlrDataControl, wlr_data_control_state.global()),
                (Global::BackgroundEffect, background_effect_global.clone()),
            ],
        );

        // The seat's protocols. Each global is created here and answered by its own
        // module; the argument this list carries is the access policy for the globals
        // that can act on the whole session.
        let fractional_scale_global = gnoblin_wayland_protocols::wp_fractional_scale_v1::register::<Self>(&registrar);
        let cursor_shape_state = gnoblin_wayland_protocols::wp_cursor_shape_v1::register::<Self>(&registrar);
        let relative_pointer_state = gnoblin_wayland_protocols::zwp_relative_pointer_v1::register::<Self>(&registrar);
        let pointer_constraints_state =
            gnoblin_wayland_protocols::zwp_pointer_constraints_v1::register::<Self>(&registrar);
        let pointer_gestures_state = gnoblin_wayland_protocols::zwp_pointer_gestures_v1::register::<Self>(&registrar);
        let tablets = gnoblin_wayland_protocols::zwp_tablet_v2::register::<Self>(&registrar);
        let idle_inhibit_state = gnoblin_wayland_protocols::zwp_idle_inhibit_v1::register::<Self>(&registrar);
        let shortcuts_inhibit_state =
            gnoblin_wayland_protocols::zwp_keyboard_shortcuts_inhibit_v1::register::<Self>(&registrar);
        let presentation_state = gnoblin_wayland_protocols::wp_presentation_time::register::<Self>(&registrar);
        let content_type_state = gnoblin_wayland_protocols::wp_content_type_v1::register::<Self>(&registrar);
        let single_pixel_buffer_state =
            gnoblin_wayland_protocols::wp_single_pixel_buffer_v1::register::<Self>(&registrar);
        let tearing_control_global = gnoblin_wayland_protocols::wp_tearing_control_v1::register::<Self>(&registrar);
        let color_representation_global =
            gnoblin_wayland_protocols::wp_color_representation_v1::register::<Self>(&registrar);
        let color_management_global = gnoblin_wayland_protocols::wp_color_management_v1::register::<Self>(&registrar);
        let idle_notify_global = gnoblin_wayland_protocols::ext_idle_notify_v1::register::<Self>(&registrar);
        let xdg_foreign_globals = gnoblin_wayland_protocols::xdg_foreign::register::<Self>(&registrar);
        let xdg_dialog_global = gnoblin_wayland_protocols::xdg_dialog_v1::register::<Self>(&registrar);
        let xdg_toplevel_icon_manager = gnoblin_wayland_protocols::xdg_toplevel_icon_v1::register::<Self>(&registrar);
        let xdg_toplevel_tag_manager = gnoblin_wayland_protocols::xdg_toplevel_tag_v1::register::<Self>(&registrar);
        let xdg_system_bell_state = gnoblin_wayland_protocols::xdg_system_bell_v1::register::<Self>(&registrar);
        let fifo_manager_state = gnoblin_wayland_protocols::wp_fifo_v1::register::<Self>(&registrar);
        let alpha_modifier_state = gnoblin_wayland_protocols::wp_alpha_modifier_v1::register::<Self>(&registrar);
        let text_input_state = gnoblin_wayland_protocols::zwp_text_input_v3::register::<Self>(&registrar);
        let input_method_state = gnoblin_wayland_protocols::zwp_input_method_v2::register::<Self>(&registrar);
        let virtual_keyboard_global = gnoblin_wayland_protocols::zwp_virtual_keyboard_v1::register::<Self>(&registrar);
        let virtual_pointer = gnoblin_wayland_protocols::zwlr_virtual_pointer_v1::register::<Self>(&registrar);
        let workspace_protocol = gnoblin_wayland_protocols::ext_workspace_v1::register::<Self>(&registrar);

        let mut seat_state = SeatState::new();
        let mut seat: Seat<Self> = seat_state.new_wl_seat(&display_handle, seat_name);
        let keyboard = seat
            .add_keyboard(Default::default(), KEY_REPEAT_DELAY, KEY_REPEAT_INTERVAL)
            .map_err(StartupError::Keyboard)?;
        let pointer = seat.add_pointer();
        let touch = seat.add_touch();

        let mut state = Self {
            display_handle,
            display: Some(display),
            compositor_state,
            xdg_shell_state,
            shm_state,
            seat_state,
            extra_seats: std::collections::BTreeMap::new(),
            popups: PopupManager::default(),
            popup_grabs: Vec::new(),
            surface_trees: crate::surface_tree::SurfaceTrees::default(),
            surface_overrides: crate::surface_override::SurfaceOverrides::default(),
            callbacks_due: false,
            frame_answered: false,
            frame_due: true,
            frame_period: None,
            drag_answer: DragAnswer::Prompt,
            configured: Vec::new(),
            commit_misses: HashMap::new(),
            frame_parts_misses: 0,
            frame_pacer: CallbackPacer::default(),
            output_manager_state,
            xdg_outputs: gnoblin_wayland_protocols::zxdg_output_v1::XdgOutputs::default(),
            fractional_surfaces: Vec::new(),
            decoration_state,
            decorations_seen: false,
            decoration_links: gnoblin_wayland_protocols::zxdg_decoration_v1::DecorationLinks::default(),
            kde_decorations,
            kde_appmenus,
            workspace_protocol,
            session_lock_state,
            xwayland_shell_state,
            keyboard_grab_state,
            x11: None,
            retired_xwms: Vec::new(),
            layer_shell_state,
            foreign_toplevel_list_state,
            activation_state,
            data_device_state,
            primary_selection_state,
            ext_data_control_state,
            wlr_data_control_state,
            cursor_shape_state,
            relative_pointer_state,
            pointer_constraints_state,
            pointer_gestures_state,
            tablets,
            fractional_scale_global,
            idle_inhibit_state,
            shortcuts_inhibit_state,
            presentation_state,
            content_type_state,
            single_pixel_buffer_state,
            dmabuf: gnoblin_wayland_protocols::zwp_linux_dmabuf_v1::DmabufServing::new(),
            syncobj: gnoblin_wayland_protocols::wp_linux_drm_syncobj_v1::SyncobjServing::new(),
            loop_handle: None,
            tearing_control_global,
            color_representation_global,
            color_management_global,
            color_management: Default::default(),
            idle_notify_global,
            background_effect_global,
            xdg_foreign_globals,
            xdg_foreign: Default::default(),
            xdg_dialog_global,
            xdg_toplevel_icon_manager,
            xdg_toplevel_tag_manager,
            xdg_system_bell_state,
            fifo_manager_state,
            alpha_modifier_state,
            output_controls: OutputControlState::new(gamma_global, power_global),
            output_manager,
            text_input_state,
            input_method_state,
            virtual_keyboard_global,
            virtual_pointer,
            security_context_state,
            keyboard,
            pointer,
            touch,
            seat,
            access,
            layers: ZwlrLayerShellV1Layers::default(),
            foreign_toplevels: ForeignToplevels::default(),
            activation: XdgActivationV1::default(),
            workspace_ids: BTreeMap::new(),
            published_workspaces: Vec::new(),
            bells: 0,
            menu_requests: VecDeque::new(),
            menu_seq: 0,
            seat_name: seat_name.to_owned(),
            selections: WlDataDeviceManagerSelections::default(),
            selection_owners: crate::selection_bridge::SelectionOwners::default(),
            backend_selection: Vec::new(),
            pending_contexts: Vec::new(),
            turn: Tick::ZERO,
            keyboard_tables: KeyboardTables::default(),
            constraint_tables: ZwpPointerConstraintsV1Tables::default(),
            idle_tables: ExtIdleNotifyV1Tables::default(),
            presentation_tables: WpPresentationTimeTables::default(),
            flips_pending: std::collections::HashMap::new(),
            shortcuts_held: Vec::new(),
            input_method_popups: Vec::new(),
            announced_text_inputs: HashSet::new(),
            held_text_inputs: HashMap::new(),
            text_fields: HashMap::new(),
            cursor_image: CursorImageStatus::default_named(),
            request_drag_cursor: None,
            surface_cursor: None,
            client_drag: crate::glue::ClientDrag::Idle,
            drag_icon: None,
            cursor_shape_changed: false,
            cursor_chain: crate::cursor::cursor_chain(&cursor),
            cursor_size: cursor.size,
            tearing: Vec::new(),
            clock: Tick::ZERO,
            touchpad_gestures: crate::touchpad::TouchpadGestures::default(),
            activity: Activity::new(),
            liveness: crate::liveness::Liveness::new(std::time::Duration::from_secs(5)),
            window_process_override: None,
            wm,
            focus: None,
            focus_before_plugin: None,
            windows: BTreeMap::new(),
            outputs: Vec::new(),
            output_policy: crate::output_policy::OutputPolicy::default(),
            next_window: 1,
            adopted: HashMap::new(),
            pointer_position: SmithayPoint::from((0.0, 0.0)),
            pointer_origin: None,
            pointer_placed: false,
            plugin_hover: None,
            plugin_grab: None,
            input_tables: crate::seat_grab::SeatInputTables::default(),
            plugin_cursor: crate::plugin_cursor::PluginCursorState::default(),
            screen_switches: crate::screen_switches::ScreenSwitchState::default(),
            frame_timing: BTreeMap::new(),
            renderers: HashMap::new(),
            touch_points: HashMap::new(),
            plugin_hooks: crate::PluginHooks::new(),
            plugin_globals: HashMap::new(),
            input_filtered: false,
            plugin_frame_redraws: HashSet::new(),
            seat_node: None,
            composer: Composer::with_tree(tree.classes.clone()),
            tree: TreeFrame::with_hooks(tree),
            modal: None,
            modal_events: Vec::new(),
            last_frame: None,
            redraw_waker: None,
            shader_wake: crate::shader_wake::ShaderWake::default(),
            linger_wake: crate::linger::LingerWake::default(),
            held_configures: crate::placement_hold::HeldConfigures::default(),
            size_holds: crate::size_hold::SizeHolds::default(),
            hot_regions: crate::hot_region::HotRegions::default(),
            touch_gestures: crate::touch_gesture::TouchGestures::default(),
            seat_injector: None,
            seat_observers: crate::seat_observe::SeatObservers::default(),
            lock: Lock::new(),
            lock_embargo: Embargo::RELEASED,
            lock_tables: ExtSessionLockV1Tables::default(),
            lock_auth,
            capture,
            gpu_memory: crate::gpu_memory::Publisher::new(crate::gpu_memory::DEFAULT_PERIOD),
            gpu_memory_digest: 0,
            frame_stats: crate::gpu_memory::Publisher::new(crate::frame_stats::DEFAULT_PERIOD),
            seat_figures: crate::seat_figures::SeatFigures::default(),
            commit_rates: crate::window_rates::CommitRates::default(),
            gpu_ledger: Arc::new(crate::gpu_memory::Ledger::new(
                crate::gpu_memory::MemoryLimits::default(),
            )),
            observation: Arc::new(Mutex::new(SessionSnapshot::default())),
            observer,
        };

        // The main seat is the compositor's own seat in the scene, named as the wl_seat is.
        state.seat_node = state.composer.add_main_seat(seat_name);
        state.publish_seat_motion();
        // The session lock's node: a plugin that attaches while the session is locked reads its
        // state in the snapshot.
        state.composer.add_lock_node();
        // Every extension registers before the loop runs, so no client can observe a
        // session with half its globals.
        crate::extension::Extensions::default()
            .register(extensions, &state.display_handle)
            .map_err(StartupError::Extension)?;
        state.sync_outputs(backend_outputs);
        if let Some(session) = xwayland {
            state.start_xwayland(session);
        }
        state.publish();
        Ok(state)
    }

    /// The snapshot of the window state the tests and a diagnostics reader copy.
    #[must_use]
    pub fn observation(&self) -> Arc<Mutex<SessionSnapshot>> {
        Arc::clone(&self.observation)
    }

    /// The access roster, so a caller can build a connection's data from it.
    #[must_use]
    pub(crate) fn access(&self) -> Arc<Access> {
        Arc::clone(&self.access)
    }

    /// Applies one window-control request from the IPC. The answer is `Err(Gone)` for a closed
    /// window, so a script learns it asked too late rather than seeing a silent success, and
    /// `Err` with the reason when the change is refused. Close goes to the toplevel when the
    /// window has one and to the X11 policy otherwise; the three state changes are window
    /// requests, which the plugin answers while it holds the tree. Move, resize and output are
    /// the record's while no plugin host holds the tree, and refused while one does: a plugin places
    /// its own windows.
    pub(crate) fn window_control(&mut self, window: WindowId, change: WindowChange) -> Result<(), WindowChangeRefusal> {
        let Some(managed) = self.wm.window(window) else {
            return Err(WindowChangeRefusal::Gone);
        };
        let current = self.geometry_of(window).unwrap_or(managed.geometry);
        let transient_for = managed.transient_for;
        match change {
            WindowChange::Close => {
                if self.close_window(window) {
                    Ok(())
                } else {
                    Err(WindowChangeRefusal::Gone)
                }
            }
            WindowChange::Minimised(minimised) => {
                self.window_request(window, WindowRequest::Minimise(minimised));
                Ok(())
            }
            WindowChange::Maximised(maximised) => {
                self.window_request(window, WindowRequest::Maximise(maximised));
                Ok(())
            }
            WindowChange::Fullscreen(fullscreen) => {
                self.window_request(window, WindowRequest::Fullscreen(fullscreen));
                Ok(())
            }
            WindowChange::MoveTo { x, y } => self.place_by_command(window, Rect { x, y, ..current }),
            WindowChange::Resize { width, height } => self.place_by_command(
                window,
                Rect {
                    width,
                    height,
                    ..current
                },
            ),
            WindowChange::Workspace(workspace) => self.move_to_workspace_by_command(window, transient_for, workspace),
            WindowChange::Output(output) => self.move_to_output_by_command(window, output),
        }
    }

    /// Moves a window to a workspace for a control request (`window.set_workspace`). The workspaces are the desktop's (the objects
    /// `gnoblinctl workspace list` shows while it names them): the request reaches the desktop as a `workspace` request on the
    /// window's node, with the id the desktop knows the workspace by, and it moves the window as its window menu's "Move to
    /// workspace" does. A transient is refused: it shares its parent's workspace. A workspace that is not published (none is
    /// while the desktop names none) is an unknown target.
    fn move_to_workspace_by_command(
        &mut self,
        window: WindowId,
        transient_for: Option<WindowId>,
        workspace: WorkspaceId,
    ) -> Result<(), WindowChangeRefusal> {
        let Some(published) = self.published_workspaces.iter().find(|known| known.id == workspace) else {
            return Err(WindowChangeRefusal::UnknownTarget);
        };
        if transient_for.is_some() {
            return Err(WindowChangeRefusal::TransientFollowsParent);
        }
        let id = published.desktop_id.clone();
        let node = match self.composer.window_node(window) {
            Some(node) if self.decider(window) == Decider::Plugin => node,
            // The desktop's workspaces are the desktop's: while it does not decide for the window (the session is locked),
            // nothing moves it.
            _ => return Err(WindowChangeRefusal::Refused),
        };
        self.tree.move_to_workspace(node, id);
        Ok(())
    }

    /// Applies one plugin visual request from the IPC. A closed window is `Gone`, and a locked
    /// session refuses the change, because the cover draws over the window and the value would
    /// show nowhere. A value outside its documented range is refused by the composer and the
    /// window keeps its drawing. The window's rule opacity and placement animation are separate
    /// and keep applying alongside these values.
    pub(crate) fn window_visual(&mut self, window: WindowId, change: WindowVisual) -> Result<(), WindowVisualRefusal> {
        if self.wm.window(window).is_none() {
            return Err(WindowVisualRefusal::Gone);
        }
        if self.lock.state() != LockState::Unlocked {
            return Err(WindowVisualRefusal::Locked);
        }
        let applied = match change {
            WindowVisual::Opacity(opacity) => self.composer.set_plugin_opacity(window, opacity as f32),
            WindowVisual::Scale(scale) => self.composer.set_plugin_scale(window, scale as f32),
            WindowVisual::Offset { x, y } => self.composer.set_plugin_offset(window, x, y),
            WindowVisual::Reset => {
                self.composer.reset_plugin_visuals(window);
                Ok(())
            }
        };
        applied.map_err(|_| WindowVisualRefusal::OutOfRange)?;
        self.damage_outputs();
        Ok(())
    }

    /// Maps the record's reason for refusing a control request to the reply a caller sees. A window or
    /// target that has gone is named apart from a state refusal, so a script can tell that it lost a
    /// race from a change it can never make.
    pub(crate) const fn refusal_of(reason: WmRefusal) -> WindowChangeRefusal {
        match reason {
            WmRefusal::Gone => WindowChangeRefusal::Gone,
            WmRefusal::UnknownOutput => WindowChangeRefusal::UnknownTarget,
            WmRefusal::NotFloating => WindowChangeRefusal::NotFloating,
            WmRefusal::FollowsParent => WindowChangeRefusal::TransientFollowsParent,
            WmRefusal::Duplicate | WmRefusal::TooMany | WmRefusal::NoOutput => WindowChangeRefusal::Refused,
        }
    }

    /// The toplevel object of one managed window, when it is a Wayland one.
    pub(crate) fn toplevel_of(&self, window: WindowId) -> Option<ToplevelSurface> {
        self.windows.get(&window)?.surface.toplevel().cloned()
    }

    /// The surface behind one managed window, for a check that must not care whether
    /// it is a Wayland or an X11 window.
    pub(crate) fn surface_of(&self, window: WindowId) -> Option<WlSurface> {
        self.windows.get(&window)?.surface.wl_surface()
    }

    /// The outputs, with their Smithay objects, for a protocol that must address a
    /// client's `wl_output`.
    pub(crate) fn output_entries(&self) -> impl Iterator<Item = &OutputEntry> {
        self.outputs.iter()
    }

    /// The outputs the server presents on, as the backend numbered them.
    #[must_use]
    pub fn output_ids(&self) -> Vec<OutputId> {
        self.outputs.iter().map(|entry| entry.backend).collect()
    }

    /// Inserts a connected client with the data its handlers expect.
    ///
    /// The connection's role is recorded here rather than inferred from a request,
    /// because every request arrives *after* the registry answer: a connection that is
    /// not recorded before its first bind could only be refused, never hidden.
    pub(crate) fn insert_client(
        &mut self,
        stream: std::os::unix::net::UnixStream,
        data: Arc<crate::glue::ClientState>,
        role: ClientRole,
    ) -> std::io::Result<Client> {
        let client = self.display_handle.insert_client(
            stream,
            Arc::clone(&data) as Arc<dyn smithay::reexports::wayland_server::backend::ClientData>,
        )?;
        self.seat_figures.track_client(&data);
        // The pid and the process's start time are read now, while the peer still holds
        // the pid. The start time tells the process apart from a later one that reuses
        // the number, so a kill can refuse a process that has changed.
        let pid = client
            .get_credentials(&self.display_handle)
            .ok()
            .and_then(|credentials| u32::try_from(credentials.pid).ok());
        if let Some(identity) = pid.and_then(crate::ProcessIdentity::of) {
            let _ = data.process.set(identity);
        }
        // A role the compositor promised to the process takes the place of the socket's
        // default. Only an unprivileged connection can be promoted: a sandboxed one
        // stays sandboxed whatever a promise says.
        let role = match role {
            ClientRole::Unprivileged => pid.and_then(|pid| self.access.promised(pid)).unwrap_or(role),
            _ => role,
        };
        self.access.record(&client.id(), role);
        // From here the roster entry lives exactly as long as the connection: the
        // client's data owns the registration that removes it.
        data.registration.attach(&client.id());
        Ok(client)
    }

    /// Promises a role to a process, so its next connection is recorded with it.
    ///
    /// The composition root records the promise and then starts the process; the
    /// accept path in [`State::insert_client`] picks it up.
    pub fn grant_role(&self, pid: u32, role: ClientRole) {
        self.access.promise(pid, role);
    }

    /// Adopts a connected socket as an ordinary application and returns the tag that names it.
    ///
    /// The embedder that made both ends of the pair (the wlcs integration, which hands the other end to a conformance
    /// client) cannot tell its clients apart by process, because they all share one. The tag is what it names a client
    /// by afterwards, in [`State::place_surface`]. The role is the unprivileged socket's, as a connection to the
    /// public socket would have.
    ///
    /// # Errors
    ///
    /// The display's own error when it cannot take the stream.
    pub(crate) fn adopt_client(&mut self, stream: std::os::unix::net::UnixStream) -> std::io::Result<u64> {
        let client = self.insert_client(
            stream,
            Arc::new(crate::glue::ClientState::new(&self.access)),
            ClientRole::Unprivileged,
        )?;
        let tag = u64::try_from(self.adopted.len()).unwrap_or(u64::MAX).saturating_add(1);
        self.adopted.insert(tag, client);
        Ok(tag)
    }

    /// Puts the window whose surface a client names by its protocol object id at an exact position, keeping its size.
    ///
    /// The position is not clamped to the work area: the embedder places windows deliberately, which is what the
    /// provider's [`WindowManager::place`] is for. `false` when the tag names no client, the id names no surface of it, the
    /// surface is no managed window, or the record refuses (a maximised or fullscreen window is not placed).
    pub(crate) fn place_surface(&mut self, tag: u64, surface: u32, at: gnoblin_types::Point) -> bool {
        let Some(client) = self.adopted.get(&tag) else {
            return false;
        };
        let Ok(surface) = client.object_from_protocol_id::<WlSurface>(&self.display_handle, surface) else {
            return false;
        };
        let Some(window) = self.window_of(&surface) else {
            return false;
        };
        let Ok(effects) = self.wm.place(window, at) else {
            return false;
        };
        self.apply(effects);
        self.publish();
        true
    }

    /// Adopts a connected socket the guardian made as a client with the `view` role.
    ///
    /// The role is the connection's own, recorded before its first request, so the client's
    /// registry is the capture globals and nothing else. It is not looked up by process: the
    /// guardian made both ends of the pair, so the peer credentials of the end this server holds
    /// name the guardian and no promise by pid could tell the client apart.
    pub(crate) fn adopt_view(&mut self, stream: std::os::unix::net::UnixStream) -> std::io::Result<Client> {
        let client = self.insert_client(
            stream,
            Arc::new(crate::glue::ClientState::new(&self.access)),
            ClientRole::View,
        )?;
        log::debug!(area = "access", client = ?client.id(), "a view connection joined");
        Ok(client)
    }

    /// Accepts a connection that arrived through a `wp_security_context_v1` sandbox.
    ///
    /// The connection is a client of its own — it has its own registry, its own
    /// objects and its own resources — and it is marked sandboxed, bounded by `creator` (the role of the connection
    /// that created the security context), before its first request is dispatched, so it never sees a privileged
    /// global nor more than its creator.
    pub(crate) fn accept_sandbox(
        &mut self,
        stream: std::os::unix::net::UnixStream,
        creator: ClientRole,
    ) -> std::io::Result<Client> {
        let client = self.insert_client(
            stream,
            Arc::new(crate::glue::ClientState::new(&self.access)),
            ClientRole::Sandboxed,
        )?;
        self.access.bound_by(&client.id(), creator);
        log::debug!(area = "access", client = ?client.id(), creator = creator.as_str(), "a sandboxed connection joined");
        Ok(client)
    }

    /// The listeners `wp_security_context_v1` created, for the event loop to watch.
    pub(crate) fn take_pending_contexts(
        &mut self,
    ) -> Vec<gnoblin_wayland_protocols::wp_security_context_v1::PendingContext> {
        std::mem::take(&mut self.pending_contexts)
    }

    /// The output entry a surface is on: its window's or layer's output, else the first output, `None` in a session
    /// with no output at all.
    fn surface_output_entry(&self, surface: &WlSurface) -> Option<&OutputEntry> {
        let output_id = self
            .window_of(surface)
            .and_then(|window| self.wm.window(window))
            .and_then(|window| window.output)
            .or_else(|| self.layers.entry_of(surface).and_then(|entry| entry.output));
        output_id
            .and_then(|output| self.outputs.iter().find(|entry| entry.backend == output))
            .or_else(|| self.outputs.first())
    }

    /// The scale the output a surface is on draws it at.
    ///
    /// A surface with no output of its own takes the first output's scale, and a session
    /// with no output at all answers 1: a client that is told nothing renders at the
    /// smallest scale rather than at a scale nothing draws.
    #[must_use]
    pub(crate) fn surface_scale(&self, surface: &WlSurface) -> f64 {
        self.surface_output_entry(surface)
            .map_or(1.0, |entry| entry.output.current_scale().fractional_scale())
    }

    /// How the output a surface is on (as [`State::surface_scale`] finds it) is driven in HDR10, `None` for SDR or no
    /// output: what `wp_color_management_surface_feedback_v1` prefers for the surface.
    #[must_use]
    pub(crate) fn surface_output_hdr(&self, surface: &WlSurface) -> Option<gnoblin_render_frame::colour::HdrLevels> {
        self.surface_output_entry(surface).and_then(|entry| entry.hdr)
    }

    /// Records why the backend refused the signal `output`'s configuration section asked for, or that it is driven as
    /// asked (`None`), and publishes the change. The output is one the session presents on: a section is applied to the
    /// outputs the backend reports, which the turn that connected them settled.
    pub(crate) fn set_hdr_refused(&mut self, output: OutputId, reason: Option<String>) {
        let Some(entry) = self.outputs.iter_mut().find(|entry| entry.backend == output) else {
            return;
        };
        if entry.hdr_refused != reason {
            entry.hdr_refused = reason;
            self.publish();
        }
    }

    /// Sends a relative motion vector to the surface the pointer is on.
    ///
    /// It is what a locked pointer reports and what an unlocked one adds to its position
    /// report, so a client that reads vectors alone never has to difference positions.
    pub(crate) fn send_relative_motion(&mut self, delta: SmithayPoint<f64, Logical>, time: InputTime) {
        let Some(surface) = self.pointer.current_focus() else {
            return;
        };
        let Some((_, origin)) = self.surface_under(self.pointer_position) else {
            return;
        };
        let event = RelativeMotionEvent {
            delta,
            delta_unaccel: delta,
            time,
        };
        let pointer = self.pointer.clone();
        pointer.relative_motion(self, Some((surface, origin)), &event);
        pointer.frame(self);
    }

    /// An output's Smithay object and the rectangle it occupies, for the frame path.
    pub(crate) fn frame_target(&self, output: OutputId) -> Option<(Output, Rect)> {
        self.outputs
            .iter()
            .find(|entry| entry.backend == output)
            .map(|entry| (entry.output.clone(), entry.rect))
    }

    /// The windows a frame for `rect` drew, each with its surface, topmost last.
    ///
    /// It is what a presentation feedback may be answered for: a window that is not visible,
    /// has no buffer or does not intersect the output was not drawn.
    #[must_use]
    pub(crate) fn drawn_windows(&self, rect: Rect) -> Vec<(WindowId, WlSurface)> {
        let mut drawn = Vec::new();
        for window in self.composer.window_stack() {
            let Some(entry) = self.windows.get(&window) else {
                continue;
            };
            if !entry.mapped || !self.window_shown(window) || self.composer.window_placing(window) {
                continue;
            }
            let Some(geometry) = self.geometry_of(window) else {
                continue;
            };
            let intersects = i64::from(geometry.x) < rect.right()
                && i64::from(rect.x) < geometry.right()
                && i64::from(geometry.y) < rect.bottom()
                && i64::from(rect.y) < geometry.bottom();
            if intersects && let Some(surface) = entry.surface.wl_surface() {
                drawn.push((window, surface));
            }
        }
        drawn
    }

    /// Applies what a raised cover changes outside the lock's own bookkeeping.
    ///
    /// A covered session must hold no client's pointer and no client's shortcuts: a pointer
    /// lock that survived the cover would keep capturing the pointer for a window underneath
    /// it, and a shortcut inhibitor would keep the keys the lock screen needs. Both are
    /// released here, once, before the cover is presented.
    pub(crate) fn cover_raised(&mut self) {
        self.release_constraints();
        self.revoke_shortcut_inhibitors();
        self.clear_pointer_focus();
        self.cancel_touches();
    }

    /// The display, taken out for the caller that drives a dispatch.
    pub(crate) fn take_display(&mut self) -> Option<Display<State>> {
        self.display.take()
    }

    /// Puts the display back after a dispatch.
    pub(crate) fn restore_display(&mut self, display: Display<State>) {
        self.display = Some(display);
    }

    /// Reconciles the outputs with what the backend reports.
    ///
    /// The whole layout is recomputed from the connected set and the profiles, so a hotplug, a removal, a mode
    /// change and an `apply` all end in the same place: one declarative layout from `gnoblin-output`, applied to the
    /// Smithay outputs and to the window manager. A layout the engine refuses falls back to the plain row, because a
    /// display configuration mistake must not end the session. An output the layout gives no place (a mirror, or one
    /// that is off) becomes a shadow: it keeps its screen node and shows the mirrored picture or black.
    pub(crate) fn sync_outputs(&mut self, outputs: &[gnoblin_backend::Output]) {
        let connected: Vec<&gnoblin_backend::Output> = outputs
            .iter()
            .filter(|output| output.mode.width > 0 && output.mode.height > 0)
            .collect();
        let everything: Vec<OutputId> = connected.iter().map(|output| output.id).collect();
        if connected.is_empty() {
            self.remove_outputs_unless(&[], &[]);
            self.output_policy.set_shadows(Vec::new());
            self.output_policy.remember(&[]);
            self.report_outputs();
            return;
        }
        self.output_policy.remember(&connected);
        let descriptors: Vec<_> = connected.iter().map(|output| output.descriptor()).collect();
        let sightings: Vec<gnoblin_output::OutputSighting<'_>> = connected
            .iter()
            .map(|output| gnoblin_output::OutputSighting {
                connector: &output.connector,
                identity: output.identity.as_deref(),
            })
            .collect();
        let Some((layout, config)) = crate::output_policy::plan(&descriptors, &sightings, &self.output_policy.profiles)
        else {
            return;
        };

        // A mirror shows the picture of the output it clones; an output no monitor holds is off.
        let mirrors: Vec<(OutputId, OutputId)> = config
            .outputs
            .iter()
            .filter(|entry| entry.enabled)
            .filter_map(|entry| {
                let source = entry.mirror_of.as_deref()?;
                let output = connected.iter().find(|output| output.connector == entry.connector)?;
                let source = connected.iter().find(|output| output.connector == source)?;
                Some((output.id, source.id))
            })
            .collect();
        let placed = |id: OutputId| layout.monitors.iter().any(|monitor| monitor.contains(id));
        let real: Vec<&gnoblin_backend::Output> = connected
            .iter()
            .copied()
            .filter(|output| placed(output.id) && !mirrors.iter().any(|(mirror, _)| *mirror == output.id))
            .collect();
        let real_ids: Vec<OutputId> = real.iter().map(|output| output.id).collect();

        self.remove_outputs_unless(&real_ids, &everything);
        for output in &real {
            let Some(monitor) = layout.monitor_of(output.id) else {
                log::warn!(area = "output", connector = %output.connector, "the layout does not place this output");
                continue;
            };
            match self.outputs.iter().position(|entry| entry.backend == output.id) {
                Some(index) => self.refresh_output(index, output, monitor.rect),
                None => self.add_output(output, monitor.rect),
            }
        }
        for entry in &mut self.outputs {
            entry.primary = layout.primary == Some(entry.backend);
        }
        // A mode that changed moved the edges the layer surfaces are anchored to, and a surface made before the first output
        // is placed on it now.
        self.layers_follow_outputs();
        let shadows: Vec<crate::output_policy::OutputShadow> = connected
            .iter()
            .filter(|output| !real_ids.contains(&output.id))
            .map(|output| crate::output_policy::OutputShadow {
                output: output.id,
                source: mirrors
                    .iter()
                    .find(|(mirror, _)| *mirror == output.id)
                    .map(|(_, source)| *source),
                logical: output.logical_size(),
                mode: output.mode,
                scale: output.scale,
                supersample: output.supersample,
                orientation: output.orientation,
            })
            .collect();
        for shadow in &shadows {
            // A shadow shows its source's rectangle (the pair is one monitor) or, when it is off, a rectangle of its
            // own size at the origin. The scene draws and damages nothing for it.
            let rect = shadow
                .source
                .and_then(|source| self.output_rect(source))
                .unwrap_or_else(|| Rect::new(0, 0, shadow.logical.width, shadow.logical.height));
            self.composer.set_shadow_output(shadow.output, rect);
        }
        self.output_policy.set_shadows(shadows);

        let backends: Vec<OutputId> = self.outputs.iter().map(|entry| entry.backend).collect();
        for backend in backends {
            self.publish_screen(backend);
        }
        for shadow in self.shadow_outputs() {
            self.publish_shadow_screen(shadow);
        }
        // Xwayland has one scale for all its clients, and the outputs decide it.
        self.refresh_x11_scale();
        // The lock hears the whole layout once, after every change landed: it restarts
        // its presentation barrier from this set, so a hotplugged output is covered
        // before it shows anything.
        self.report_outputs();
    }

    /// Publishes a shadow's screen node: what it is and, for a mirror, what it shows.
    fn publish_shadow_screen(&mut self, shadow: crate::output_policy::OutputShadow) {
        let Some((connector, identity)) = self.output_policy.name_of(shadow.output).cloned() else {
            return;
        };
        let mirror_of = shadow
            .source
            .and_then(|source| self.output_policy.name_of(source))
            .map(|(name, _)| name.clone())
            .unwrap_or_default();
        let info = ScreenInfo {
            make: "Gnoblin".to_owned(),
            model: connector.clone(),
            mode: mode_text(shadow.mode),
            scale: shadow.scale.as_f64(),
            supersample: shadow.supersample.as_f64(),
            effective_scale: shadow.scale.product(shadow.supersample).as_f64(),
            transform: shadow.orientation,
            primary: false,
            connector,
            identity,
            mirror_of,
            enabled: shadow.source.is_some(),
        };
        self.composer.set_output_info(shadow.output, &info);
    }

    /// Takes every output that is not in `keep` out of the desktop. One that is still connected (`connected`) becomes
    /// a shadow, so its screen node stays; one that is gone loses its node as well.
    fn remove_outputs_unless(&mut self, keep: &[OutputId], connected: &[OutputId]) {
        for shadow in self.output_policy.shadows().to_vec() {
            if !connected.contains(&shadow.output) {
                self.composer.remove_output(shadow.output);
            }
        }
        let gone: Vec<usize> = self
            .outputs
            .iter()
            .enumerate()
            .filter(|(_, entry)| !keep.contains(&entry.backend))
            .map(|(index, _)| index)
            .collect();
        for index in gone.into_iter().rev() {
            let entry = self.outputs.remove(index);
            self.display_handle.remove_global::<Self>(entry.global);
            if !connected.contains(&entry.backend) {
                self.composer.remove_output(entry.backend);
            }
            self.output_controls_removed(entry.backend);
            self.forget_capture_frame(entry.backend);
            // Frames queued for a flip on an output that is gone are never shown.
            self.discard_presentations(entry.backend);
            self.forget_frame_timing(entry.backend);
            self.forget_renderer(entry.backend);
            log::debug!(area = "output", connector = %entry.output.name(), "disconnected");
            let mut effects = self.with_seat(|wm, seat| wm.output_removed(entry.backend, seat));
            if self.composer.holder_attached() {
                // The plugin host hides the windows of a desk with no output itself (its `visible`). The
                // compositor hiding them as well would drop their nodes once the fade ended, and the window would come
                // back as one the plugin had never seen, with nothing of its workspace, its place or its snap.
                effects.retain(|effect| !matches!(effect, WmEffect::Visible { visible: false, .. }));
            }
            self.apply_decided(effects);
        }
    }

    /// Stops offering `wp_fractional_scale_manager_v1`: the session then states its scale to clients as the integer scale of
    /// their `wl_output` only, as a host that has not enabled fractional scaling does. A client that already bound
    /// the manager keeps it.
    pub(crate) fn withdraw_fractional_scale(&mut self) {
        self.display_handle
            .remove_global::<State>(self.fractional_scale_global.clone());
        log::debug!(area = "scale", "wp_fractional_scale_manager_v1 is not offered");
    }

    /// The Smithay scale for a backend scale: a whole value as an integer, any other
    /// value as a fractional scale.
    fn smithay_scale(scale: gnoblin_types::Scale) -> OutputScale {
        if scale.denominator() == 1
            && let Ok(value) = i32::try_from(scale.numerator())
        {
            return OutputScale::Integer(value);
        }
        OutputScale::Fractional(scale.as_f64())
    }

    /// Creates one output's Smithay object and global, and records it.
    fn add_output(&mut self, output: &gnoblin_backend::Output, rect: Rect) {
        let smithay_output = Output::new(
            output.connector.clone(),
            PhysicalProperties {
                size: SmithaySize::from((0, 0)),
                subpixel: Subpixel::Unknown,
                make: "Gnoblin".to_owned(),
                model: output.connector.clone(),
                serial_number: String::new(),
            },
        );
        let mode = smithay_mode(output);
        smithay_output.set_preferred(mode);
        smithay_output.change_current_state(
            Some(mode),
            Some(gnoblin_render_frame::geometry::output_transform(output.orientation)),
            Some(Self::smithay_scale(output.effective_scale())),
            Some(SmithayPoint::from((rect.x, rect.y))),
        );
        let global = gnoblin_wayland_protocols::wl_output::create_global::<Self>(
            &gnoblin_wayland_api::Registrar::new(&self.display_handle, &self.access),
            &smithay_output,
        );

        self.composer.set_output_scale(output.id, output.effective_scale());
        self.composer.set_output(output.id, rect);
        log::debug!(area = "output", connector = %output.connector, ?rect, "connected");
        self.outputs.push(OutputEntry {
            backend: output.id,
            output: smithay_output,
            global,
            mode: output.mode,
            scale: output.scale,
            supersample: output.supersample,
            orientation: output.orientation,
            hdr: output.hdr,
            hdr_refused: None,
            primary: false,
            rect,
        });
        self.publish_screen(output.id);
        let effects = self.with_seat(|wm, seat| wm.output_added(output.id, rect, seat));
        self.apply_decided(effects);
    }

    /// Brings a connected output's mode and scale up to what the backend now reports, then
    /// applies its layout rectangle. The `wl_output` state is updated here, not only in
    /// `add_output`, so a client hears a scale change without a restart.
    fn refresh_output(&mut self, index: usize, output: &gnoblin_backend::Output, rect: Rect) {
        let Some(entry) = self.outputs.get_mut(index) else {
            return;
        };
        entry.mode = output.mode;
        entry.scale = output.scale;
        entry.supersample = output.supersample;
        entry.orientation = output.orientation;
        let hdr_changed = entry.hdr != output.hdr;
        entry.hdr = output.hdr;
        let backend = entry.backend;
        let scale_changed =
            (entry.output.current_scale().fractional_scale() - output.effective_scale().as_f64()).abs() > f64::EPSILON;
        // Clients are told the scale the output composes at: the user's scale times the supersample factor. The
        // logical size does not depend on the factor, so a change of it moves no rectangle. The transform is how the
        // output is turned, which a client may draw its buffers in to spare the compositor the turn.
        entry.output.change_current_state(
            Some(smithay_mode(output)),
            Some(gnoblin_render_frame::geometry::output_transform(output.orientation)),
            Some(Self::smithay_scale(output.effective_scale())),
            None,
        );
        self.composer.set_output_scale(backend, output.effective_scale());
        if scale_changed {
            // `wp_fractional_scale_v1` objects are told at their creation only, so the ones that exist hear it now.
            self.refresh_preferred_scales();
        }
        self.move_output(index, rect);
        if hdr_changed {
            // Output and feedback objects hear the output's new description (HDR10 or sRGB).
            gnoblin_wayland_protocols::wp_color_management_v1::ColorManagementExt::refresh_color_descriptions(self);
        }
        self.publish_screen(backend);
    }

    /// Publishes an output's make, model, mode, scale and whether it is primary on its screen node.
    fn publish_screen(&mut self, backend: OutputId) {
        let Some(entry) = self.outputs.iter().find(|entry| entry.backend == backend) else {
            return;
        };
        let physical = entry.output.physical_properties();
        let identity = self
            .output_policy
            .name_of(backend)
            .map(|(_, identity)| identity.clone())
            .unwrap_or_default();
        let info = ScreenInfo {
            make: physical.make,
            model: physical.model,
            mode: mode_text(entry.mode),
            scale: entry.scale.as_f64(),
            supersample: entry.supersample.as_f64(),
            effective_scale: entry.scale.product(entry.supersample).as_f64(),
            transform: entry.orientation,
            primary: entry.primary,
            connector: entry.output.name(),
            identity,
            mirror_of: String::new(),
            enabled: true,
        };
        self.composer.set_output_info(backend, &info);
    }

    /// Applies a new layout rectangle to an output that is already connected.
    fn move_output(&mut self, index: usize, rect: Rect) {
        let Some(entry) = self.outputs.get_mut(index) else {
            return;
        };
        if entry.rect == rect {
            return;
        }
        entry.rect = rect;
        let (backend, output) = (entry.backend, entry.output.clone());
        // The `xdg_output` events come first: the state change sends `wl_output.done`, which has to end the update.
        self.update_xdg_outputs(backend, rect);
        output.change_current_state(None, None, None, Some(SmithayPoint::from((rect.x, rect.y))));
        self.composer.set_output(backend, rect);
        let effects = self.wm.output_moved(backend, rect);
        self.apply_decided(effects);
    }

    /// Applies the decisions the record returned.
    ///
    /// This is the only place a decision becomes observable behaviour, so every arm says what it means to a
    /// client.
    pub(crate) fn apply(&mut self, effects: Vec<WmEffect>) {
        for effect in effects {
            match effect {
                WmEffect::Configure {
                    window,
                    geometry,
                    state,
                } => {
                    self.composer.place_window(window, geometry);
                    self.configure(window, geometry, state);
                    self.reposition_reactive_popups(TreeOwner::Window(window));
                }
                WmEffect::Visible { window, visible } => {
                    self.composer.set_window_visible(window, visible);
                    self.set_visible(window, visible);
                }
                WmEffect::Stack(order) => {
                    // The record states the order topmost first; the scene keeps its paint order bottom first.
                    self.composer.set_stacking(&order);
                    log::debug!(log = ?order, "[stack]");
                }
                WmEffect::Focus(focused) => self.move_focus(focused),
            }
        }
        self.refresh_pointer_focus();
    }

    /// Gives the pointer the surface it is over now, when that is not the surface it holds.
    ///
    /// The pointer stays where it is while a window moves, resizes, maps or closes under it, and a client can only
    /// learn of that from the compositor: `enter` and `leave` when the surface under it changes, and a `motion` when
    /// the same surface has moved, so that its coordinates stay true. A pointer a button holds keeps its focus until the
    /// button is released, as a pointer grab does, and while a modal or a pointer-chord drag holds the pointer the
    /// surface under it hears nothing.
    pub(crate) fn refresh_pointer_focus(&mut self) {
        // A gesture's grab holds the pointer's lock while it moves the window, and the pointer is not the client's then.
        if !self.pointer_placed || self.pointer.is_grabbed() || self.active_modal().is_some() || self.pointer_dragging()
        {
            return;
        }
        let under = self.surface_under(self.pointer_position);
        let held = self.pointer_surface();
        let same = match (&under, &held) {
            (None, None) => true,
            (Some((surface, origin)), Some(focus)) => {
                surface == focus
                    && self.pointer_origin.is_some_and(|held_origin| {
                        (origin.x - held_origin.x).abs() < 0.5 && (origin.y - held_origin.y).abs() < 0.5
                    })
            }
            _ => false,
        };
        if !same {
            self.move_pointer(self.pointer_position, InputTime::now());
        }
    }

    /// Applies the decisions of the no-plugin fallback. While the plugin host holds the tree it decides placement,
    /// stacking and focus, so only the window's presence on the outputs is kept: the record has otherwise only been
    /// kept current.
    pub(crate) fn apply_decided(&mut self, effects: Vec<WmEffect>) {
        self.apply_filtered(effects, |effect| matches!(effect, WmEffect::Visible { .. }));
    }

    /// Replaces the window-manager provider with `next` (the null one for `None`), after teaching it what the old one held.
    /// A client the new provider placed or showed differently is told, as a decision of the provider is, except that while a
    /// plugin holds the tree only the windows' presence on the outputs is kept, as for any decision.
    pub(crate) fn set_window_manager(&mut self, next: Option<Box<dyn WindowManager + Send>>) {
        let mut next: Box<dyn WindowManager> = match next {
            Some(provider) => provider,
            None => Box::<gnoblin_wm_api::NullWm>::default(),
        };
        let record = gnoblin_wm_api::HeldRecord::of(self.wm.as_ref());
        let stack = self.composer.window_stack();
        let seat = Standing {
            stack: &stack,
            focus: self.focus,
        };
        let effects = gnoblin_wm_api::hand_over(&record, next.as_mut(), seat);
        log::info!(
            area = "wm",
            windows = record.windows.len(),
            outputs = record.outputs.len(),
            "the window-manager provider changed"
        );
        // The old provider drops here: for one registered through the C ABI that releases the registrant's state.
        self.wm = next;
        self.apply_decided(effects);
    }

    /// Applies `effects` in full when no plugin host holds the tree, and only those `plugin_keeps` names while one does.
    fn apply_filtered(&mut self, effects: Vec<WmEffect>, plugin_keeps: impl Fn(&WmEffect) -> bool) {
        if self.composer.holder_attached() {
            let (kept, dropped): (Vec<WmEffect>, Vec<WmEffect>) =
                effects.into_iter().partition(|effect| plugin_keeps(effect));
            log::trace!(
                area = "wm",
                dropped = dropped.len(),
                "the plugin host holds the tree; its decisions stand"
            );
            self.apply(kept);
            return;
        }
        self.apply(effects);
    }

    /// Forgets a closed window: the record drops it. Focus moves on when it held it, as
    /// the record decides without a plugin, and is cleared while one holds the tree: the plugin moves its own focus.
    pub(crate) fn window_closed(&mut self, window: WindowId) {
        let effects = self.with_seat(|wm, seat| wm.close(window, seat));
        if self.composer.holder_attached() {
            // A closed window cannot keep the keyboard: the seat's focus follows the record, which is cleared here.
            // Which window gets focus next is the plugin's choice.
            if self.focus == Some(window) {
                self.move_focus(None);
            }
        } else {
            self.apply(effects);
        }
    }

    /// A window its client unmapped cannot keep the keyboard: nobody sees what is typed into it. While its node fades out the
    /// window stays the focused one, so it takes the keyboard back if it maps again before the node goes and nothing took the
    /// focus meanwhile ([`State::toplevel_committed`]). A window whose node went is gone to the plugins, as a closed one is: the
    /// focus is cleared, and which window has it next is the plugin's choice, or the window manager's.
    fn window_unmapped(&mut self, window: WindowId) {
        // A resize of a window that is gone from the screen is over.
        self.composer.end_resize(window);
        self.forget_size_holds(window);
        let holds_keyboard = self.keyboard_focus_window() == Some(window);
        if self.composer.window_node(window).is_some() {
            if holds_keyboard {
                self.set_keyboard_focus(None);
            }
        } else if holds_keyboard || self.focus == Some(window) {
            self.move_focus(None);
        }
    }

    /// Runs a decision of the record with the paint order and the focus it starts from, which the scene and the
    /// keyboard own.
    pub(crate) fn with_seat<R>(&mut self, decide: impl FnOnce(&mut dyn WindowManager, Standing<'_>) -> R) -> R {
        let stack = self.composer.window_stack();
        let seat = Standing {
            stack: &stack,
            focus: self.focus,
        };
        decide(self.wm.as_mut(), seat)
    }

    /// Applies a configure to a toplevel and sends it if the client is ready for it.
    ///
    /// The state is written to the surface's pending state either way; a toplevel that has not had its initial
    /// configure yet carries this state into that configure, which the client's first commit triggers. A window the
    /// record places is untiled and is sent no bounds here; its first configure carries its output's work area
    /// (`toplevel_committed`).
    fn configure(&mut self, window: WindowId, geometry: Rect, state: WindowState) {
        let state = self.effective_state(window, state);
        let Some(entry) = self.windows.get(&window) else {
            // The window closed between the decision and this action.
            return;
        };
        let mut changed = None;
        let surface = &entry.surface;
        match surface {
            Managed::Wayland(surface) => {
                // A floating window that has had no configure yet is suggested no size (0 by 0): the client picks its
                // own, and the record adopts it at the commit that maps the window. A window that is maximised or
                // fullscreen, even before that, is sent the size the policy decided.
                let sized = state.maximised || state.fullscreen || surface.is_initial_configure_sent();
                surface.with_pending_state(|pending| {
                    pending.bounds = None;
                    pending.size = sized.then(|| SmithaySize::from((geometry.width as i32, geometry.height as i32)));
                    set_flag(&mut pending.states, xdg_toplevel::State::Maximized, state.maximised);
                    set_flag(&mut pending.states, xdg_toplevel::State::Fullscreen, state.fullscreen);
                    for tiled in [
                        xdg_toplevel::State::TiledLeft,
                        xdg_toplevel::State::TiledRight,
                        xdg_toplevel::State::TiledTop,
                        xdg_toplevel::State::TiledBottom,
                    ] {
                        set_flag(&mut pending.states, tiled, false);
                    }
                });
                // Only a changed state is sent: a move changes none of what a client is told, and a client does not
                // need the same configure again.
                if surface.is_initial_configure_sent() && surface.has_pending_changes() {
                    changed = Some(surface.clone());
                }
            }
            Managed::X11(surface) => {
                // An X11 configure is a request on the X connection, so the client hears
                // a ConfigureNotify and answers with its own geometry. Smithay keeps the
                // surface's `last_configure` in step, which is what popup positioning
                // reads.
                if let Err(error) = surface.configure(Some(x11_geometry(geometry))) {
                    log::debug!(area = "wm", %error, %window, "the X11 configure failed");
                }
            }
        }
        if let Some(surface) = changed {
            self.send_toplevel_configure(window, &surface, Resend::IfChanged);
        }
        // The state follows the geometry on the X connection as well: `_NET_WM_STATE` is how an X11 client learns it
        // is maximised or fullscreen. `_NET_WM_STATE_HIDDEN` is `set_visible`'s.
        self.sync_x11_flags(window, |flags| X11Flags {
            maximised: state.maximised,
            fullscreen: state.fullscreen,
            ..flags
        });
        log::debug!(area = "wm", %window, width = geometry.width, height = geometry.height, "configured");
    }

    /// Shows or hides a window's surface, and tells a Wayland toplevel whether it is suspended.
    ///
    /// A hidden window is minimised or sits on another workspace, so the client is told it is
    /// `suspended` and may stop drawing it. That is the same signal that drives output enter and
    /// leave, so the two never disagree. A Wayland toplevel is on an output only while it has content: until its first
    /// buffer it is entered nowhere, and the commit that maps it enters it ([`Self::toplevel_committed`]).
    pub(crate) fn set_visible(&mut self, window: WindowId, visible: bool) {
        let Some(entry) = self.windows.get(&window) else {
            return;
        };
        // GTK 3 sizes a window that has had no configure yet afresh at each output enter, and loses its frame's margins
        // doing so: entered before its first configure, Firefox's first window asked for 1148 by 1040 and opened at its
        // 500 by 200 minimum. sway and mutter enter a surface once it maps.
        let unmapped_toplevel = entry.surface.toplevel().is_some() && !entry.mapped;
        if let Some(surface) = entry.surface.wl_surface()
            && !unmapped_toplevel
        {
            for output in &self.outputs {
                if visible {
                    output.output.enter(&surface);
                } else {
                    output.output.leave(&surface);
                }
            }
        }
        let suspended = entry
            .surface
            .toplevel()
            .filter(|toplevel| set_suspended(toplevel, !visible))
            .cloned();
        if let Some(toplevel) = suspended {
            self.send_toplevel_configure(window, &toplevel, Resend::IfChanged);
        }
        // An X11 window is told the same thing as `_NET_WM_STATE_HIDDEN`, which is how it learns it may stop drawing.
        self.sync_x11_flags(window, |flags| X11Flags {
            hidden: !visible,
            ..flags
        });
    }

    /// A toplevel mapped or unmapped: one that is shown is entered on the outputs as its first buffer arrives, and taken
    /// off them as it loses its buffer. A hidden one (suspended) was left by [`Self::set_visible`] and stays off them.
    fn follow_mapping(&self, toplevel: &ToplevelSurface, mapped: bool) {
        let hidden = toplevel.with_pending_state(|pending| pending.states.contains(xdg_toplevel::State::Suspended));
        if hidden {
            return;
        }
        for output in &self.outputs {
            if mapped {
                output.output.enter(toplevel.wl_surface());
            } else {
                output.output.leave(toplevel.wl_surface());
            }
        }
    }

    /// Moves keyboard focus to a window, or to nothing.
    ///
    /// The window is recorded as the focus even while nothing moves: while the session is covered the lock's
    /// gate routes every key to the owner's lock surface or to nothing, and the recorded window is what the
    /// reveal restores.
    fn move_focus(&mut self, focused: Option<WindowId>) {
        self.focus = focused;
        if self.lock.state() != LockState::Unlocked {
            log::debug!(area = "focus", ?focused, "withheld while the session is covered");
            return;
        }
        // A window that takes the focus takes it from a layer surface the user focused on demand: the protocol leaves that to
        // the compositor's usual way of moving the focus, which clicking a window and mapping one are.
        if focused.is_some() {
            self.layers.on_demand = None;
        }
        // A keyboard-exclusive layer surface above the plugin layer keeps the keyboard:
        // the protocol makes that promise for the top and overlay layers, so a bar's
        // own focus is not taken by whatever window maps next.
        if let Some(grab) = self.layer_keyboard_focus() {
            self.set_keyboard_focus(Some(grab));
            return;
        }
        let target = focused
            .and_then(|window| self.windows.get(&window))
            .and_then(|entry| entry.surface.wl_surface());
        // X11 windows also carry their activation state in `_NET_WM_STATE_FOCUSED`, which
        // is what draws a title bar as focused; a Wayland window has no such property and
        // the loop finds nothing to do.
        for (window, entry) in &self.windows {
            if let Managed::X11(surface) = &entry.surface
                && let Err(error) = surface.set_activated(Some(*window) == focused)
            {
                log::debug!(area = "focus", %error, %window, "the X11 activation state was not sent");
            }
        }
        self.set_keyboard_focus(target);
    }

    /// Gives the keyboard to a focused window whose surface has just arrived.
    ///
    /// An X11 window is focused when it maps, but Xwayland names the `wl_surface` that draws it only afterwards, so the
    /// focus found no surface to enter and the keyboard went nowhere. The surface's first commit brings it: the focus
    /// recorded for the window is applied then. A keyboard some other surface holds (a layer's grab, the lock) is left
    /// where it is.
    pub(crate) fn focus_window_with_new_surface(&mut self, window: WindowId) {
        if self.focus == Some(window)
            && self.keyboard.current_focus().is_none()
            && self.lock.state() == LockState::Unlocked
        {
            self.move_focus(Some(window));
        }
    }

    /// Tells every Wayland toplevel whether it holds the keyboard: `xdg_toplevel.state.activated` is how a client
    /// learns to draw itself focused, and the only one of the window states the focus decides.
    ///
    /// A toplevel whose state changes is sent a configure with the new state, as the focus-follows rule does for
    /// every other state, unless it is held for its placement; one that has not had its initial configure yet carries the
    /// state into that configure.
    fn announce_activation(&mut self, focused: Option<WindowId>) {
        let changed: Vec<(WindowId, ToplevelSurface)> = self
            .windows
            .iter()
            .filter_map(|(window, entry)| {
                let Managed::Wayland(surface) = &entry.surface else {
                    return None;
                };
                let activated = Some(*window) == focused;
                let changed = surface.with_pending_state(|pending| {
                    let was = pending.states.contains(xdg_toplevel::State::Activated);
                    set_flag(&mut pending.states, xdg_toplevel::State::Activated, activated);
                    was != activated
                });
                (changed && surface.is_initial_configure_sent()).then(|| (*window, surface.clone()))
            })
            .collect();
        for (window, surface) in changed {
            self.send_toplevel_configure(window, &surface, Resend::IfChanged);
        }
    }

    /// Moves the seat's keyboard focus to `target` and has the text inputs follow it, once each.
    ///
    /// Smithay's keyboard focus carries the text input's focus with it, but sends `leave` and `enter` only while an
    /// input method is bound (or the compositor is one). So that a text input hears of its focus without one, the
    /// compositor sends them itself in that case, with the text input still on the focus that is leaving; with an
    /// input method Smithay sends them, and doing it here too would tell the surface that takes the focus `leave`
    /// and `enter` once more, around the keyboard's own. Every move of the keyboard goes through here, a popup that
    /// takes it with a grab included: a text input is not told of a focus that moved around this.
    pub(crate) fn move_keyboard_focus(&mut self, target: Option<WlSurface>, serial: Serial) {
        use smithay::wayland::input_method::InputMethodSeat;
        use smithay::wayland::text_input::TextInputSeat;
        let text_input = self.seat.text_input().clone();
        let smithay_sends = self.seat.input_method().has_instance() || text_input.compositor_input_method();
        let before = self.keyboard.current_focus();
        let left = before != target && !smithay_sends;
        if left {
            text_input.leave();
        }
        let keyboard = self.keyboard.clone();
        keyboard.set_focus(self, target.clone(), serial);
        // A grab on the keyboard may keep the focus where it was, and then the text input that was just left has to be
        // told again.
        if left || keyboard.current_focus() != before {
            // The text inputs of the connection that left were told; the ones of the connection arriving are not,
            // unless Smithay just did, and either way the sweep must not tell them twice.
            self.announced_text_inputs.clear();
            // `leave` resets a text input: nothing it asked while the focus was elsewhere is true any more.
            self.held_text_inputs.clear();
            gnoblin_wayland_protocols::zwp_text_input_v3::forget_fields(self);
            if smithay_sends {
                gnoblin_wayland_protocols::zwp_text_input_v3::record_entered_text_inputs(self);
            } else if keyboard.current_focus().is_some() {
                gnoblin_wayland_protocols::zwp_text_input_v3::announce_new_text_inputs(self);
            }
        }
        // An X11 window's surface was entered like any other; the X server is told which of its windows has the keys.
        let focus = keyboard.current_focus();
        self.sync_x11_focus(focus.as_ref());
    }

    /// Installs the keyboard focus target. This is the only place focus is set.
    ///
    /// The clipboard follows the keyboard: `wl_data_device` delivers a selection to the
    /// focused client and to nobody else, so a client that cannot be pasted into has no
    /// offer to paste from.
    ///
    /// Focus is four things at once, and they have to move together: the layout a window
    /// remembers is stored against the window that is leaving, the text input has to hear
    /// `leave` before `enter`, the seat's `wl_keyboard` moves, and the window arriving gets
    /// the layout it remembers.
    pub(crate) fn set_keyboard_focus(&mut self, target: Option<WlSurface>) {
        // A popup grab belongs to the window it hangs from: a window that takes the keyboard from it ends the grab,
        // and the popups are told before the new window hears it has focus.
        self.dismiss_popup_grabs_for_focus(target.as_ref());
        let focused = target.as_ref().and_then(|surface| self.window_of(surface));
        // A surface, even one that is no window, replaces the plugin's node as the seat focus.
        if target.is_some() {
            self.composer.release_plugin_focus();
        }
        self.composer.set_main_seat_focus(focused);
        self.remember_layout();
        let serial = SERIAL_COUNTER.next_serial();
        let client = target.as_ref().and_then(|surface| surface.client());
        self.move_keyboard_focus(target.clone(), serial);
        self.announce_activation(focused);
        let windows: Vec<WindowId> = self.wm.windows().map(|window| window.id).collect();
        for window in windows {
            self.publish_window_state(window);
        }
        self.set_selection_focus(client.as_ref());
        self.restore_layout(target.as_ref());
        self.update_pointer_constraints();
    }

    /// Moves the pointer to a layout position and gives it the focus it lands on.
    ///
    /// The serial is remembered because a client names it in a grab or an activation
    /// request, which is the same rule a button follows.
    pub(crate) fn move_pointer(&mut self, position: SmithayPoint<f64, Logical>, time: InputTime) {
        self.move_pointer_by(position, None, time);
    }

    /// [`move_pointer`](Self::move_pointer) for a motion a device made, whose vector `delta` a client that asked for relative
    /// motion hears in the same `wl_pointer.frame` as the position. A frame that carried the vector alone would be a second
    /// motion: Xwayland moves its pointer by a vector that comes without a position, so an X11 client saw every move twice and
    /// its presses at a point the pointer never was. A move that enters a surface carries its position in the enter, which
    /// Xwayland does not count as one, so that frame carries no vector.
    pub(crate) fn move_pointer_by(
        &mut self,
        position: SmithayPoint<f64, Logical>,
        delta: Option<SmithayPoint<f64, Logical>>,
        time: InputTime,
    ) {
        self.pointer_position = position;
        self.seat_figures.mark_stale();
        self.observe_motion(position.x, position.y);
        // A corner or edge a plugin claimed is entered or left wherever the motion goes next.
        self.follow_hot_regions();
        // The magnifier centres on the pointer, so a moved pointer changes every magnified
        // output. Each output is repainted rather than waiting for other damage to reach it.
        if self.composer.zoom().is_some() {
            self.damage_outputs();
        }
        self.composer.set_main_seat_pointer(position.x, position.y);
        // A modal takes the pointer: it hears where the pointer went, to hover what it draws there and to place the next
        // press, and no client or plugin node hears the motion.
        if self.active_modal().is_some() {
            self.modal_events.push(ModalEvent::PointerMotion {
                x: position.x,
                y: position.y,
            });
            return;
        }
        // A plugin's pointer-chord drag holds the pointer: the plugin is told of the motion with the frame, and no
        // client hears it. The pointer is given the surface under it when the drag ends.
        if self.pointer_captured() {
            self.note_capture_motion(time);
            self.send_held_relative_motion(delta, time);
            return;
        }
        // A plugin's grab of the pointer holds it the same way: its node hears the motion wherever the pointer goes. A
        // node that has gone this instant leaves the motion unheard until the grab ends with the next input or frame.
        if self.pointer_grabbed() {
            if let Some((node, local)) = self.pointer_grab_target() {
                self.tree.input(node, TreeInput::Motion { x: local.x, y: local.y });
            }
            self.send_held_relative_motion(delta, time);
            return;
        }
        // A plugin node that a press holds hears the motion wherever the pointer goes, and no client hears it.
        if let Some((node, _)) = self.plugin_grab {
            if let Some(local) = self.grab_local(node) {
                self.tree.input(node, TreeInput::Motion { x: local.x, y: local.y });
                self.send_held_relative_motion(delta, time);
                return;
            }
            self.plugin_grab = None;
        }
        self.plugin_pointer(self.pointer_target(position));
        let focus = self
            .surface_under(position)
            .map(|(surface, origin)| (self.pointer_focus_of(surface), origin));
        self.pointer_origin = focus.as_ref().map(|(_, origin)| *origin);
        self.pointer_placed = true;
        let pointer = self.pointer.clone();
        let entering = pointer.current_focus().as_ref() != focus.as_ref().map(|(focus, _)| focus);
        if entering {
            log::debug!(
                area = "pointer",
                x = position.x,
                y = position.y,
                surface = ?focus.as_ref().map(|(focus, origin)| (focus, origin.x, origin.y)),
                "the surface under the pointer changed"
            );
        }
        let serial = SERIAL_COUNTER.next_serial();
        self.activation.remember_serial(u32::from(serial));
        pointer.motion(
            self,
            focus.clone(),
            &MotionEvent {
                location: position,
                serial,
                time,
            },
        );
        if let Some(delta) = delta
            && focus.is_some()
            && !entering
        {
            let event = RelativeMotionEvent {
                delta,
                delta_unaccel: delta,
                time,
            };
            pointer.relative_motion(self, focus, &event);
        }
        // The enter, leave, motion and relative motion of one move are a group: a client that bound `wl_pointer` at version
        // 5 or later (GTK, Qt and Xwayland all do) applies none of them before the frame that closes it.
        pointer.frame(self);
        // The pointer's focus may have just moved, which is what starts and ends a constraint.
        self.update_pointer_constraints();
    }

    /// The vector of a motion no client hears the position of (a plugin holds the pointer), for the client under it that asked
    /// for relative motion, as it was sent before.
    fn send_held_relative_motion(&mut self, delta: Option<SmithayPoint<f64, Logical>>, time: InputTime) {
        if let Some(delta) = delta {
            self.send_relative_motion(delta, time);
        }
    }

    /// What every input event meets before it is routed; `true` means the event is spent.
    ///
    /// Any input counts as activity: it is what ends an idle period and what the idle
    /// notifications are derived from. It is recorded before the event is routed, so a
    /// key a binding consumes still counts as the user being present. A plugin's grab stands
    /// only while the plugin host holds the tree, its node is there and the lock allows it, so it is
    /// checked before the event is routed: a locked session never sends a key or button into a
    /// grab. While a modal is active it takes the keys and pointer buttons, and the clients see none
    /// of them; the rest of the input is dropped for the same reason. While the session is
    /// locked no modal is active, so the event goes to the lock's own focus: the plugin's lock screen, or nothing.
    pub(crate) fn intercept_input(&mut self, event: &InputEvent) -> bool {
        self.record_activity();
        self.refresh_seat_grab();
        self.active_modal().is_some() && self.route_to_modal(event)
    }

    /// A scroll frame a device sent that the backend's one scroll event cannot state (a
    /// finger or continuous source, or a stop), taken through the plugins' input filters and the
    /// same gates every input event meets, and then routed as a wheel is.
    pub(crate) fn input_scroll(&mut self, scroll: gnoblin_wayland_protocols::zwlr_virtual_pointer_v1::ScrollFrame) {
        if !self.input_filtered {
            let filtered = self.filter_input(crate::plugin_hooks::HookedInput::Scroll(scroll));
            self.route_filtered(filtered.event.into_iter().chain(filtered.injected));
            return;
        }
        let time = InputTime::now();
        // The gates read the kind of event, not its amount, so an empty scroll stands for any.
        let probe = InputEvent::PointerAxis {
            device: gnoblin_types::DeviceId::VIRTUAL,
            horizontal: 0,
            vertical: 0,
        };
        if self.intercept_input(&probe) {
            return;
        }
        self.route_scroll(scroll, time);
    }

    /// Routes what the plugins' input filters left of an event and what they injected, in order, none of which meets the filters
    /// again.
    pub(crate) fn route_filtered(&mut self, events: impl IntoIterator<Item = crate::plugin_hooks::HookedInput>) {
        self.input_filtered = true;
        for event in events {
            match event {
                crate::plugin_hooks::HookedInput::Event(event) => Host::input(self, event),
                crate::plugin_hooks::HookedInput::Scroll(scroll) => self.input_scroll(scroll),
            }
        }
        self.input_filtered = false;
    }

    /// Sends a scroll to what is under the pointer: a plugin node gets the pixel distance and no client does, and a
    /// client gets one `wl_pointer` axis group. A scroll that moved nothing and stopped nothing sends nothing.
    fn route_scroll(
        &mut self,
        scroll: gnoblin_wayland_protocols::zwlr_virtual_pointer_v1::ScrollFrame,
        time: InputTime,
    ) {
        if scroll.is_empty() {
            return;
        }
        // An observation of the wheel hears every turn, wherever it goes next.
        let turned = |axis: Option<gnoblin_wayland_protocols::zwlr_virtual_pointer_v1::ScrollAxis>| {
            axis.map_or(0.0, |axis| axis.pixels)
        };
        self.observe_scroll(turned(scroll.horizontal), turned(scroll.vertical));
        // A wheel over a plugin node is the plugin's: the tree gets the pixel distance, and no client does. The
        // plugin's grab of the pointer takes the wheel wherever the pointer is.
        let picked = if self.pointer_grabbed() {
            self.pointer_grab_target()
        } else {
            self.plugin_pick(self.pointer_position)
        };
        if self.pointer_grabbed() && picked.is_none() {
            return;
        }
        if let Some((node, local)) = picked {
            let pixels = |axis: Option<gnoblin_wayland_protocols::zwlr_virtual_pointer_v1::ScrollAxis>| {
                axis.map_or(0.0, |axis| axis.pixels)
            };
            self.tree.input(
                node,
                TreeInput::Scroll {
                    x: local.x,
                    y: local.y,
                    dx: pixels(scroll.horizontal),
                    dy: pixels(scroll.vertical),
                },
            );
            return;
        }
        let mut frame = AxisFrame::new(time).source(scroll.source);
        for (axis, moved) in [(Axis::Horizontal, scroll.horizontal), (Axis::Vertical, scroll.vertical)] {
            let Some(moved) = moved else { continue };
            if moved.stop {
                frame = frame.stop(axis);
                continue;
            }
            if moved.is_still() {
                continue;
            }
            frame = frame.value(axis, moved.pixels);
            if let Some(steps) = moved.steps {
                frame = frame.v120(axis, steps);
            }
        }
        let pointer = self.pointer.clone();
        pointer.axis(self, frame);
        pointer.frame(self);
    }

    /// The layout position nearest `wanted` that is inside an output.
    ///
    /// A relative move has no output to be relative to, so it is the seat that decides
    /// where it lands: the output that holds the position keeps it, and a position
    /// outside every output is clamped into the nearest one. The first output in policy
    /// order wins a tie, which keeps the answer deterministic.
    fn within_layout(&self, wanted: SmithayPoint<f64, Logical>) -> SmithayPoint<f64, Logical> {
        if self.outputs.iter().any(|entry| contains(&entry.rect, wanted)) {
            return wanted;
        }
        let mut best: Option<(f64, SmithayPoint<f64, Logical>)> = None;
        for entry in &self.outputs {
            let rect = entry.rect;
            let x = wanted.x.clamp(
                f64::from(rect.x),
                f64::from(rect.x + i32::try_from(rect.width).unwrap_or(i32::MAX) - 1),
            );
            let y = wanted.y.clamp(
                f64::from(rect.y),
                f64::from(rect.y + i32::try_from(rect.height).unwrap_or(i32::MAX) - 1),
            );
            let distance = (x - wanted.x).powi(2) + (y - wanted.y).powi(2);
            if best.is_none_or(|(best_distance, _)| distance < best_distance) {
                best = Some((distance, SmithayPoint::from((x, y))));
            }
        }
        best.map_or(self.pointer_position, |(_, position)| position)
    }

    /// Drops the pointer's focus, so a covered client cannot receive a button.
    pub(crate) fn clear_pointer_focus(&mut self) {
        let serial = SERIAL_COUNTER.next_serial();
        let position = self.pointer_position;
        let time = InputTime::now();
        let pointer = self.pointer.clone();
        pointer.motion(
            self,
            None,
            &MotionEvent {
                location: position,
                serial,
                time,
            },
        );
        pointer.frame(self);
        self.update_pointer_constraints();
    }

    /// The surface of the window the window manager has focused.
    pub(crate) fn focused_window_surface(&self) -> Option<WlSurface> {
        let window = self.focus?;
        self.windows.get(&window).and_then(|entry| entry.surface.wl_surface())
    }

    /// The identity of a `wl_output` global this session created.
    pub(crate) fn output_id_of(&self, output: &Output) -> Option<OutputId> {
        self.outputs
            .iter()
            .find(|entry| entry.output == *output)
            .map(|entry| entry.backend)
    }

    /// The logical rectangle an output occupies.
    pub(crate) fn output_rect(&self, output: OutputId) -> Option<Rect> {
        self.outputs
            .iter()
            .find(|entry| entry.backend == output)
            .map(|entry| entry.rect)
    }

    /// The scale an output composes at, as the backend reported it.
    ///
    /// A capture buffer is in physical pixels and every rectangle this crate keeps is
    /// logical, so the capture path needs the factor that converts one to the other.
    pub(crate) fn output_scale(&self, output: OutputId) -> Option<f64> {
        self.outputs
            .iter()
            .find(|entry| entry.backend == output)
            .map(|entry| entry.output.current_scale().fractional_scale())
    }

    /// How many pixels of the frame the display shows make one logical pixel of `output`: the user's scale, without the
    /// supersample factor.
    pub(crate) fn display_scale(&self, output: OutputId) -> Option<f64> {
        self.outputs
            .iter()
            .find(|entry| entry.backend == output)
            .map(|entry| entry.scale.as_f64())
    }

    /// The size of the frame the display shows for `output`: its mode, turned as it is.
    pub(crate) fn display_extent(&self, output: OutputId) -> Option<gnoblin_types::Size> {
        self.outputs.iter().find(|entry| entry.backend == output).map(|entry| {
            entry
                .mode
                .logical_size(entry.orientation, gnoblin_types::Scale::IDENTITY)
        })
    }

    /// Whether `output` composes more pixels than its mode has.
    pub(crate) fn output_supersampled(&self, output: OutputId) -> bool {
        self.outputs
            .iter()
            .find(|entry| entry.backend == output)
            .is_some_and(|entry| !entry.supersample.is_identity())
    }

    /// The output whose rectangle contains a global position.
    pub(crate) fn output_under(&self, position: SmithayPoint<f64, Logical>) -> Option<OutputId> {
        self.outputs
            .iter()
            .find(|entry| {
                let rect = entry.rect;
                position.x >= f64::from(rect.x)
                    && position.y >= f64::from(rect.y)
                    && position.x < rect.right() as f64
                    && position.y < rect.bottom() as f64
            })
            .map(|entry| entry.backend)
    }

    /// A client created a toplevel.
    pub(crate) fn toplevel_created(&mut self, surface: ToplevelSurface) {
        if self
            .windows
            .values()
            .any(|entry| entry.surface.wl_surface().as_ref() == Some(surface.wl_surface()))
        {
            return;
        }
        let window = WindowId::new(u64::from(self.next_window));
        self.next_window = self.next_window.saturating_add(1);
        let wl_surface = surface.wl_surface().clone();
        self.windows.insert(
            window,
            WindowEntry {
                surface: Managed::Wayland(surface),
                mapped: false,
                app_id: String::new(),
                title: String::new(),
                icon_name: None,
                icon_buffer_count: 0,
                decoration_asked: None,
                xdg_decoration: false,
                tag: None,
                popup_parent: None,
                mapped_ack: None,
                asked_before_node: Vec::new(),
            },
        );
        // The window is placed now and takes focus when it first maps; the activation is decided from
        // `toplevel_committed` for that reason.
        let opened = self.with_seat(|wm, seat| {
            let open = Open {
                id: window,
                kind: WindowKind::Normal,
                transient_for: None,
                requested: None,
            };
            wm.open(open, seat)
        });
        // The scene learns the window before the decision is applied, so the initial configure's geometry has a
        // window to place. A window the record refused has no geometry: it is inserted at the empty rectangle and
        // stays unmanaged.
        let geometry = self.wm.window(window).map_or(Rect::EMPTY, |managed| managed.geometry);
        self.composer.insert_window(window, geometry);
        match opened {
            Ok(effects) => self.apply_decided(effects),
            Err(refusal) => log::debug!(area = "window", %window, ?refusal, "the window is left unmanaged"),
        }
        // A KDE decoration object made for this surface before it had a toplevel asks for its mode now.
        gnoblin_wayland_protocols::org_kde_kwin_server_decoration::toplevel_created(self, &wl_surface);
        gnoblin_wayland_protocols::org_kde_kwin_appmenu::toplevel_created(self, &wl_surface);
        log::debug!(area = "window", %window, surface = ?wl_surface.id(), "opened");
        self.publish();
    }

    /// A toplevel is gone, whether the client destroyed it or disconnected.
    pub(crate) fn toplevel_destroyed(&mut self, surface: &ToplevelSurface) {
        let Some(window) = self.window_of(surface.wl_surface()) else {
            return;
        };
        if let Some(entry) = self.windows.remove(&window) {
            if let Some(wl_surface) = entry.surface.wl_surface() {
                for output in &self.outputs {
                    output.output.leave(&wl_surface);
                }
                // A constraint the window's client held cannot outlive the surface it
                // was created for.
                self.constraint_tables.held.retain(|held| held.surface != wl_surface);
                // A touch point on the window cannot outlive it: its client is told the point lifted.
                self.end_touches_on(&wl_surface);
                log::debug!(area = "window", %window, surface = ?wl_surface.id(), "closed");
            }
            // The window fades out from the picture its buffer holds now, before the
            // client can free that buffer.
            self.composer.close_window(window);
        }
        self.release_window(window);
        self.window_closed(window);
        self.publish();
    }

    /// What a window's closing ends, whatever protocol it arrived on: the layout a window
    /// remembered goes with it, so a recycled identity cannot inherit another window's source;
    /// the sessions that captured it end, so nothing serves the pixels of a window that is no
    /// longer on screen and each client hears `stopped`.
    pub(crate) fn release_window(&mut self, window: WindowId) {
        self.forget_layout(window);
        self.capture.window_closed(window);
    }

    /// A toplevel committed: record its title, application id and buffer.
    ///
    /// An X11 window's `wl_surface` also reaches this commit hook, because the compositor
    /// hook runs for every surface; it has no `xdg_toplevel` attributes, so its commit takes
    /// [`State::x11_committed`] instead.
    pub(crate) fn toplevel_committed(&mut self, surface: &WlSurface, drew: bool) {
        let Some(window) = self.window_of(surface) else {
            return;
        };
        if self
            .windows
            .get(&window)
            .is_some_and(|entry| entry.surface.toplevel().is_none())
        {
            self.x11_committed(window, surface);
            return;
        }
        let (app_id, title) = with_states(surface, |states| {
            let attributes = states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .expect("a toplevel always has its attributes")
                .lock()
                .expect("the attributes lock is never poisoned");
            (
                attributes.app_id.clone().unwrap_or_default(),
                attributes.title.clone().unwrap_or_default(),
            )
        });
        // The node's read-only texts follow the client's title and app id: each change is a
        // tree `set` at the next frame, and an unchanged pair publishes nothing.
        self.composer.set_window_text(window, &title, &app_id);
        self.publish_window_state(window);
        let mut newly_mapped = false;
        let mut mapping_changed = None;
        let mut initial_configure = None;
        if let Some(entry) = self.windows.get_mut(&window) {
            entry.app_id = app_id;
            entry.title = title;
            let mapped = has_buffer(surface);
            newly_mapped = mapped && !entry.mapped;
            if let Some(toplevel) = entry.surface.toplevel() {
                if mapped != entry.mapped {
                    mapping_changed = Some((toplevel.clone(), mapped));
                }
                if !toplevel.is_initial_configure_sent() {
                    initial_configure = Some(toplevel.clone());
                }
                if newly_mapped {
                    entry.mapped_ack =
                        toplevel.with_cached_state(|state| state.last_acked.as_ref().map(|acked| acked.serial));
                }
            }
            entry.mapped = mapped;
        }
        // The icon and tag are read from the surface on each commit: a client sets them
        // as cached surface state, so the commit is where a change becomes visible.
        let (icon_name, icon_buffer_count, tag) = with_states(surface, |states| {
            let mut icon = states.cached_state.get::<ToplevelIconCachedState>();
            let icon = icon.current();
            let tag = states
                .data_map
                .get::<XdgToplevelTagSurfaceData>()
                .and_then(|data| data.tag())
                .map(|tag| tag.to_string());
            (icon.icon_name().map(str::to_owned), icon.buffers().len(), tag)
        });
        if let Some(entry) = self.windows.get_mut(&window) {
            entry.icon_name = icon_name;
            entry.icon_buffer_count = icon_buffer_count;
            entry.tag = tag;
        }
        self.sync_window_role(window);
        if let Some(surface) = initial_configure {
            // The client's first commit is answered with the initial configure, carrying whatever the window manager
            // wrote to the pending state. A toplevel that unmapped is configured afresh too, and its decoration
            // answer goes in again: Smithay's reset dropped it.
            self.pend_decoration(window);
            // Its bounds are the area of the output the record put it on (what a plugin published for it, else the whole
            // output), whoever places it: a plugin places a window from its node, after this configure, and with no bounds
            // GTK 4 restored a saved size larger than the output (gnome-text-editor at 1714 by 1304 on a 1278 by 706
            // output). A tiled window's bounds, which the plugin's node already wrote, stand.
            let bounds = self
                .area_of(window)
                .map(|area| SmithaySize::from((area.width as i32, area.height as i32)));
            surface.with_pending_state(|pending| {
                if pending.bounds.is_none() {
                    pending.bounds = bounds;
                }
            });
            crate::extension::send_configure(&surface);
            log::debug!(area = "window", %window, "the initial configure was sent");
        }
        let unmapped = matches!(mapping_changed, Some((_, false)));
        if let Some((toplevel, mapped)) = mapping_changed {
            self.follow_mapping(&toplevel, mapped);
        }
        if newly_mapped {
            log::debug!(area = "window", %window, "the first buffer was committed");
            // A window that maps again on the node it kept while it faded out takes back the keyboard it left at the unmap,
            // unless the focus moved meanwhile. One whose node went is a new window to the plugins, whose focus policy answers it.
            if self.composer.window_node(window).is_some() {
                self.focus_window_with_new_surface(window);
            }
            // Whether a new window takes the focus is the window-manager provider's answer, asked with the default policy
            // (`prevent`: it takes the focus when nothing has it or it is a dialog of the focused window). With no plugin
            // the provider is `NullWm`, which focuses nothing. A plugin that holds the tree decides in its own
            // `Window:on_ready` (std's focus policy, `window-state { focus-new-windows }`) and the provider's effects are
            // not applied.
            let effects = self.with_seat(|wm, seat| {
                if wm.may_take_focus(window, NewWindowFocus::Prevent, seat) {
                    wm.activate(window, true, seat)
                } else {
                    Vec::new()
                }
            });
            self.apply_decided(effects);
        }
        // Before the content, so a window's node is created already where its geometry puts it.
        self.follow_window_geometry(window, surface);
        self.sync_content(window, surface);
        if let Some(toplevel) = self.toplevel_of(window) {
            // The least and most size the client stated, as of this commit; an xdg toplevel states no base and no step.
            let (min, max) = with_states(surface, |states| {
                let mut cached = states
                    .cached_state
                    .get::<smithay::wayland::shell::xdg::SurfaceCachedState>();
                let current = cached.current();
                (current.min_size, current.max_size)
            });
            let hints = [min.w, min.h, max.w, max.h, 0, 0, 0, 0].map(|hint| f64::from(hint.max(0)));
            self.composer.set_window_size_hints(window, hints);
            // A client that answered the newest configure drew its own size, which a terminal rounds down to whole character
            // cells, or keeps with a commit that attaches no buffer: the node takes it, whatever size the plugin wrote. Only a
            // commit of the window's own surface says what size it drew: a client may acknowledge a configure and commit a
            // subsurface while its own surface still shows the old picture, and the node keeps the size the plugin wrote until the
            // window's surface commits. Taken, the old size would be sent back to the client as its maximised size by the next
            // configure, which it would then draw.
            if self.composer.holder_attached() && drew && answered_newest_configure(&toplevel) {
                self.composer.follow_client_size(window);
                // The size it drew for the newest configure is the one it is asked for from now on.
                self.composer.set_window_asked_size(window);
                // In the same frame, the window is placed so a resize's held edge stays for the size it drew. A client that has
                // answered a configure that named a size redraws for one, which is what holding the edge before it answers is for.
                // So does one that answered a configure sent after it mapped that left the size to it (the configure a new window's
                // hold ends with, when the plugins kept the size the client chose): it drew the size it was left.
                let mapped_ack = self.windows.get(&window).and_then(|entry| entry.mapped_ack);
                let sized = toplevel.with_cached_state(|state| {
                    state.last_acked.as_ref().is_some_and(|acked| match acked.state.size {
                        Some(size) => size.w > 0 && size.h > 0,
                        None => mapped_ack.is_some_and(|mapped| mapped != acked.serial),
                    })
                });
                self.composer.place_held_edges(window, sized);
            } else {
                // A commit that answers an older configure (the plugin wrote the next size before the client drew the last)
                // leaves the node at the size the plugin wrote, but what it drew is shown in the next frame: it is drawn where
                // each held edge stays for it, or a resize from the left or top showed the far edge a cell away until the
                // client answered the newest configure.
                self.composer.draw_at_held_edges(window);
            }
        }
        if unmapped {
            self.window_unmapped(window);
        }
        self.publish();
        // The commit may have moved a subsurface, resized the surface or mapped it under a pointer that has not moved.
        self.refresh_pointer_focus();
    }

    /// Places and sizes a toplevel by the window geometry its client committed.
    ///
    /// The window geometry is the part of the surface the user sees as the window, without the shadow or border a client
    /// draws around it. The record's rectangle is that geometry, so the surface is drawn at the rectangle's origin less the
    /// geometry's offset into the surface: a window placed at a point has its geometry there, and a point inside it
    /// is the same point of the geometry whatever the shadow's width. A client that set no geometry has the whole
    /// surface as its window.
    ///
    /// While a floating window has no plugin and is not being resized, the record also takes its size: the initial configure
    /// suggested none, so the client chose.
    fn follow_window_geometry(&mut self, window: WindowId, surface: &WlSurface) {
        let geometry = xdg_geometry(surface);
        // The node is the window geometry: it takes the geometry's size, and the surface is drawn at the geometry's
        // origin inside it.
        self.composer.set_window_client_geometry(
            window,
            geometry.and_then(|geometry| {
                Some(Rect::new(
                    geometry.loc.x,
                    geometry.loc.y,
                    u32::try_from(geometry.size.w).ok()?,
                    u32::try_from(geometry.size.h).ok()?,
                ))
            }),
        );
        // A subsurface can reach past the surface it hangs from, and the pointer and touch reach it there too.
        let tree = bbox_from_surface_tree(surface, (0, 0));
        let extent = (tree.size.w > 0 && tree.size.h > 0)
            .then(|| Rect::new(tree.loc.x, tree.loc.y, tree.size.w as u32, tree.size.h as u32));
        self.composer.set_window_hit_extent(window, extent);
        if self.composer.holder_attached() || !has_buffer(surface) {
            return;
        }
        let Some((width, height)) = client_size(surface) else {
            return;
        };
        if self.wm.adopt_size(window, gnoblin_types::Size::new(width, height))
            && let Some(managed) = self.wm.window(window)
        {
            self.composer.place_window(window, managed.geometry);
        }
    }

    /// Records what a window's client last committed into the scene.
    ///
    /// The buffer and its view come from Smithay's renderer surface state rather than
    /// from `SurfaceAttributes`: `on_commit_buffer_handler` takes the buffer out of the
    /// attributes when it applies a commit, so the renderer's copy is the only one that
    /// still knows what the client drew.
    pub(crate) fn sync_content(&mut self, window: WindowId, surface: &WlSurface) {
        let factor = gnoblin_wayland_protocols::wp_alpha_modifier_v1::committed_factor(surface);
        self.composer.set_window_surface_alpha(window, factor);
        match committed_content(surface) {
            Some((buffer, content)) => {
                // The scene holds the handle; Smithay keeps the object alive for as long as a
                // frame can read it.
                let damage = committed_damage(surface);
                let source = crate::glue::wp_color_representation_v1::source_of(surface, buffer);
                let wants_frame = Self::frame_callbacks_pending(surface);
                self.composer
                    .commit_window(window, content, source, &damage, wants_frame);
                // What the commit changed may lie off every output: no frame follows it, so its callback is answered at
                // the end of the iteration, as a popup's is.
                if wants_frame && !self.composer.damage_pending() {
                    self.callbacks_due = true;
                }
                // The region's rectangles are clipped to the surface just committed, so they go with its content.
                let region = crate::glue::ext_background_effect_v1::published_blur_region(surface);
                self.composer.set_window_blur_region(window, region);
            }
            None => {
                // An unmapped window fades its last picture out, or leaves at once when it has
                // none to show. The composer keeps it either way, for a later commit to reuse.
                self.composer.unmap_window(window);
            }
        }
    }

    /// The workspaces the object graph publishes: the ones the desktop that holds the tree names on the main seat
    /// (`desktop_workspaces`), in its order, each with the output `shown_workspaces` says shows it, and active as a client of
    /// `ext-workspace-v1` is told (`active_workspace`). While it names none there is none: the compositor keeps no workspace.
    fn observed_workspaces(&mut self) -> Vec<crate::observation::ObservedWorkspace> {
        let listed = self.composer.desktop_workspaces();
        let shown = self.composer.shown_workspaces();
        let output_of = |id: &str| {
            shown
                .iter()
                .filter_map(|item| item.split_once(':'))
                .find_map(|(connector, shown)| (shown == id).then(|| connector.to_owned()))
                .unwrap_or_default()
        };
        let listings = gnoblin_wayland_protocols::ext_workspace_v1::workspaces_of(
            &listed,
            self.composer.active_workspace().as_deref(),
        );
        let mut seen = HashSet::new();
        let mut workspaces = Vec::with_capacity(listings.len());
        for listing in listings {
            // The desktop lists each id once; a repeat would be a second object for the same workspace.
            if !seen.insert(listing.id.clone()) {
                continue;
            }
            let next = WORKSPACE_ID_FLOOR
                .saturating_add(1)
                .saturating_add(u64::try_from(self.workspace_ids.len()).unwrap_or(u64::MAX));
            let id = *self
                .workspace_ids
                .entry(listing.id.clone())
                .or_insert(WorkspaceId::new(next));
            workspaces.push(crate::observation::ObservedWorkspace {
                id,
                output: output_of(&listing.id),
                desktop_id: listing.id,
                name: listing.name,
                active: listing.active,
            });
        }
        workspaces
    }

    /// Every output with the properties the `output` object publishes.
    ///
    /// The backend reports no EDID, so `make` and `model` stay empty. `transform` is the orientation the backend drives
    /// the output at, as its index in [`gnoblin_types::Orientation::ALL`] (Mutter's and `wl_output`'s numbering).
    fn observed_outputs(&self) -> Vec<crate::observation::ObservedOutput> {
        self.outputs
            .iter()
            .map(|entry| {
                let name = entry.output.name();
                let mode = observed_mode(entry.mode);
                crate::observation::ObservedOutput {
                    id: entry.backend,
                    make: String::new(),
                    model: String::new(),
                    modes: vec![mode.clone()],
                    mode,
                    scale: entry.scale,
                    supersample: entry.supersample,
                    transform: gnoblin_types::Orientation::ALL
                        .iter()
                        .position(|orientation| *orientation == entry.orientation)
                        .and_then(|index| u32::try_from(index).ok())
                        .unwrap_or(0),
                    primary: entry.primary,
                    enabled: true,
                    rect: entry.rect,
                    hdr: entry.hdr.is_some(),
                    hdr_refused: entry.hdr_refused.clone(),
                    frames: self.published_frames(entry.backend),
                    renderer: self.renderers.get(&entry.backend).cloned().unwrap_or_default(),
                    memory: self.composer.output_memory(entry.backend),
                    name,
                }
            })
            .collect()
    }

    /// What is known about the process behind a window's client. `None` when no such
    /// window exists.
    pub(crate) fn window_process(&self, window: WindowId) -> Option<crate::WindowProcess> {
        let entry = self.windows.get(&window)?;
        // An X11 window has no Wayland client, so there is no process to name.
        let Some(toplevel) = entry.surface.toplevel() else {
            return Some(crate::WindowProcess::Unknown);
        };
        let Some(client) = toplevel.wl_surface().client() else {
            return Some(crate::WindowProcess::Disconnected);
        };
        let identity = client
            .get_data::<crate::glue::ClientState>()
            .and_then(|data| data.process.get().copied());
        Some(match identity {
            Some(identity) => crate::WindowProcess::Connected(identity),
            None => crate::WindowProcess::Unknown,
        })
    }

    /// The process a control request acts on: what [`State::window_process`] reports, unless the session names one
    /// (`Config::window_process_override`, which a test uses to name its victim), which then stands in for it while
    /// the window exists.
    pub(crate) fn window_process_for_control(&self, window: WindowId) -> Option<crate::WindowProcess> {
        match (self.window_process(window), self.window_process_override) {
            (Some(_), Some(named)) => Some(named),
            (process, _) => process,
        }
    }

    /// The matrix a window's node is drawn with and its projected bounds, or `None` when it
    /// is not drawn.
    pub(crate) fn drawn_node(&self, window: WindowId) -> Option<(Mat4, Rect)> {
        Some((
            self.composer.window_matrix(window)?,
            self.composer.window_projected_bounds(window)?,
        ))
    }

    /// Publishes the reduced-motion setting on the main seat. Startup and a reduced-motion change call this.
    pub(crate) fn publish_seat_motion(&mut self) {
        self.composer.publish_main_seat_motion();
    }

    /// Sets whether property changes land at once, see [`Composer::set_reduced_motion`], and
    /// republishes the main seat's `reduced_motion` for the stock plugin to read.
    pub(crate) fn set_reduced_motion(&mut self, reduced: bool) {
        self.composer.set_reduced_motion(reduced);
        self.publish_seat_motion();
    }

    /// Applies the accepted check-alive timeout: how long a client may leave a ping unanswered; zero stops the pings.
    pub(crate) fn set_check_alive_timeout(&mut self, check_alive_timeout: std::time::Duration) {
        self.liveness.set_timeout(check_alive_timeout);
    }

    /// Advances the window animations by the real time one loop turn took.
    pub(crate) fn advance_motion(&mut self, elapsed_ms: u32) {
        self.composer.advance_motion_from_turn(elapsed_ms);
    }

    /// Advances the session clock.
    pub(crate) fn tick_clock(&mut self, milliseconds: u64) {
        self.advance_clock(milliseconds);
    }

    /// Feeds a window's role to the record when it changed.
    ///
    /// The parent a client names through `xdg-foreign` or `set_parent`, and the dialog
    /// hint `xdg-dialog` sets, are both kept by smithay on the toplevel's role. The
    /// record learns them only when they differ from what it holds, so an unchanged
    /// commit does nothing.
    pub(crate) fn sync_window_role(&mut self, window: WindowId) {
        let Some(toplevel) = self.windows.get(&window).and_then(|entry| entry.surface.toplevel()) else {
            return;
        };
        let parent = toplevel.parent();
        let hint = with_states(toplevel.wl_surface(), |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .map(|data| data.lock().expect("the attributes lock is never poisoned").dialog_hint)
                .unwrap_or_default()
        });
        let transient_for = parent.as_ref().and_then(|parent| self.window_of(parent));
        // The plugin reads the relation as the node's `parent_window`, so it can centre a dialog in its parent and
        // move the two together; the record below keeps it for the window manager's own policy.
        self.composer.set_window_parent(window, transient_for);
        // xdg_toplevel.set_parent makes a window transient, so any parented toplevel is a
        // dialog unless it asked to be modal; a parentless toplevel is normal whatever hint it sent.
        let kind = match (transient_for, hint) {
            (Some(_), ToplevelDialogHint::Modal) => WindowKind::Modal,
            (Some(_), _) => WindowKind::Dialog,
            (None, _) => WindowKind::Normal,
        };
        self.composer.set_window_kind(window, kind.name());
        let Some(current) = self.wm.window(window) else {
            return;
        };
        if current.kind == kind && current.transient_for == transient_for {
            return;
        }
        let effects = self.with_seat(|wm, seat| wm.set_role(window, kind, transient_for, seat));
        self.apply_decided(effects);
        self.publish();
    }

    /// The policy identity of the window owning a surface.
    pub(crate) fn window_of(&self, surface: &WlSurface) -> Option<WindowId> {
        self.windows
            .iter()
            .find(|(_, entry)| entry.surface.wl_surface().as_ref() == Some(surface))
            .map(|(window, _)| *window)
    }

    /// The window an xdg-foreign handle names: the window owning the exported surface.
    /// `None` for a handle never minted, revoked, or whose surface has gone, and also when
    /// the surface has no window (for example it was never mapped as a toplevel).
    pub(crate) fn exported_window(&self, handle: &str) -> Option<WindowId> {
        let surface = self.xdg_foreign.exported_surface(handle)?;
        self.window_of(surface)
    }

    /// Routes a client's window request to the plugin as an event on the window's node, when the plugin host holds the
    /// tree and the session is not locked: the plugin is the policy authority. Without a plugin nothing answers the
    /// request. A `move` or `resize` asked for while the client's press holds the pointer starts the plugin's drag of the
    /// window, which the frames then treat as a drag ([`State::pointer_dragging`]), and carries where that press went
    /// down: a client asks for a move only once the pointer has left its drag threshold (GTK's is 8 px), and a drag
    /// started from where the pointer is then would leave the window that far behind it for the whole drag. The press is the
    /// drag's from then on, so the client is told the pointer left, and the pointer shows `cursor` until the release
    /// (`crate::request_drag`). A resize carries the side or corner the client named.
    pub(crate) fn request_to_plugin(&mut self, surface: &WlSurface, request: TreeRequest, cursor: CursorIcon) {
        if let Some(window) = self.window_of(surface) {
            self.window_request_to_plugin(window, request, cursor);
        }
    }

    /// [`State::request_to_plugin`] for a window named by its policy identity: an X11 window's requests
    /// (`_NET_WM_MOVERESIZE`, `crate::xwayland`) take the same path as an `xdg_toplevel`'s.
    pub(crate) fn window_request_to_plugin(&mut self, window: WindowId, request: TreeRequest, cursor: CursorIcon) {
        let Some(node) = self.plugin_decides_for(window) else {
            return;
        };
        let press = matches!(request, TreeRequest::Move | TreeRequest::Resize(_))
            .then(|| {
                self.pointer
                    .with_grab(|serial, grab| (serial, grab.start_data().clone()))
            })
            .flatten();
        match press {
            Some((serial, press)) => {
                self.tree
                    .drag_request(node, request, (press.location.x, press.location.y), press.button);
                self.hold_pointer_for_request_drag(serial, press, cursor);
            }
            None => self.tree.event(node, request),
        }
    }

    /// The window's node, when the plugin decides for the window ([`State::decider`]). `None` when the provider acts
    /// instead.
    fn plugin_decides_for(&self, window: WindowId) -> Option<NodeId> {
        if self.decider(window) != Decider::Plugin {
            return None;
        }
        self.composer.window_node(window)
    }

    /// Records a window's app id that changed from a path that is not the toplevel's own commit, and republishes
    /// the node's texts, so the plugin's rules read the new one.
    pub(crate) fn window_app_id_set(&mut self, window: WindowId, app_id: &str) -> bool {
        if self.wm.window(window).is_none() {
            return false;
        }
        let Some(entry) = self.windows.get_mut(&window) else {
            return false;
        };
        entry.app_id = app_id.to_owned();
        let title = entry.title.clone();
        self.composer.set_window_text(window, &title, app_id);
        self.publish();
        true
    }

    /// Publishes a window's focus and window-manager state to its node in the tree. Focus is
    /// read from the keyboard, so the caller only names the window. While the plugin host holds the tree
    /// the node's own `fullscreen`, `maximised` and `minimised` are published back unchanged: they are
    /// the plugin's to write.
    pub(crate) fn publish_window_state(&mut self, window: WindowId) {
        let Some(state) = self.window_flags(window) else {
            return;
        };
        let focused = self.keyboard_focus_window() == Some(window);
        self.composer
            .set_window_state(window, [focused, state.fullscreen, state.maximised, state.minimised]);
    }

    /// Dispatches every pending client request.
    ///
    /// The display is taken out for the call so the dispatcher can be handed
    /// `&mut State` at the same time: see the field's documentation.
    ///
    /// # Errors
    ///
    /// Any error the Wayland backend reports. A protocol error raised by a client
    /// is not one of them — it is reported on that client's connection and this
    /// call still succeeds, which is what keeps one bad client from ending the
    /// session.
    pub(crate) fn dispatch(&mut self) -> std::io::Result<usize> {
        // The turn advances before the dispatch, so every event of one turn reads the
        // same reading: the protocol side's clock, never a wall clock.
        self.turn = self.turn.saturating_add(1);
        let Some(mut display) = self.take_display() else {
            return Ok(0);
        };
        let result = display.dispatch_clients(self);
        self.restore_display(display);
        // A dispatch is the only place a text input can appear, so this is where one that
        // arrived on an already-focused surface is told it has focus.
        gnoblin_wayland_protocols::zwp_text_input_v3::announce_new_text_inputs(self);
        // `wp_image_description_info_v1` is answered after the dispatch that made it: its last event destroys it.
        gnoblin_wayland_protocols::wp_color_management_v1::ColorManagementExt::send_color_information(self);
        result
    }

    /// Writes every queued event to its client.
    pub(crate) fn flush(&mut self) {
        let Some(mut display) = self.take_display() else {
            return;
        };
        let result = display.flush_clients();
        self.restore_display(display);
        if let Err(error) = result {
            log::warn!(%error, "flushing a client failed");
        }
    }

    /// Hands the tree the compositor's own changes since they were last handed over (the seat's pointer, the screens),
    /// so the next drain announces them ahead of the plugin's changes and of the events they go with.
    fn record_compositor_changes(&mut self) {
        for change in self.composer.take_tree_changes() {
            self.tree.record(change);
        }
    }

    /// Publishes the compositor's own changes made since the frame's drain (`TreeFrame::publish_compositor`).
    pub(crate) fn publish_tree_changes(&mut self) {
        self.record_compositor_changes();
        let tree = &mut self.tree;
        self.composer.with_scene(|scene| tree.publish_compositor(scene));
    }

    /// Applies the plugin's queued transactions to the scene, publishes the frame's batch, and sends the replies once the
    /// work they promise is done.
    ///
    /// The composer's own changes since the last drain go to the tree first. They are in the scene already, so a read in
    /// this drain (an attach's snapshot) holds them, and a later batch that announced them would tell that holder of them
    /// twice. They also lead the batch ahead of the events queued with them (a virtual pointer's motion that a wait for
    /// the clients took), so the plugin never hears a motion before the seat's pointer has moved there.
    fn drain_tree(&mut self) {
        self.record_compositor_changes();
        let tree = &mut self.tree;
        let held = self.composer.with_scene(|scene| tree.drain_held(scene, Instant::now));
        // A resize the plugin runs from a toplevel's left or top side, which it names in `resize_edges`, holds the right or
        // bottom edge where its latest write of the rectangle puts it (`Composer::hold_resize_edges`). An X11 window is left
        // out: the X server places it, from the geometry it is told.
        let written: Vec<(WindowId, Vec<String>)> = self
            .tree
            .take_window_rects()
            .into_iter()
            .filter_map(|(node, edges)| Some((self.composer.window_of_node(node)?, edges)))
            .filter(|(window, _)| self.toplevel_of(*window).is_some())
            .collect();
        self.composer.hold_resize_edges(&written);
        // A window's frame parts the transactions wrote belong to the size they left its node at, whatever size a
        // client's commit gives the node before the frame is drawn.
        self.composer.note_frame_part_writes();
        // The windows the plugin placed in these transactions.
        let placed = self.tree.take_placed();
        self.composer.release_placed(&placed);
        // The pins the plugin wrote are worked out for the frame that draws these transactions.
        let pins = self.tree.take_pin_writes();
        self.composer.note_pin_writes(&pins);
        // The plugin's timed writes play as tracks, or land at once under reduced motion.
        let motion = self.tree.take_motion();
        self.composer.apply_plugin_motion(motion);
        // The client next draws the size the plugin wrote, whatever older size it draws meanwhile. For a timed write that is the
        // size the write ends at, which the motion has not reached.
        for node in self.tree.take_window_sizes() {
            if let Some(window) = self.composer.window_of_node(node) {
                self.composer.set_window_asked_size(window);
            }
        }
        // What those writes ended (a track a plain write took, a write that landed at once) rides the next batch.
        for end in self.composer.take_plugin_track_ends() {
            self.tree.track_ended(end);
        }
        // A `secure` the plugin wrote on a window's node marks the window for capture.
        self.composer.follow_plugin_secure();
        // A capture whose target now holds secure content ends before the frame's replies go out, so a mark is
        // acknowledged only once the streams it cut have ended.
        let newly = self.composer.take_newly_secure();
        if !newly.is_empty() {
            let composer = &self.composer;
            self.capture.stop_targets_reaching(|target| match target {
                gnoblin_capture::Target::Output(output) => composer.reaches_output(output, &newly),
                gnoblin_capture::Target::Window(window) => composer
                    .window_node(window)
                    .is_some_and(|root| composer.reaches(root, &newly)),
                gnoblin_capture::Target::View(view) => composer.reaches(view, &newly),
            });
        }
        held.send();
    }

    /// Whether the pointer is in a drag the plugin follows: a claimed pointer chord is held, a button pressed on one of
    /// the plugin's nodes is held, the plugin grabs the pointer, or the press a client asked to move or resize its window
    /// with is held.
    fn pointer_dragging(&self) -> bool {
        !self.keyboard_tables.captures.is_empty()
            || self.plugin_grab.is_some()
            || self.pointer_grabbed()
            || self.request_drag_holds_pointer()
    }

    /// Waits for the plugin's answer to the drag motion the frame's drain published, and applies it in this frame.
    ///
    /// The plugin hears the motion in the batch the drain publishes, and keeps one transaction in flight, so its
    /// answer can only follow the replies the drain sent. Without the wait that answer lands in the next frame's drain,
    /// and a window the plugin moves or resizes trails the pointer by a frame. The wait happens only when a backend
    /// draws this frame, and only while the plugin answers in time ([`DragAnswer`]): a drag the plugin does not answer
    /// costs one wait, and a plugin too slow for the wait costs one wait per drag.
    fn await_drag_answer(&mut self) {
        if !self.pointer_dragging() {
            self.drag_answer = DragAnswer::Prompt;
            return;
        }
        let answered = self.tree.drained_submissions();
        self.drag_answer = match self.drag_answer {
            DragAnswer::Missed if self.frame_due && answered => DragAnswer::Slow,
            DragAnswer::Missed if self.frame_due => DragAnswer::Quiet,
            DragAnswer::Quiet if answered => DragAnswer::Prompt,
            unchanged => unchanged,
        };
        if !self.frame_due || self.drag_answer != DragAnswer::Prompt || !self.tree.published_motion() {
            return;
        }
        if self.tree.await_submission(DRAG_ANSWER_WAIT) {
            self.drain_tree();
        } else {
            self.drag_answer = DragAnswer::Missed;
            log::debug!(
                area = "tree",
                wait_ms = DRAG_ANSWER_WAIT.as_millis(),
                "the plugin did not answer a drag's motion in time; the frame is drawn without its answer"
            );
        }
    }

    /// Waits for the clients sent a configure since the last drawn frame to commit it, so the frame draws the size the
    /// plugin wrote with the content at that size, and the edge of a resized window keeps up with the pointer.
    ///
    /// The configures were flushed before. A turn whose frame is not drawn (a nested parent that has not finished the
    /// last one) keeps the configures it sent for the frame that is. Most clients (foot, GTK) draw for a configure only
    /// when a frame callback tells them to, so the callbacks waiting so far go out before the wait; without them such a
    /// client cannot commit in time. That answer is not the frame's: the commit the wait takes comes with the callback
    /// for the client's next frame, and a window whose hold ends in the frame's waits was skipped, so the frame answers
    /// again when it is described ([`Host::frame`]), as a frame that waited for nothing does. The wait dispatches the
    /// clients' requests as they arrive, until every configured window committed its configure (or a newer one) or
    /// [`COMMIT_WAIT`] passed; an X11 window has committed its configure once Xwayland commits its surface at the size
    /// it was sent. Only when a backend draws this frame. A window that misses the wait [`COMMIT_MISSES`]
    /// frames in a row is then waited for only once in [`COMMIT_SKIPS`] frames while the pointer stays in its drag, and
    /// a commit in time makes every frame wait for it again.
    fn await_configured_commits(&mut self) {
        if !self.pointer_dragging() {
            self.commit_misses.clear();
        }
        if !self.frame_due {
            return;
        }
        let mut waiting = std::mem::take(&mut self.configured);
        let skipping = &mut self.commit_misses;
        waiting.retain(|(window, configure)| {
            if !configure.alive() {
                return false;
            }
            let Some(misses) = skipping.get_mut(window).filter(|misses| **misses >= COMMIT_MISSES) else {
                return true;
            };
            *misses = misses.saturating_add(1);
            *misses >= COMMIT_MISSES.saturating_add(COMMIT_SKIPS)
        });
        let deadline = Instant::now() + COMMIT_WAIT;
        let mut answered = false;
        loop {
            let misses = &mut self.commit_misses;
            waiting.retain(|(window, configure)| {
                let committed = !configure.alive() || configure.committed();
                if committed {
                    misses.remove(window);
                }
                !committed
            });
            if waiting.is_empty() {
                return;
            }
            // A client that draws on its frame callback commits only once it has one: the callbacks waiting now go out,
            // once per wait.
            if !answered {
                answered = true;
                self.send_frame_callbacks_now(crate::frame::frame_time());
                self.flush();
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || !self.display_readable(left) {
                break;
            }
            if let Err(error) = self.dispatch() {
                log::warn!(%error, "dispatching the clients a frame waits for failed");
                break;
            }
        }
        for (window, ..) in waiting {
            // A miss of the frame that tried again starts the skipped frames over.
            let misses = self.commit_misses.entry(window).or_default();
            *misses = misses.saturating_add(1).min(COMMIT_MISSES);
            log::debug!(
                area = "toplevel",
                %window,
                wait_ms = COMMIT_WAIT.as_millis(),
                misses = *misses,
                "a client did not commit its configure in time; the frame is drawn without it"
            );
        }
    }

    /// Waits for the plugin's next transaction after a size it wrote went out as a configure, and applies it in this
    /// frame: the frame round the window, laid out for that size, is then drawn with the client's commit of it.
    ///
    /// The window calls and writes that transaction made are answered at once, as the frame's own drain's are, and go out
    /// before any client is read again. A size the plugin wrote in it is a newer one than the client was last told, and the client's
    /// commit of that last size (Xwayland commits whatever size its window was given) puts that size back on the node:
    /// answered only in the next frame, after that commit, the node told the client the older size and the plugin's
    /// was lost. A maximise motion, which writes a size every frame, then ended on a size it passed through.
    ///
    /// `since` is when the commit wait began; the two waits together last at most [`FRAME_PARTS_WAIT`]. Only when a
    /// backend draws this frame and a plugin holds the tree. A plugin that misses the wait [`FRAME_PARTS_MISSES`] frames
    /// in a row is then waited for only once in [`FRAME_PARTS_SKIPS`] frames while the pointer stays in its drag, and
    /// an answer in time makes every frame wait for it again.
    fn await_frame_parts(&mut self, resized: bool, since: Instant) {
        if !self.pointer_dragging() {
            self.frame_parts_misses = 0;
        }
        if !resized || !self.frame_due || !self.composer.holder_attached() {
            return;
        }
        if self.frame_parts_misses >= FRAME_PARTS_MISSES {
            self.frame_parts_misses = self.frame_parts_misses.saturating_add(1);
            if self.frame_parts_misses < FRAME_PARTS_MISSES.saturating_add(FRAME_PARTS_SKIPS) {
                return;
            }
        }
        if self
            .tree
            .await_submission(FRAME_PARTS_WAIT.saturating_sub(since.elapsed()))
        {
            self.frame_parts_misses = 0;
            self.drain_tree();
            let window_calls = self.tree.take_window_calls();
            let window_writes = self.tree.take_window_writes();
            if !window_calls.is_empty() || !window_writes.is_empty() {
                self.run_window_calls(window_calls);
                self.answer_window_writes(window_writes);
                self.flush();
            }
            // A focus the plugin wrote in this drain is followed now: the next frame publishes the compositor's own focus
            // before its drain, which would otherwise overwrite the write before anything read it.
            self.follow_plugin_seat_focus();
            // A size whose pictures this drain brought is sent now, so the frame draws it with them.
            if self.release_size_holds() {
                self.flush();
            }
            // A window whose hold this drain ended is sent the configure it kept, focus included.
            if self.send_held_configures() {
                self.flush();
            }
        } else {
            // A miss of the frame that tried again starts the skipped frames over.
            self.frame_parts_misses = self.frame_parts_misses.saturating_add(1).min(FRAME_PARTS_MISSES);
            log::debug!(
                area = "tree",
                wait_ms = FRAME_PARTS_WAIT.as_millis(),
                misses = self.frame_parts_misses,
                "the plugin sent nothing after a size it wrote in time; the frame is drawn with the frame it had"
            );
        }
    }

    /// A seat focus the plugin wrote in a drain moves the keyboard to that window. The compositor's own focus is published
    /// before the frame's drain, so it never reads back as the plugin's.
    fn follow_plugin_seat_focus(&mut self) {
        // The node that held the seat focus is gone, destroyed by the plugin or with it when the plugin stopped, and the plugin wrote
        // no focus of its own for it: the keyboard is the window's again, the one that had it before the node took it.
        if self.composer.plugin_focus_node_gone() && !self.composer.main_seat_focus_written_by_plugin() {
            self.composer.release_plugin_focus();
            let back = self.focus_before_plugin.take();
            if self.lock.state() == LockState::Unlocked {
                let target = back.and_then(|window| self.surface_of(window));
                self.focus = back.filter(|_| target.is_some());
                self.set_keyboard_focus(target);
            }
            return;
        }
        if !self.composer.main_seat_focus_written_by_plugin() {
            return;
        }
        let written = self.composer.main_seat_focus_window();
        if self.lock.state() == LockState::Unlocked {
            // The window the keyboard leaves for a plugin's node is the one it returns to: the first node of a run of them notes it.
            if written.is_none() {
                if !self.composer.plugin_holds_seat_focus() {
                    self.focus_before_plugin = self.focus;
                }
            } else {
                self.focus_before_plugin = None;
            }
            self.focus = written;
            // A plugin node holds the seat focus: the window keeps none, and the keys go to the plugin.
            if written.is_none() {
                self.composer.hold_seat_focus_for_plugin();
            }
            let target = written.and_then(|window| self.surface_of(window));
            self.set_keyboard_focus(target);
        } else {
            // A locked session's keyboard is the lock's (`refresh_lock_focus`): the plugin's lock screen takes the keys
            // through its own node, and an external locker's surface keeps the keyboard it was given. What the plugin
            // writes is the window focus the session comes back to. A window it names (a window that arrived under the
            // lock and took the focus) is the one that has the keyboard at the unlock; a node of its own (the lock
            // screen's entry) leaves the window that had the focus before the lock where it was, so an unlock through
            // the plugin's screen gives the keyboard back to the window that had it.
            match written {
                Some(window) => {
                    self.focus = Some(window);
                    self.composer.set_main_seat_focus(Some(window));
                }
                None => self.composer.hold_seat_focus_for_plugin(),
            }
        }
    }

    /// Whether a client request arrives on the display within `timeout`. A display that is taken, or a poll the kernel
    /// refuses, answers no, so the caller stops waiting.
    fn display_readable(&mut self, timeout: std::time::Duration) -> bool {
        use rustix::event::{Nsecs, PollFd, PollFlags, Secs, Timespec, poll};
        let Some(mut display) = self.take_display() else {
            return false;
        };
        let wait = Timespec {
            tv_sec: Secs::try_from(timeout.as_secs()).unwrap_or(Secs::MAX),
            tv_nsec: Nsecs::from(timeout.subsec_nanos()),
        };
        let readable = {
            let fd = display.backend().poll_fd();
            let mut fds = [PollFd::new(&fd, PollFlags::IN)];
            matches!(poll(&mut fds, Some(&wait)), Ok(ready) if ready > 0)
        };
        self.restore_display(display);
        readable
    }

    /// The rectangle a window is drawn at, for popup positioning and the observers: where the plugin that holds the
    /// tree put it, otherwise the record's. `None` when the window closed.
    pub(crate) fn geometry_of(&self, window: WindowId) -> Option<Rect> {
        let managed = self.wm.window(window)?;
        Some(if self.composer.holder_attached() {
            self.composer.window_frame(window).unwrap_or(managed.geometry)
        } else {
            managed.geometry
        })
    }

    /// Asks for a window's menu at an anchor, on behalf of a source, and publishes it.
    ///
    /// The request is numbered and kept in a bounded log, so a reader that publishes
    /// each request once can see it even after another arrives first. A window that
    /// has closed gets no request: there is no menu to open for it.
    pub(crate) fn request_window_menu(&mut self, window: WindowId, anchor: MenuAnchor, source: MenuSource) -> bool {
        if self.wm.window(window).is_none() {
            log::debug!(area = "menu", ?window, "a request for a closed window was dropped");
            return false;
        }
        // The plugin host draws the menu: it hears the request as an event on the window's node, with the
        // anchor, and no `menu_requested` signal goes out, so a second program subscribed to it does not open a
        // second menu over the plugin's.
        if let Some(node) = self.plugin_decides_for(window) {
            log::debug!(area = "menu", ?window, source = source.as_str(), "sent to the plugin");
            self.tree.menu(node, anchor.x(), anchor.y());
            return true;
        }
        self.menu_seq = self.menu_seq.saturating_add(1);
        let request = MenuRequest::new(window, self.menu_seq, anchor, source, &self.seat_name);
        log::debug!(
            area = "menu",
            ?window,
            seq = self.menu_seq,
            source = source.as_str(),
            "requested"
        );
        self.menu_requests.push_back(request);
        while self.menu_requests.len() > MENU_REQUESTS_KEPT {
            self.menu_requests.pop_front();
        }
        self.publish();
        true
    }

    /// The monitor rectangle of the output the window is on.
    pub(crate) fn monitor_of(&self, window: WindowId) -> Option<Rect> {
        let output = self.wm.window(window)?.output?;
        Some(self.wm.output(output)?.rect)
    }

    /// Fires the frame callback every mapped window is waiting for.
    ///
    /// A client asks for a callback with `wl_surface.frame` and gets exactly one answer
    /// per frame the compositor shows; anything that paces itself by that answer draws
    /// one frame and then waits for ever without it. That is every well-behaved client,
    /// and it is above all a nested session, whose whole output *is* one of these
    /// surfaces: without this call a session on the nested backend would show its first
    /// frame and then stall.
    ///
    /// A window the plugin paces ([`crate::frame_policy`]) is answered as its `frame_policy` says: a `hold` window is
    /// not, and a `throttle` window is answered once its interval has passed. A throttled window that is waiting
    /// arms a timer for the time it has left, because a frame is drawn only when something changed.
    ///
    /// An output that no display clocks (headless with no viewer) has its refresh for a clock: a pass that comes less than
    /// one period after the one that last answered waits for the rest of the period, and the whole pass, every window
    /// and layer surface in it, is answered then. The frame itself was drawn when it changed.
    pub(crate) fn send_frame_callbacks(&mut self, time: u32) {
        self.frame_pacer.begin_pass(|window| self.windows.contains_key(&window));
        // An output no display clocks answers once per refresh: a pass inside the period waits out what is left of it,
        // and the timer wakes the loop to run it again, since a still screen draws no frame to run it.
        if let Some(left) = self.frame_pacer.tick(self.frame_period, Instant::now()) {
            self.wait_for_frame_interval(left);
            return;
        }
        self.answer_frame_callbacks(time);
    }

    /// [`State::send_frame_callbacks`] off the output's clock, for the commit wait: the client it waits for draws on its
    /// callback and cannot commit without one. The answer starts the period the next pass waits out.
    pub(crate) fn send_frame_callbacks_now(&mut self, time: u32) {
        self.frame_pacer.begin_pass(|window| self.windows.contains_key(&window));
        self.frame_pacer.tick_forced(Instant::now());
        self.answer_frame_callbacks(time);
    }

    /// What the clocks of a pass allow: answers each window as its `frame_policy` says.
    fn answer_frame_callbacks(&mut self, time: u32) {
        let mut soonest: Option<u32> = None;
        // A covered session shows no window, so no window gets a callback: a client that
        // cannot see its frame must not render one. The owner's lock surfaces are the
        // only thing on screen while covered, so they always get theirs.
        if self.lock.state() == LockState::Unlocked {
            // A window is on screen if a monitor shows it, or a visible View shows its node.
            // The View set is computed once for the whole pass.
            let shown = self.composer.view_shown_nodes();
            for (window, entry) in &self.windows {
                // A window with no buffer has nothing on screen to have drawn, and Smithay's
                // own helper refuses those for the same reason.
                if !entry.mapped {
                    continue;
                }
                // A window held until the plugin places it is not on screen yet, so it has drawn nothing for its client.
                if self.composer.window_placing(*window) {
                    continue;
                }
                let on_monitor = self.wm.window(*window).is_some_and(|managed| managed.output.is_some());
                let in_view = self
                    .composer
                    .window_node(*window)
                    .is_some_and(|node| shown.contains(&node));
                if !on_monitor && !in_view {
                    continue;
                }
                let Some(surface) = entry.surface.wl_surface() else {
                    continue;
                };
                let policy = self.composer.window_frame_policy(*window);
                match self.frame_pacer.pace(*window, policy, time) {
                    Pacing::Now => Self::done_frame_callbacks(&surface, time),
                    Pacing::Held => {}
                    Pacing::After { ms } => {
                        if Self::frame_callbacks_pending(&surface) {
                            soonest = Some(soonest.map_or(ms, |soonest| soonest.min(ms)));
                        }
                    }
                }
            }
            self.answer_layer_frame_callbacks(time);
            self.answer_x11_unmanaged_frame_callbacks(time);
            self.answer_drag_icon_frame_callbacks(time);
            self.answer_cursor_surface_frame_callbacks(time);
        }
        for surface in self.owner_mapped_lock_surfaces() {
            Self::done_frame_callbacks(&surface, time);
        }
        if let Some(ms) = soonest {
            self.wait_for_frame_interval(std::time::Duration::from_millis(u64::from(ms.max(1))));
        }
    }

    /// Notes that callbacks wait `remaining` longer (a throttled window's interval, or the rest of an output's period),
    /// and arms a one-shot timer to wake the loop then, unless one is armed for that time or sooner. Without the wake
    /// a window on a still screen would wait for the loop's idle timeout, or for ever when the loop has none.
    fn wait_for_frame_interval(&mut self, remaining: std::time::Duration) {
        if !self.frame_pacer.wait_for(remaining, Instant::now()) {
            return;
        }
        let Some(handle) = self.loop_handle.clone() else {
            // A session driven by hand has no loop to wake: the caller's next pass answers the window.
            self.frame_pacer.timer_fired();
            return;
        };
        let timer = Timer::from_duration(remaining);
        let inserted = handle.insert_source(timer, |_, (), state: &mut State| {
            state.frame_pacer.timer_fired();
            TimeoutAction::Drop
        });
        if let Err(error) = inserted {
            log::warn!(area = "frame", ?error, "the frame callback timer could not be armed");
            self.frame_pacer.timer_fired();
        }
    }

    /// Whether the surface, its subsurfaces or its popups have a frame callback waiting for an answer.
    pub(crate) fn frame_callbacks_pending(surface: &WlSurface) -> bool {
        let mut pending = false;
        with_surface_tree_downward(
            surface,
            (),
            |_, _, ()| TraversalAction::DoChildren(()),
            |_, states, ()| {
                pending |= !states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .current()
                    .frame_callbacks
                    .is_empty();
            },
            |_, _, ()| true,
        );
        pending
            || PopupManager::popups_for_surface(surface)
                .any(|(popup, _)| Self::frame_callbacks_pending(popup.wl_surface()))
    }

    /// Whether the last pass of [`State::send_frame_callbacks`] left a throttled window waiting for its time, so the
    /// frame hook runs the pass again even when nothing was drawn.
    pub(crate) fn frame_callbacks_waiting(&self) -> bool {
        self.frame_pacer.waiting()
    }

    /// Sets what clocks the session's outputs: the period of the refresh of an output no display clocks, the shortest of
    /// them when there are several, or [`None`] when a display clocks any output ([`gnoblin_backend::Backend::frame_period`]). The frame
    /// path sets it before each iteration.
    pub(crate) fn set_frame_period(&mut self, period: Option<std::time::Duration>) {
        self.frame_period = period;
    }

    /// Follows the plugin's `frame_policy` of each window: a change asks for a frame-callback pass at the end of this
    /// iteration, even when nothing was drawn, because a window that was held or throttled may be owed an answer now.
    pub(crate) fn follow_frame_policies(&mut self) {
        let composer = &self.composer;
        let policies = self
            .windows
            .keys()
            .map(|window| (*window, composer.window_frame_policy(*window)));
        if self.frame_pacer.changed(policies) {
            self.callbacks_due = true;
        }
    }

    /// Answers every frame callback queued on the surface, on its subsurfaces and on its popups, which is what tells a
    /// client its frame was presented and it may draw the next one.
    ///
    /// The callbacks of a subsurface or a popup are the client's to wait for exactly as a toplevel's are: they are
    /// part of the same frame, and a client that paces a subsurface or a menu by them would stall for ever on a
    /// compositor that answered the root alone.
    pub(crate) fn done_frame_callbacks(surface: &WlSurface, time: u32) {
        with_surface_tree_downward(
            surface,
            (),
            |_, _, ()| TraversalAction::DoChildren(()),
            |_, states, ()| {
                for callback in states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .current()
                    .frame_callbacks
                    .drain(..)
                {
                    callback.done(time);
                }
            },
            |_, _, ()| true,
        );
        for (popup, _) in PopupManager::popups_for_surface(surface) {
            Self::done_frame_callbacks(popup.wl_surface(), time);
        }
    }

    /// Ends the iteration the frame hook ran, dropping the damage it consumed.
    pub(crate) fn end_frame(&mut self) {
        self.composer.end_frame();
    }

    /// Whether a popup committed since this was last asked, which is when its client's frame callbacks are due even
    /// if nothing was drawn. The flag is cleared.
    pub(crate) fn take_callbacks_due(&mut self) -> bool {
        std::mem::take(&mut self.callbacks_due)
    }

    /// The damage of the frame the host described for `output`, if it described one.
    ///
    /// The frame hook asks immediately after rendering that output, which is why one
    /// remembered frame is enough.
    /// Forces every output to repaint, for a change the scene graph cannot see.
    ///
    /// Taking the cover down is exactly that: the composer was not asked to draw
    /// anything while the session was covered, so its damage for those outputs was
    /// consumed and the desktop has to be painted again from scratch.
    pub(crate) fn damage_outputs(&mut self) {
        for output in self.output_ids() {
            self.composer.damage_output(output);
        }
    }

    /// Sets a compositor setting. The magnifier and the colour filter repaint every output, so the next frame shows
    /// the change (a value the frame rejects is drawn unfiltered, as at startup); the bell flashes by the new setting
    /// from the next ring, so no restart is needed.
    pub(crate) fn setting_set(&mut self, setting: Setting) {
        self.composer.setting_set(setting);
        if matches!(setting, Setting::Zoom(_) | Setting::ColourFilter(_)) {
            self.damage_outputs();
        }
    }

    /// Queues the modal events an input edge becomes while a modal is set. Returns
    /// `false` for an edge that is not a modal event, which then routes as usual.
    ///
    /// A pointer motion routes as usual: the pointer moves under a modal, and [`Self::move_pointer_by`] gives the
    /// motion to the modal alone.
    pub(crate) fn route_to_modal(&mut self, event: &InputEvent) -> bool {
        if matches!(
            event,
            InputEvent::PointerMotion { .. } | InputEvent::PointerMotionRelative { .. }
        ) {
            return false;
        }
        let takes_text = self.modal.as_ref().is_some_and(Modal::takes_text);
        match self.modal_events_of(event, takes_text) {
            Some(events) => {
                self.modal_events.extend(events);
                true
            }
            None => false,
        }
    }

    /// The modal events an input edge becomes, or `None` for an edge that is not one. The character a key types comes
    /// after its edge, and only for a dialog that has an entry (`takes_text`): the keyboard's state is read for it, so the
    /// layout and Shift decide what was typed.
    pub(crate) fn modal_events_of(&mut self, event: &InputEvent, takes_text: bool) -> Option<Vec<ModalEvent>> {
        let mut events = Vec::new();
        match *event {
            InputEvent::Key {
                device,
                keycode,
                pressed,
                ..
            } => {
                let state = if pressed {
                    gnoblin_types::KeyState::Pressed
                } else {
                    gnoblin_types::KeyState::Released
                };
                events.push(ModalEvent::Key { keycode, state });
                if takes_text && let Some(character) = self.modal_text(device, keycode, state) {
                    events.push(ModalEvent::Text { character });
                }
            }
            InputEvent::PointerButton { button, pressed, .. } => {
                let state = if pressed {
                    gnoblin_types::KeyState::Pressed
                } else {
                    gnoblin_types::KeyState::Released
                };
                events.push(ModalEvent::PointerButton {
                    x: self.pointer_position.x,
                    y: self.pointer_position.y,
                    button,
                    state,
                });
            }
            InputEvent::PointerMotion { .. }
            | InputEvent::PointerMotionRelative { .. }
            | InputEvent::PointerLeave
            | InputEvent::PointerAxis { .. }
            | InputEvent::Touch { .. }
            | InputEvent::Tablet(_)
            | InputEvent::Touchpad(_) => {}
            InputEvent::DeviceAdded { .. }
            | InputEvent::DeviceRemoved { .. }
            | InputEvent::Keymap { .. }
            | InputEvent::Modifiers { .. } => return None,
        }
        Some(events)
    }

    /// Sets or clears the modal and damages the outputs it covers, so the change is drawn.
    ///
    /// A modal cannot be set while the session is locked: the lock cover owns every
    /// output and every key, so a modal would be drawn over the cover or take the
    /// locker's keys. Clearing is always allowed. A modal stored before the lock is kept
    /// but is not drawn or routed while locked (see [`Self::active_modal`]).
    pub(crate) fn set_modal(&mut self, modal: Option<Modal>) {
        if modal.is_some() && self.lock.state() != LockState::Unlocked {
            log::warn!(area = "modal", "refused a modal set while the session is locked");
            return;
        }
        for output in [self.modal.as_ref(), modal.as_ref()]
            .into_iter()
            .flatten()
            .map(Modal::output)
        {
            self.composer.damage_output(output);
        }
        let cleared = self.modal.is_some() && modal.is_none();
        self.modal = modal;
        // The pointer moved under the modal and no client heard it: the surface under it now hears where it is.
        if cleared && self.pointer_placed && self.lock.state() == LockState::Unlocked {
            self.move_pointer(self.pointer_position, InputTime::now());
        }
    }

    /// The modal that is drawn and takes input now, or `None` while the session is locked.
    ///
    /// The lock gate runs before any client sees input, so a modal that is still stored
    /// during a lock must not be drawn over the cover or take the locker's keys. It is
    /// not cleared, so it reappears once the session unlocks.
    pub(crate) fn active_modal(&self) -> Option<&Modal> {
        if self.lock.state() == LockState::Unlocked {
            self.modal.as_ref()
        } else {
            None
        }
    }

    /// Takes the modal events queued since the last take.
    pub(crate) fn take_modal_events(&mut self) -> Vec<ModalEvent> {
        std::mem::take(&mut self.modal_events)
    }

    /// The damage rectangles of the frame just described for `output`, or `None` when
    /// that output's frame was not described, so nothing was drawn for it this cycle.
    pub(crate) fn frame_damage(&self, output: OutputId) -> Option<&[Rect]> {
        match &self.last_frame {
            Some((described, damage)) if *described == output => Some(damage),
            _ => None,
        }
    }

    /// Moves a window through the record, as a drag would.
    ///
    /// It is the seam a test and the parity harness drive window movement with until the input layer produces
    /// drag rectangles of its own: the request takes the same path a control request's does, including the
    /// work-area constraint and the configure the client receives. It refuses nothing a plugin could place: a
    /// plugin holding the tree is the one that places windows, and the seam is not for it.
    pub(crate) fn move_window(&mut self, window: WindowId, geometry: Rect) {
        if let Ok(effects) = self.wm.move_resize(window, geometry) {
            self.apply(effects);
        }
        self.publish();
    }

    /// Sets a window's scene opacity, as an animation would.
    pub(crate) fn set_window_opacity(&mut self, window: WindowId, opacity: f32) {
        self.composer.set_window_opacity(window, opacity);
    }

    /// Rings the session bell: counts it for the published snapshot, which the `session` object's `bell` signal tells
    /// plugins (the bundled `visual-bell` plugin flashes for it).
    ///
    /// The window is the one that asked, when the protocol named one.
    pub(crate) fn ring_bell(&mut self, window: Option<WindowId>) {
        self.bells = self.bells.saturating_add(1);
        log::debug!(area = "bell", ?window, bells = self.bells, "rung");
        self.publish();
    }

    /// The managed window an X11 window id names, when Xwayland has one.
    ///
    /// `gnoblin-xwayland` owns the window table, so the answer comes from the session's
    /// table rather than from a second mapping here. `None` covers a session with no
    /// Xwayland and an X11 window this session did not manage, which are the same
    /// answer to the protocol that asks.
    pub(crate) fn x11_window(&self, xwindow: u32) -> Option<WindowId> {
        self.x11.as_ref()?.window_for_x11(xwindow)
    }

    /// Pings the clients with mapped toplevels, and publishes the window state when a
    /// client's unresponsive state changed.
    pub(crate) fn poll_liveness(&mut self) {
        let clients: Vec<_> = self
            .windows
            .values()
            .filter(|entry| entry.mapped)
            .filter_map(|entry| match &entry.surface {
                Managed::Wayland(surface) => Some((crate::liveness::owner(surface)?, surface.client())),
                Managed::X11(_) => None,
            })
            .collect();
        if self.liveness.poll(self.clock, &clients) {
            self.publish();
        }
    }

    /// Records a pong from `client`, publishing the window state when the client had
    /// been unresponsive.
    pub(crate) fn record_pong(&mut self, client: &smithay::wayland::shell::xdg::ShellClient) {
        let owner = self.windows.values().find_map(|entry| match &entry.surface {
            Managed::Wayland(surface) if surface.client() == *client => crate::liveness::owner(surface),
            _ => None,
        });
        if owner.is_some_and(|id| self.liveness.pong(&id)) {
            self.publish();
        }
    }

    /// The idle time the snapshot carries: the milliseconds since the last input, counted in whole seconds
    /// ([`IDLE_PUBLISH_MS`]), which is when the session republishes it. A publish at any other time (every commit of a
    /// client that animates is one) reads the same number, so it changes nothing that observers, plugins and services hear.
    fn published_idle_ms(&self) -> u64 {
        let idle = self.activity.idle_ticks(self.clock);
        idle - idle % IDLE_PUBLISH_MS
    }

    /// Publishes the window state for the tests and for a diagnostics reader.
    pub(crate) fn publish(&mut self) {
        // A covered window keeps the recorded focus so the reveal can restore it, but it holds no keyboard
        // focus: the lock gate routes keys to the lock surface or to nothing, so the snapshot says nothing is
        // focused.
        let focused = if self.lock.state() == LockState::Unlocked {
            self.focus
        } else {
            None
        };
        // The published lists follow the record, so a plugin and a test read the same answer as the
        // compositor's own.
        self.sync_authority_lock();
        self.sync_foreign_toplevels();
        let workspaces = self.observed_workspaces();
        self.published_workspaces.clone_from(&workspaces);
        let output_details = self.observed_outputs();
        let mut snapshot = SessionSnapshot {
            outputs: self.outputs.iter().map(|entry| entry.backend).collect(),
            stack: self.composer.window_stack(),
            workspaces,
            output_details,
            output_rects: self
                .outputs
                .iter()
                .filter_map(|entry| self.output_rect(entry.backend).map(|rect| (entry.backend, rect)))
                .collect(),
            focus: focused,
            lock: LockObservation {
                state: self.lock.state(),
                capture_allowed: !self.lock_embargo.capture,
            },
            capture_sessions: self.capture.sessions(),
            idle_ms: self.published_idle_ms(),
            inhibitors: self.idle_inhibitors(),
            layers: crate::layer_shell::observed(&self.layers),
            activation_denied: self.activation.denied().cloned(),
            bells: self.bells,
            menu_requests: self.menu_requests.iter().cloned().collect(),
            selection: self.clipboard_mime_types(),
            primary_selection: self.primary_mime_types(),
            seat: self.seat_figures.seat().clone(),
            counts: self.seat_figures.counts(),
            ..SessionSnapshot::default()
        };
        // The X server stacks the X11 windows as the session does, so a click reaches the one drawn on top.
        self.sync_x11_stacking(&snapshot.stack);
        let mut liveness = Vec::new();
        for window in self.wm.windows() {
            let entry = self.windows.get(&window.id);
            let mapped = entry.is_some_and(|entry| entry.mapped);
            let unresponsive = matches!(
                entry.map(|entry| &entry.surface),
                Some(Managed::Wayland(surface)) if crate::liveness::owner(surface).is_some_and(|id| self.liveness.is_unresponsive(&id))
            );
            liveness.push((window.id, unresponsive));
            snapshot.windows.insert(
                window.id,
                ObservedWindow {
                    id: window.id,
                    title: entry.map_or_else(String::new, |entry| entry.title.clone()),
                    app_id: entry.map_or_else(String::new, |entry| entry.app_id.clone()),
                    mapped,
                    visible: self.window_shown(window.id),
                    focused: focused == Some(window.id),
                    geometry: self.geometry_of(window.id).unwrap_or(window.geometry),
                    pid: self.window_process(window.id).and_then(crate::WindowProcess::pid),
                    icon_name: entry.and_then(|entry| entry.icon_name.clone()),
                    icon_buffer_count: entry.map_or(0, |entry| entry.icon_buffer_count),
                    tag: entry.and_then(|entry| entry.tag.clone()),
                    modal: window.kind == WindowKind::Modal,
                    unresponsive,
                    transient_for: window.transient_for,
                    buffer_scale: entry.map_or(1.0, crate::window_rates::buffer_scale),
                    xwayland: entry.is_some_and(|entry| matches!(entry.surface, Managed::X11(_))),
                    commit_rate: self.commit_rates.rate(window.id),
                },
            );
        }
        // The plugin reads the same answer on the window's node.
        for (window, unresponsive) in liveness {
            self.composer.set_window_unresponsive(window, unresponsive);
        }
        // What is under a still pointer follows the windows, so a change of the stack or of a window is read again. A
        // publication that only carries the idle count changes neither, and an idle session wakes nothing for it.
        let unchanged = self
            .observation
            .lock()
            .is_ok_and(|old| old.stack == snapshot.stack && old.windows == snapshot.windows);
        let moved = !unchanged;
        if moved {
            self.seat_figures.mark_stale();
        }
        match self.observation.lock() {
            Ok(mut guard) => {
                *guard = snapshot;
                Self::announce(self.observer.as_deref(), &guard);
            }
            // A reader that panicked while holding the lock left the snapshot in
            // place. The loop keeps running and this publish still replaces it, so the
            // state stays whole rather than the session losing its observation.
            Err(poisoned) => {
                let mut guard = poisoned.into_inner();
                *guard = snapshot;
                Self::announce(self.observer.as_deref(), &guard);
            }
        }
    }

    /// Tells the observer what the snapshot now holds.
    ///
    /// Stored first, then announced: a reader that wakes on this call reads the
    /// state this call is about, which is what lets it treat the notification as a
    /// hint rather than a payload.
    fn announce(observer: Option<&dyn Observer>, snapshot: &SessionSnapshot) {
        if let Some(observer) = observer {
            observer.published(snapshot);
        }
    }

    /// Focuses a window, as a plugin's `window.focus` does, through the same decision a click's activation takes. The
    /// return value is whether the record holds focus on it now, which is what a caller that has to answer an
    /// operation needs; a window that has closed is not focused and is not invented.
    ///
    /// It is an explicit command, not a client's request, so it moves the focus whether or not a plugin holds the
    /// tree. Raising is the plugin's, and the record leaves it alone while one does.
    pub(crate) fn focus_window(&mut self, window: WindowId) -> bool {
        if self.wm.window(window).is_none() {
            return false;
        }
        let effects = self.with_seat(|wm, seat| wm.activate(window, true, seat));
        self.apply_filtered(effects, |effect| {
            matches!(effect, WmEffect::Visible { .. } | WmEffect::Focus(_))
        });
        self.publish();
        self.focus == Some(window)
    }

    /// Asks for a window to take focus on a plugin's behalf, as `Window:present()` does.
    ///
    /// The first state that stops the request is the answer: a closed window, a covered
    /// session, a window that is not on screen, or input within [`PRESENT_QUIET_MS`]. Only
    /// when none holds is focus requested, through [`Self::focus_window`], so the focus policy
    /// still decides. The quiet gate lives here because the input clock does; the caller
    /// retries `Typing` and `NotShown` until its deadline rather than stealing focus mid-keystroke.
    pub(crate) fn present_window(&mut self, window: WindowId) -> PresentAnswer {
        if self.wm.window(window).is_none() {
            return PresentAnswer::Gone;
        }
        if self.lock.state() != LockState::Unlocked {
            return PresentAnswer::Locked;
        }
        if !self.window_shown(window) {
            return PresentAnswer::NotShown;
        }
        if self.activity.idle_ticks(self.clock) < PRESENT_QUIET_MS {
            return PresentAnswer::Typing;
        }
        PresentAnswer::Focused(self.focus_window(window))
    }

    /// The plugin node the pointer ray picks, with the point in its local space. Only an
    /// unlocked session whose plugin holds the tree has one: a locked session routes the ray to
    /// the lock surface, and a window topmost at the point takes it. The ray meets what the frame
    /// draws, topmost first: what is above the windows (a layer surface, a window's popup, or a node
    /// of the plugin's at `top` or `overlay`), then a node of the `normal` band or a window, then,
    /// where none of those is, what is under the windows. Where nothing is above the windows, a
    /// plugin's hit test that answers for the point decides instead.
    fn plugin_pick(&self, position: SmithayPoint<f64, Logical>) -> Option<(NodeId, PointF)> {
        if self.lock.state() != LockState::Unlocked || !self.composer.holder_attached() {
            return None;
        }
        let over = match self.above_windows_at(position) {
            Some(over) => over,
            None => {
                if let Some(pick) = self.hooked_pick(position) {
                    return match pick {
                        HookedPick::Node(node, local) => Some((node, local)),
                        HookedPick::Window(..) | HookedPick::Nothing => None,
                    };
                }
                match self.composer.landing_at(
                    PointF::new(position.x, position.y),
                    Band::Normal,
                    &self.window_input_at(position),
                ) {
                    Some(Landing::Node(node, local)) => return Some((node, local)),
                    Some(Landing::Window(..) | Landing::Nowhere) => return None,
                    None => self.below_windows_at(position)?,
                }
            }
        };
        match over {
            Over::Node(Landing::Node(node, local)) => Some((node, local)),
            Over::Node(Landing::Window(..) | Landing::Nowhere) | Over::Surface(..) | Over::Popup(..) => None,
        }
    }

    /// What the plugins' hit tests (`hook_hit_test`) answered for a point, or `None` when none answered and the compositor's own
    /// pick decides. A locked session asks none. Callers ask only where nothing is drawn above the windows
    /// ([`State::above_windows_at`]: a layer surface, a window's popup or a node of the plugin's at `top` or `overlay` covers
    /// whatever the hit tests would answer). A node that is neither a pickable window's nor, while a plugin holds the tree,
    /// one of the tree's own counts as no answer.
    fn hooked_pick(&self, position: SmithayPoint<f64, Logical>) -> Option<HookedPick> {
        if self.lock.state() != LockState::Unlocked {
            return None;
        }
        match self.plugin_hooks.hit_test(position.x, position.y) {
            crate::plugin_hooks::Hit::Default => None,
            crate::plugin_hooks::Hit::Nothing => Some(HookedPick::Nothing),
            crate::plugin_hooks::Hit::Node(raw) => {
                let node = NodeId::new(raw);
                let local = self
                    .composer
                    .plugin_node_local(node, PointF::new(position.x, position.y))?;
                match self.composer.window_of_node(node) {
                    Some(window) => self
                        .window_is_pickable(window)
                        .then_some(HookedPick::Window(window, local)),
                    None => self.composer.holder_attached().then_some(HookedPick::Node(node, local)),
                }
            }
        }
    }

    /// Gives the plugin the node the pointer is over now, when the tree changed under a still pointer: a node placed under it is
    /// entered and one moved or taken from under it is left, as a move of the pointer would. The node it is still over hears
    /// nothing. A pointer a press, a grab or a drag holds keeps what it holds.
    fn refresh_plugin_hover(&mut self) {
        if !self.pointer_placed
            || self.pointer.is_grabbed()
            || self.pointer_captured()
            || self.pointer_grabbed()
            || self.plugin_grab.is_some()
        {
            return;
        }
        let pick = self.pointer_target(self.pointer_position);
        if pick.map(|(node, _)| node) != self.plugin_hover {
            self.plugin_pointer(pick);
        }
    }

    /// Sends the plugin the pointer edges over its nodes. A ray that enters a node, moves over it
    /// or leaves it sends the matching edge; a pick of `None` leaves the node it was over.
    pub(crate) fn plugin_pointer(&mut self, pick: Option<(NodeId, PointF)>) {
        let previous = self.plugin_hover;
        let current = pick.map(|(node, _)| node);
        if previous != current {
            log::debug!(
                area = "pointer",
                from = ?previous,
                to = ?current,
                window = ?current.and_then(|node| self.composer.window_of_node(node)),
                "the plugin node under the pointer changed"
            );
        }
        if let Some(old) = previous.filter(|old| Some(*old) != current) {
            self.tree.input(old, TreeInput::Leave);
        }
        if let Some((node, local)) = pick {
            let (x, y) = (local.x, local.y);
            let input = if previous == current {
                TreeInput::Motion { x, y }
            } else {
                TreeInput::Enter { x, y }
            };
            self.tree.input(node, input);
        }
        self.plugin_hover = current;
    }

    /// The pointer's position in the local space of the plugin node a press holds. `None` once the node has gone, and
    /// whenever the session is locked or no plugin host holds the tree: a grab is the plugin's and ends with its tree.
    fn grab_local(&self, node: NodeId) -> Option<PointF> {
        if self.lock.state() != LockState::Unlocked || !self.composer.holder_attached() {
            return None;
        }
        let position = self.pointer_position;
        self.composer
            .plugin_node_local(node, PointF::new(position.x, position.y))
    }

    /// Whether a press that picked `node` at `picked` may hold it: a node of the plugin's own that the ray reached
    /// directly. A window is the client's, and a node the ray reached through a View is in the View's picture, where the
    /// plane the pointer moves in is not the node's.
    fn is_grabbable(&self, node: NodeId, picked: PointF) -> bool {
        self.composer.window_of_node(node).is_none()
            && self
                .grab_local(node)
                .is_some_and(|local| (local.x - picked.x).abs() < 0.5 && (local.y - picked.y).abs() < 0.5)
    }

    /// Activates the window under the pointer, as the provider decides for a press when no plugin host holds the tree.
    fn activate_under_pointer(&mut self) {
        self.activate_at(self.pointer_position);
    }

    /// A press on the window under a point. A pointer press and a touch down are the same request. While the plugin host
    /// holds the tree the press is an edge on the window's node (a touch is a left press and release there), and the
    /// plugin decides whether it focuses or raises the window (std's focus policy, `window-state { raise-on-click }`).
    /// Otherwise the window-manager provider decides: with no plugin that is `NullWm`, for which a press focuses and
    /// raises nothing.
    pub(crate) fn activate_at(&mut self, position: SmithayPoint<f64, Logical>) {
        if self.composer.holder_attached() {
            let on_window = self
                .pointer_target(position)
                .filter(|(node, _)| self.composer.window_of_node(*node).is_some());
            if let Some((node, local)) = on_window {
                let (x, y) = (local.x, local.y);
                self.tree.input(node, TreeInput::Press { x, y, button: BTN_LEFT });
                self.tree.input(node, TreeInput::Release { x, y, button: BTN_LEFT });
            }
            return;
        }
        let Some((surface, _)) = self.surface_under(position) else {
            return;
        };
        let Some(window) = self.window_of(&surface) else {
            return;
        };
        let effects = self.with_seat(|wm, seat| wm.activate(window, true, seat));
        self.apply(effects);
        self.publish();
    }

    /// Routes one touch point. A point goes to the window under it when it goes down; its
    /// motion and up follow its slot, because the protocol ties a point to a surface only
    /// at down.
    fn touch_input(&mut self, slot: u32, location: SmithayPoint<f64, Logical>, phase: TouchPhase, time: InputTime) {
        let touch = self.touch.clone();
        match phase {
            TouchPhase::Down => {
                // A press on a window asks for activation, as a pointer press does.
                self.layer_press(location);
                self.activate_at(location);
                // A point that lands on nothing reaches no client.
                let Some((surface, origin)) = self.surface_under(location) else {
                    return;
                };
                let serial = SERIAL_COUNTER.next_serial();
                self.activation.remember_serial(u32::from(serial));
                self.touch_points.insert(
                    slot,
                    TouchPoint {
                        surface: surface.clone(),
                        location,
                    },
                );
                touch.down(
                    self,
                    Some((surface, origin)),
                    &DownEvent {
                        slot: TouchSlot::from(Some(slot)),
                        location,
                        serial,
                        time,
                    },
                );
                touch.frame(self);
            }
            TouchPhase::Motion => {
                let Some(point) = self.touch_points.get_mut(&slot) else {
                    return;
                };
                point.location = location;
                // A touch point that drags a client's drag and drop looks for its target as it moves: the drag's grab
                // enters and leaves the surfaces under it. Any other point stays with the surface it went down on.
                let focus = if matches!(self.client_drag, crate::glue::ClientDrag::Touch { .. }) {
                    self.surface_under(location)
                } else {
                    None
                };
                touch.motion(
                    self,
                    focus,
                    &TouchMotionEvent {
                        slot: TouchSlot::from(Some(slot)),
                        location,
                        time,
                    },
                );
                touch.frame(self);
            }
            TouchPhase::Up => {
                if self.touch_points.remove(&slot).is_none() {
                    return;
                }
                let serial = SERIAL_COUNTER.next_serial();
                self.activation.remember_serial(u32::from(serial));
                touch.up(
                    self,
                    &UpEvent {
                        slot: TouchSlot::from(Some(slot)),
                        serial,
                        time,
                    },
                );
                touch.frame(self);
            }
            TouchPhase::Cancel => {
                if self.touch_points.contains_key(&slot) {
                    self.cancel_touches();
                }
            }
        }
    }

    /// Where the touch point of `slot` (Smithay's `TouchSlot` as a number) is now, while it is down.
    pub(crate) fn touch_location(&self, slot: i32) -> Option<SmithayPoint<f64, Logical>> {
        let slot = u32::try_from(slot).ok()?;
        self.touch_points.get(&slot).map(|point| point.location)
    }

    /// Ends the touch points that went down on `surface`, as lifts, because the surface is going away.
    ///
    /// A point a surface held ends for that surface's client alone, and the points of every other client go on. This
    /// is a lift, not the protocol's cancel: `wl_touch.up` says "the touch point has disappeared", while `cancel` is
    /// "sent if the compositor decides the touch stream is a global gesture" and ends every point of the seat for every
    /// client, which a surface closing is no reason for.
    pub(crate) fn end_touches_on(&mut self, surface: &WlSurface) {
        let slots: Vec<u32> = self
            .touch_points
            .iter()
            .filter(|(_, point)| &point.surface == surface)
            .map(|(slot, _)| *slot)
            .collect();
        if slots.is_empty() {
            return;
        }
        let touch = self.touch.clone();
        let time = InputTime::now();
        for slot in slots {
            self.touch_points.remove(&slot);
            let serial = SERIAL_COUNTER.next_serial();
            touch.up(
                self,
                &UpEvent {
                    slot: TouchSlot::from(Some(slot)),
                    serial,
                    time,
                },
            );
        }
        touch.frame(self);
    }

    /// Ends every touch point the seat holds. The protocol's cancel names no slot and goes
    /// to every client holding a touch, so every point ends for every client at once.
    ///
    /// Smithay's cancel acts only on a pending frame, and a frame opens with an event, so
    /// each point first gets a motion to the location it was last seen at. That repeats a
    /// position the client already has, and the cancel that follows ends the points.
    pub(crate) fn cancel_touches(&mut self) {
        if self.touch_points.is_empty() {
            return;
        }
        let touch = self.touch.clone();
        let time = InputTime::now();
        let last_seen: Vec<(u32, SmithayPoint<f64, Logical>)> = self
            .touch_points
            .drain()
            .map(|(slot, point)| (slot, point.location))
            .collect();
        for (slot, location) in last_seen {
            touch.motion(
                self,
                None,
                &TouchMotionEvent {
                    slot: TouchSlot::from(Some(slot)),
                    location,
                    time,
                },
            );
        }
        touch.cancel(self);
    }

    /// The window drawn under a position that may take the pointer, with the point in its node's local space, which
    /// is the surface point under the pointer. A window is a candidate only while managed, shown and uncovered, and only
    /// where a surface of its tree takes input: the part of a surface outside the window geometry that the client keeps
    /// in its input region (a resize border) takes the pointer, and a shadow it leaves out passes it to what lies under.
    fn window_pick(&self, position: SmithayPoint<f64, Logical>) -> Option<(WindowId, PointF)> {
        // The scene holds each window where it is drawn, transforms included, so a rotated window is hit where it appears.
        self.composer
            .window_at(PointF::new(position.x, position.y), &self.window_input_at(position))
    }

    /// Whether a window takes the pointer at `position`, which is `local` in the window node's local space: it is pickable
    /// and a surface of its tree takes input there. The composer's hit tests pass the ray through a window it refuses (a
    /// client's shadow outside its input region), so what is really under that point is hit, a plugin's node included.
    pub(crate) fn window_input_at(
        &self,
        position: SmithayPoint<f64, Logical>,
    ) -> impl Fn(WindowId, PointF) -> bool + '_ {
        move |window, local| {
            self.window_is_pickable(window) && self.window_surface_at(window, local, position).is_some()
        }
    }

    /// Whether a window may take the pointer: managed, shown, uncovered and holding a surface.
    pub(crate) fn window_is_pickable(&self, window: WindowId) -> bool {
        self.wm.window(window).is_some()
            && self.window_shown(window)
            && self
                .windows
                .get(&window)
                .is_some_and(|entry| entry.surface.wl_surface().is_some())
    }

    /// The node the plugin is told the pointer is over while it holds the tree: a node of its own that the ray
    /// picks, otherwise the window under the ray. A window's pointer edges are the plugin's to read (its focus and
    /// raise policy follows them), and still reach the window's client as well.
    pub(crate) fn pointer_target(&self, position: SmithayPoint<f64, Logical>) -> Option<(NodeId, PointF)> {
        if self.lock.state() != LockState::Unlocked || !self.composer.holder_attached() {
            return None;
        }
        // A layer surface drawn above the windows takes the pointer from the plugin's nodes and every window beneath it,
        // a window's popup drawn there is its window's, and a node of the plugin's drawn above them is the plugin's, or the
        // window a View there shows. Below them, a plugin's hit test that answers for the point decides.
        let over = match self.above_windows_at(position) {
            Some(over) => over,
            None => {
                if let Some(pick) = self.hooked_pick(position) {
                    return match pick {
                        HookedPick::Node(node, local) => Some((node, local)),
                        HookedPick::Window(window, local) => Some((self.composer.window_node(window)?, local)),
                        HookedPick::Nothing => None,
                    };
                }
                match self.composer.landing_at(
                    PointF::new(position.x, position.y),
                    Band::Normal,
                    &self.window_input_at(position),
                ) {
                    Some(Landing::Node(node, local)) => return Some((node, local)),
                    Some(Landing::Nowhere) => return None,
                    Some(Landing::Window(window, local)) => return Some((self.composer.window_node(window)?, local)),
                    None => self.below_windows_at(position)?,
                }
            }
        };
        match over {
            Over::Node(Landing::Node(node, local)) => Some((node, local)),
            Over::Node(Landing::Window(window, local)) if self.window_is_pickable(window) => {
                Some((self.composer.window_node(window)?, local))
            }
            Over::Popup(window, ..) => {
                let node = self.composer.window_node(window)?;
                let local = self
                    .composer
                    .plugin_node_local(node, PointF::new(position.x, position.y))?;
                Some((node, local))
            }
            Over::Node(Landing::Window(..) | Landing::Nowhere) | Over::Surface(..) => None,
        }
    }

    /// The surface under a global position, topmost first, with the surface's own
    /// origin in global logical coordinates.
    ///
    /// While the session is covered the lock answers instead: the only surface a
    /// pointer event may reach is the owner's lock surface, and a miss reaches nothing
    /// at all.
    ///
    /// The origin is what Smithay's pointer needs, not the position inside the surface:
    /// its `MotionEvent` carries the global location and every `PointerTarget` makes it
    /// surface-relative by subtracting this. Handing it the local position instead
    /// makes every client's pointer coordinates relative to the wrong corner, which for
    /// a window at the origin is a pointer that never moves.
    pub(crate) fn surface_under(
        &self,
        position: SmithayPoint<f64, Logical>,
    ) -> Option<(WlSurface, SmithayPoint<f64, Logical>)> {
        if self.lock.state() != LockState::Unlocked {
            return self.lock_surface_under(position);
        }
        // What is drawn above the windows (the popups of the layer surfaces and of the windows, the surfaces of the `top` and
        // `overlay` layers and the plugin's nodes of those bands) covers the plugin's nodes of the `normal` band and the
        // windows both.
        if let Some(over) = self.above_windows_at(position) {
            return self.surface_over(over, position);
        }
        // A plugin's hit test that answers for the point decides what is under it. Otherwise a plugin node of the `normal` band
        // the ray picks covers the windows beneath it: the pointer goes to the plugin.
        let picked = match self.hooked_pick(position) {
            Some(HookedPick::Window(window, local)) => Some((window, local)),
            Some(HookedPick::Node(..) | HookedPick::Nothing) => return None,
            None => {
                if self.composer.holder_attached()
                    && self
                        .composer
                        .plugin_node_at(PointF::new(position.x, position.y), &self.window_input_at(position))
                        .is_some()
                {
                    return None;
                }
                self.window_pick(position)
            }
        };
        // Nothing is over what is under the windows at this point (the plugin's nodes of the `bottom` and `background`
        // bands and the layers beneath the windows): they are what the pointer is over, if anything.
        let Some((window, local)) = picked else {
            return self.surface_over(self.below_windows_at(position)?, position);
        };
        self.window_surface_at(window, local, position)
    }

    /// The surface a pointer at `position` is over when what it found above or under the windows is `over`: a layer
    /// surface's, a window's popup's, or that of the window a View of the plugin's shows there. A node of the plugin's is
    /// not a surface.
    fn surface_over(
        &self,
        over: Over,
        position: SmithayPoint<f64, Logical>,
    ) -> Option<(WlSurface, SmithayPoint<f64, Logical>)> {
        match over {
            Over::Surface(surface, origin) | Over::Popup(_, surface, origin) => Some((surface, origin)),
            Over::Node(Landing::Window(window, local)) if self.window_is_pickable(window) => {
                self.window_surface_at(window, local, position)
            }
            Over::Node(Landing::Window(..) | Landing::Node(..) | Landing::Nowhere) => None,
        }
    }

    /// The surface of `window`'s tree under a pointer at `position`, which is `local` in the window node's local space,
    /// with the surface's own origin in global logical coordinates.
    fn window_surface_at(
        &self,
        window: WindowId,
        local: PointF,
        position: SmithayPoint<f64, Logical>,
    ) -> Option<(WlSurface, SmithayPoint<f64, Logical>)> {
        // A window with a surface the plugin placed or hid is picked from the order the scene draws its surfaces in.
        if self.owner_has_surface_overrides(TreeOwner::Window(window)) {
            return self.plugin_surface_under(TreeOwner::Window(window), position, false);
        }
        let root = self.windows.get(&window)?.surface.wl_surface()?;
        // The scene picks the window by its node, which is the window geometry, so the point it reports is relative to
        // the geometry's origin. A surface's input region and its subsurfaces are in surface coordinates, which start
        // at the geometry's offset up and left of that origin.
        let geometry = xdg_geometry(&root).map_or((0, 0), |geometry| (geometry.loc.x, geometry.loc.y));
        let local = PointF::new(local.x + f64::from(geometry.0), local.y + f64::from(geometry.1));
        // The surface the pointer is over is the topmost one of the window's tree, subsurfaces included, whose input
        // region holds the point: a point the root's input region leaves out reaches a subsurface laid over it, or
        // nothing.
        let (surface, offset) = under_from_surface_tree(
            &root,
            SmithayPoint::from((local.x, local.y)),
            (0, 0),
            WindowSurfaceType::ALL,
        )?;
        // The local point is the point of the root surface under the pointer, so the root's origin is the global
        // position less it, and the origin that makes the surface-relative position come out right is the found
        // surface's own, which the tree reports relative to the root's.
        let origin = SmithayPoint::from((
            position.x - local.x + f64::from(offset.x),
            position.y - local.y + f64::from(offset.y),
        ));
        Some((surface, origin))
    }
}

/// A mode as the `<width>x<height>@<refresh>` string the `output` object publishes.
fn observed_mode(mode: gnoblin_output::DisplayMode) -> String {
    format!(
        "{}x{}@{:.3}",
        mode.width,
        mode.height,
        f64::from(mode.refresh_mhz) / 1000.0
    )
}

/// Removes the globals the session's configuration turned off.
///
/// Every protocol state is still created, because a reload can turn a protocol back on
/// and a handler needs somewhere to answer from; what a disabled protocol loses is its
/// global, which is the only thing a client can discover.
fn remove_disabled_globals(display_handle: &DisplayHandle, protocols: &Protocols, globals: &[(Global, GlobalId)]) {
    for (global, id) in globals {
        if global.is_advertised(protocols) {
            continue;
        }
        display_handle.remove_global::<State>(id.clone());
        log::debug!(area = "access", global = global.as_str(), "not advertised");
    }
}

/// The Smithay mode for a backend output.
/// A mode as the screen node's `mode` reads: `WxH@Hz`, the refresh in whole hertz when it is one.
fn mode_text(mode: gnoblin_output::DisplayMode) -> String {
    if mode.refresh_mhz.is_multiple_of(1000) {
        format!("{}x{}@{}", mode.width, mode.height, mode.refresh_mhz / 1000)
    } else {
        format!(
            "{}x{}@{:.3}",
            mode.width,
            mode.height,
            f64::from(mode.refresh_mhz) / 1000.0
        )
    }
}

fn smithay_mode(output: &gnoblin_backend::Output) -> Mode {
    Mode {
        size: SmithaySize::from((output.mode.width as i32, output.mode.height as i32)),
        refresh: output.mode.refresh_mhz as i32,
    }
}

/// A layout rectangle as the window manager states it.
/// Sets or clears an xdg toplevel state flag.
pub(crate) fn set_flag(states: &mut ToplevelStateSet, state: xdg_toplevel::State, enabled: bool) {
    if enabled {
        states.set(state);
    } else {
        states.unset(state);
    }
}

/// Sets `suspended` on a toplevel's pending state, and says whether a configure is due for it: the state changed and the
/// toplevel has had its initial configure. The change is judged against the pending state, which is the state the next
/// configure carries. A configure before the first one carries the state in the initial configure.
fn set_suspended(toplevel: &ToplevelSurface, suspended: bool) -> bool {
    let changed = toplevel.with_pending_state(|pending| {
        let was = pending.states.contains(xdg_toplevel::State::Suspended);
        set_flag(&mut pending.states, xdg_toplevel::State::Suspended, suspended);
        was != suspended
    });
    changed && toplevel.is_initial_configure_sent()
}

/// An X11 rectangle in the policy's coordinates.
///
/// The X11 window manager works in logical pixels and so does the policy, so this is a
/// type conversion, not a scale: a fractional client scale reaches Xwayland through its
/// own `wl_surface` scale, which is where Smithay reads it.
pub(crate) fn x11_geometry(rect: Rect) -> Rectangle<i32, Logical> {
    Rectangle::new(
        (rect.x, rect.y).into(),
        (
            i32::try_from(rect.width).unwrap_or(i32::MAX),
            i32::try_from(rect.height).unwrap_or(i32::MAX),
        )
            .into(),
    )
}

/// Sets `frame`'s magnified view and colour transform from `settings`, for the output
/// whose rectangle is `rect`. `pointer` is the layout position of the pointer, which
/// centres the view when it is on this output.
///
/// A missing rectangle or a settings value the frame rejects leaves that part off, so an
/// output the session no longer knows is drawn unmagnified rather than wrongly.
fn apply_visual_accessibility(
    settings: crate::server::VisualAccessibilitySettings,
    rect: Option<Rect>,
    pointer: SmithayPoint<f64, Logical>,
    frame: &mut OutputFrame,
) {
    let view = match (settings.magnifier_zoom, rect) {
        (Some(zoom), Some(rect)) => magnifier_view(zoom, rect, pointer),
        _ => None,
    };
    frame.set_view(view);
    frame.set_colour_matrix(settings.colour_matrix.and_then(ColourMatrix::new));
}

/// The magnified view of an output of size `rect`. The view is centred on the pointer
/// when the pointer is on this output, and on the middle of the output otherwise, so each
/// output shows its own area.
///
/// The centre is clamped so the magnified view stays inside the output. The visible area
/// is `width / zoom` by `height / zoom`, so its centre may come no closer than half of
/// that to an edge. `None` when the zoom is the identity, not a number, or rejected by the
/// frame.
pub(crate) fn magnifier_view(zoom: f32, rect: Rect, pointer: SmithayPoint<f64, Logical>) -> Option<View> {
    if zoom.is_nan() || zoom <= gnoblin_render_frame::frame::MIN_ZOOM {
        return None;
    }
    let width = rect.width as f32;
    let height = rect.height as f32;
    let (centre_x, centre_y) = if contains(&rect, pointer) {
        (
            (pointer.x - f64::from(rect.x)) as f32,
            (pointer.y - f64::from(rect.y)) as f32,
        )
    } else {
        (width / 2.0, height / 2.0)
    };
    let half_w = width / (2.0 * zoom);
    let half_h = height / (2.0 * zoom);
    View::new(
        zoom,
        centre_x.clamp(half_w, width - half_w),
        centre_y.clamp(half_h, height - half_h),
    )
}

/// Whether a rectangle holds a layout point.
///
/// The upper edges are exclusive, because a point on the right or bottom edge of a
/// monitor is a point on the next one, and a point on the last one is outside it.
fn contains(rect: &Rect, point: SmithayPoint<f64, Logical>) -> bool {
    let right = f64::from(rect.x + i32::try_from(rect.width).unwrap_or(i32::MAX));
    let bottom = f64::from(rect.y + i32::try_from(rect.height).unwrap_or(i32::MAX));
    point.x >= f64::from(rect.x) && point.x < right && point.y >= f64::from(rect.y) && point.y < bottom
}

/// The size a toplevel's client gave its window: its window geometry's, or the surface's content while it set none. `None`
/// while it has no content of a size.
pub(crate) fn client_size(surface: &WlSurface) -> Option<(u32, u32)> {
    xdg_geometry(surface)
        .map(|geometry| (geometry.size.w, geometry.size.h))
        .or_else(|| {
            committed_content(surface).map(|(_, content)| (content.size.width as i32, content.size.height as i32))
        })
        .and_then(|(width, height)| Some((u32::try_from(width).ok()?, u32::try_from(height).ok()?)))
        .filter(|&(width, height)| width > 0 && height > 0)
}

/// The window geometry a surface's client committed with `xdg_surface.set_window_geometry`, in surface coordinates,
/// or `None` while it set none and the whole surface is the window.
pub(crate) fn xdg_geometry(surface: &WlSurface) -> Option<Rectangle<i32, Logical>> {
    with_states(surface, |states| {
        states
            .cached_state
            .get::<smithay::wayland::shell::xdg::SurfaceCachedState>()
            .current()
            .geometry
    })
}

/// Whether a surface has a committed buffer, which is what makes a toplevel
/// mapped.
///
/// The buffer is read from the renderer's surface state rather than from
/// `SurfaceAttributes`: `on_commit_buffer_handler` takes the buffer out of the
/// attributes when it applies a commit, so the attributes are empty by the time this
/// runs and only the renderer's copy records that the client has content.
pub(crate) fn has_buffer(surface: &WlSurface) -> bool {
    with_renderer_surface_state(surface, |state| state.buffer().is_some()).unwrap_or(false)
}

/// A configure a drawn frame waits for its client to commit ([`State::await_configured_commits`]).
#[derive(Debug)]
pub(crate) enum PendingConfigure {
    /// An `xdg_toplevel` configure, by its serial.
    Toplevel(ToplevelSurface, Serial),
    /// An X11 window's new size. X11 has no serial for a configure: the window has drawn it once Xwayland commits its
    /// surface at that size.
    X11(Box<X11Surface>, Size),
}

impl PendingConfigure {
    /// Whether the window is still there to commit.
    fn alive(&self) -> bool {
        match self {
            Self::Toplevel(toplevel, _) => toplevel.alive(),
            Self::X11(surface, _) => surface.alive(),
        }
    }

    /// Whether the window's current commit carries the configure: a toplevel's acknowledges its serial or a newer one,
    /// an X11 window's surface has the size it was sent.
    fn committed(&self) -> bool {
        match self {
            Self::Toplevel(toplevel, serial) => toplevel.with_cached_state(|state| {
                state
                    .last_acked
                    .as_ref()
                    .is_some_and(|acked| acked.serial.is_no_older_than(serial))
            }),
            Self::X11(surface, size) => surface
                .wl_surface()
                .and_then(|surface| committed_content(&surface))
                .is_some_and(|(_, content)| content.size == *size),
        }
    }
}

/// Whether the toplevel's current commit answers the newest size it was sent: it acknowledged a configure, and every one sent after it
/// asks the same size in the same states that bind the size ([`size_binding`]). A commit that answers an older configure is the client
/// lagging a size or a state the plugin wrote since. A floating client may draw a size of its own for the size it acknowledged (a
/// browser draws the size it remembers); a maximised configure of that same size binds the client to it, so a commit made before the
/// client acknowledges that configure still holds its own size and is not the answer.
fn answered_newest_configure(toplevel: &ToplevelSurface) -> bool {
    let Some(asked) =
        toplevel.with_cached_state(|state| state.last_acked.as_ref().map(|acked| size_binding(&acked.state)))
    else {
        return false;
    };
    with_states(toplevel.wl_surface(), |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .and_then(|data| data.lock().ok())
            .is_some_and(|role| {
                role.pending_configures()
                    .iter()
                    .all(|sent| size_binding(&sent.state) == asked)
            })
    })
}

/// What of a configure binds the size its client draws: the size, and the maximised, fullscreen and tiled states, which hold the
/// client to that size or change how it draws its edges. A change of focus or visibility alone asks nothing new of the size.
fn size_binding(state: &ToplevelState) -> (Option<SmithaySize<i32, Logical>>, [bool; 6]) {
    let has = |wanted| state.states.contains(wanted);
    (
        state.size,
        [
            has(xdg_toplevel::State::Maximized),
            has(xdg_toplevel::State::Fullscreen),
            has(xdg_toplevel::State::TiledLeft),
            has(xdg_toplevel::State::TiledRight),
            has(xdg_toplevel::State::TiledTop),
            has(xdg_toplevel::State::TiledBottom),
        ],
    )
}

/// What a surface committed right now: its buffer and how that buffer is cropped and placed.
///
/// Read from the renderer's surface state for the same reason as `has_buffer`, so a lock
/// surface and a window answer through one path. `None` when the surface has no buffer.
pub(crate) fn committed_content(surface: &WlSurface) -> Option<(WlBuffer, Content)> {
    with_renderer_surface_state(surface, |state| {
        let buffer = state.buffer()?.clone();
        let view = state.view()?;
        // The surface's size (the buffer's turned and scaled), which the viewport's source rectangle is stated on.
        let size = state.buffer_size()?;
        let scale = f64::from(state.buffer_scale());
        let transform = state.buffer_transform();
        // The protocol's mapping, not Smithay's `Rectangle::to_buffer`, which crops the other side of a buffer under a
        // quarter turn (`gnoblin_render_frame::geometry::surface_to_buffer`).
        let [x, y, width, height] = gnoblin_render_frame::geometry::surface_rect_in_buffer(
            transform,
            [view.src.loc.x, view.src.loc.y, view.src.size.w, view.src.size.h],
            [f64::from(size.w), f64::from(size.h)],
        );
        Some((
            (*buffer).clone(),
            Content {
                src: RectF::new(x * scale, y * scale, width * scale, height * scale),
                size: Size::new(view.dst.w.max(0).unsigned_abs(), view.dst.h.max(0).unsigned_abs()),
                transform,
            },
        ))
    })
    .flatten()
}

/// What the surface's commits have damaged in its buffer, as Smithay's renderer state recorded them.
///
/// The composer asks the snapshot what changed since the last one it saw, which is how a renderer that keeps a texture
/// uploads only the damaged rectangles. A surface that has no renderer state has none, and its pixels are then reported
/// whole.
pub(crate) fn committed_damage(surface: &WlSurface) -> BufferDamage {
    with_renderer_surface_state(surface, |state| state.damage()).unwrap_or_else(BufferDamage::empty)
}

impl State {
    /// Makes the wl_seat globals match the seat nodes in the scene: one global per seat node,
    /// named as the node is, created when the node appears and removed when it leaves.
    fn reconcile_seats(&mut self) {
        let wanted: std::collections::BTreeMap<gnoblin_types::NodeId, String> = self
            .composer
            .with_scene(|scene| scene.seat_names().map(|(id, name)| (id, name.to_owned())).collect());
        let gone: Vec<gnoblin_types::NodeId> = self
            .extra_seats
            .keys()
            .filter(|id| !wanted.contains_key(id))
            .copied()
            .collect();
        for id in gone {
            if let Some(seat) = self.extra_seats.remove(&id)
                && let Some(global) = seat.global()
            {
                self.display_handle.remove_global::<State>(global);
            }
        }
        for (id, name) in wanted {
            if self.extra_seats.contains_key(&id) {
                continue;
            }
            let mut seat: Seat<Self> = self.seat_state.new_wl_seat(&self.display_handle, name);
            // The seat's own pointer carries the plugin's inputs to windows; the main
            // seat's pointer and its focus are never touched by them.
            seat.add_pointer();
            self.extra_seats.insert(id, seat);
        }
    }
}

impl State {
    /// Delivers the pointer inputs the applied transactions sent: each goes to the client of
    /// its window on the named seat's own pointer, so the main seat's focus is untouched. A
    /// window with no surface yet, or a seat that is gone, takes nothing.
    fn deliver_seat_inputs(&mut self) {
        let time = InputTime::now();
        for input in self.tree.take_inputs() {
            let Some(seat) = self.extra_seats.get(&input.seat) else {
                continue;
            };
            let Some(pointer) = seat.get_pointer() else {
                continue;
            };
            let surface = self
                .composer
                .window_of_node(input.node)
                .and_then(|window| self.surface_of(window))
                .map(|surface| self.pointer_focus_of(surface));
            let serial = SERIAL_COUNTER.next_serial();
            let origin = SmithayPoint::from((0.0, 0.0));
            match input.input {
                PointerInput::Leave => {
                    pointer.motion(
                        self,
                        None,
                        &MotionEvent {
                            location: origin,
                            serial,
                            time,
                        },
                    );
                }
                PointerInput::Motion { x, y } => {
                    pointer.motion(
                        self,
                        surface.map(|surface| (surface, origin)),
                        &MotionEvent {
                            location: SmithayPoint::from((x, y)),
                            serial,
                            time,
                        },
                    );
                }
                PointerInput::Button { x, y, button, pressed } => {
                    if let Some(surface) = surface.filter(|s| pointer.current_focus().as_ref() != Some(s)) {
                        pointer.motion(
                            self,
                            Some((surface, origin)),
                            &MotionEvent {
                                location: SmithayPoint::from((x, y)),
                                serial,
                                time,
                            },
                        );
                    }
                    let serial = SERIAL_COUNTER.next_serial();
                    pointer.button(
                        self,
                        &ButtonEvent {
                            serial,
                            time,
                            button,
                            state: if pressed {
                                ButtonState::Pressed
                            } else {
                                ButtonState::Released
                            },
                        },
                    );
                }
                PointerInput::Scroll { x, y, dx, dy } => {
                    if let Some(surface) = surface.filter(|s| pointer.current_focus().as_ref() != Some(s)) {
                        pointer.motion(
                            self,
                            Some((surface, origin)),
                            &MotionEvent {
                                location: SmithayPoint::from((x, y)),
                                serial,
                                time,
                            },
                        );
                    }
                    let mut frame = AxisFrame::new(time).source(AxisSource::Continuous);
                    if dx != 0.0 {
                        frame = frame.value(Axis::Horizontal, dx);
                    }
                    if dy != 0.0 {
                        frame = frame.value(Axis::Vertical, dy);
                    }
                    pointer.axis(self, frame);
                }
            }
            pointer.frame(self);
        }
    }
}

impl Host for State {
    fn begin_frame(&mut self) {
        self.begin_frame_reading(&mut |_| None);
    }

    fn begin_frame_reading(&mut self, reader: &mut gnoblin_backend::render::compose::ReadDmabuf<'_>) {
        // The surface trees of the windows that changed reach the composer before it reports its own changes and
        // takes its damage, so a popup that committed since the last frame is drawn in this one.
        self.flush_surface_trees();
        // A plugin's pointer-chord drags are told of the pointer's latest place once per frame, ahead of the
        // frame's tree work so the batch that frame publishes carries it.
        self.flush_pointer_captures();
        self.refresh_seat_grab();
        // A client's cursor surface that committed is read again, through the reader for a GPU buffer.
        self.refresh_cursor_surface(reader);
        // The pointer may have moved since the last frame; its old and new places are
        // damaged before the damage is taken.
        let redraw = std::mem::take(&mut self.cursor_shape_changed);
        self.update_cursor(redraw);
        // So is the drag icon's, which follows the pointer or the touch point that drags.
        self.update_drag_icon();
        for node in self.composer.take_tree_ready() {
            log::debug!(area = "window", %node, "the window is announced to the plugin as ready");
            self.tree.ready(node);
            self.deliver_asks_before_node(node);
        }
        for node in self.composer.take_lock_requested() {
            self.tree.requested(node);
        }
        // The plugin's animations that ended by the compositor's clock since the last frame lead this frame's batch.
        for end in self.composer.take_plugin_track_ends() {
            self.tree.track_ended(end);
        }
        // A window's node is created on the frame after it maps, so the focus is published
        // again here once the node it names exists.
        let focused = self.keyboard_focus_window();
        self.composer.set_main_seat_focus(focused);
        // A window held for its placement keeps its configures until this frame's tree work is done, so the transaction that
        // ends its hold and the ones after it in this frame reach its client as one configure.
        self.hold_configures_of_placing();
        // The tree's transactions apply to the scene the composer draws from, before the
        // damage is taken, so a transaction applied here draws in this frame.
        self.drain_tree();
        // A plugin that drags a window answers the motion this drain told it of, and its answer is waited for, briefly,
        // so it is drawn in this frame and not the next.
        self.await_drag_answer();
        self.follow_plugin_seat_focus();
        // The plugin's answers to window requests: its `close` calls, then the state and size it wrote.
        let window_calls = self.tree.take_window_calls();
        self.run_window_calls(window_calls);
        // The plugin's output configurations wait for the loop, which holds the backend they drive.
        let output_calls = self.tree.take_output_calls();
        self.queue_output_applies(output_calls);
        let window_writes = self.tree.take_window_writes();
        self.answer_window_writes(window_writes);
        self.follow_decorations_available();
        // The workspace list a panel reads follows what the plugin wrote to the seat and the outputs the session has.
        gnoblin_wayland_protocols::ext_workspace_v1::follow(self);
        self.follow_frame_policies();
        // The popups, subsurfaces and layer surfaces the plugin placed, restacked or hid in those transactions.
        self.follow_surface_overrides();
        // The X11 windows the plugin restacked in those transactions, restacked in the X server.
        self.follow_x11_stacking();
        // A node those transactions placed, moved or took from under a still pointer is entered or left now.
        self.refresh_plugin_hover();
        // The cursor the plugin wrote in this frame's transactions is the one the frame draws.
        self.follow_plugin_cursor();
        // The power and the black the plugin asked of each output in those transactions.
        self.follow_screen_switches();
        // What the plugins reserved on each output in those transactions joins what its layer surfaces reserve.
        self.refresh_reserved();
        // A closed window the plugin kept for its close animation goes when the session locks or the plugin host leaves.
        self.follow_lingering();
        // A corner that fired is released when the session locks or the plugin grabs the pointer.
        self.follow_hot_regions();
        self.reconcile_seats();
        let claims = self.tree.take_claims();
        let authentications = self.tree.take_authentications();
        self.begin_authentications(authentications);
        // A plugin that detached took its claims with it. They go before this frame's claims apply, so the plugin
        // that replaced it, whose first claims may be in this same frame, keeps the ones it makes.
        if let Some(kept) = self.tree.take_reaped() {
            self.release_plugin_claims(&kept);
        }
        let lock_calls = self.tree.take_lock_calls();
        self.run_lock_calls(&lock_calls);
        self.apply_claims(claims);
        let destroyed = self.tree.take_destroyed();
        self.release_seat_nodes(&destroyed);
        self.deliver_seat_inputs();
        // Placement follows the plugin's hold as the drain left it. A hand-over moves windows, and the places the
        // observation and the lists publish are read after this frame, so they are published now and not as a side
        // effect of whichever frame is presented next. So are the workspaces when the desktop wrote to the seat what they
        // are called, where they are shown or which is active.
        let placed = self.composer.follow_placement();
        if placed || self.observed_workspaces() != self.published_workspaces {
            self.publish();
        }
        // A window those transactions or the placement moved or resized has its reactive popups placed again.
        self.follow_popup_parents();
        // Placement may have moved, made or removed what is under a pointer that has not moved (a window the plugin
        // placed, the frame round it, which moved with it): the client and the plugin node under it now hear their enter.
        self.refresh_pointer_focus();
        self.refresh_plugin_hover();
        // A node whose effects the renderer cannot draw says so in its read-only `skipped` list.
        self.composer.publish_skipped_effects();
        // A size whose pictures the plugin has painted, or whose wait is over, is sent to its client now.
        self.release_size_holds();
        // A window whose hold ended is sent the one configure it kept, with everything the plugins wrote for it.
        self.send_held_configures();
        // The configures the tree work queued (a size or a state the plugin wrote) go out now, before the frame is
        // drawn: a client that redraws for one has the whole frame period to commit, where a flush after the draw left
        // it the remainder, and its commit missed the next frame whenever the draw took longer than that.
        self.flush();
        // A client that answers its configure quickly commits the new size in this frame, before the damage is taken.
        // So does the frame the plugin lays out round a window for the size it wrote, in its next transaction.
        let resized = !self.configured.is_empty();
        let since = Instant::now();
        self.await_configured_commits();
        self.await_frame_parts(resized, since);
        // The commit wait may have taken a commit of a subsurface or a popup, which reaches the picture only when its
        // window's tree is built again. It is built now, so the frame draws every commit whose frame callback it answers.
        self.flush_surface_trees();
        // A View drawn on the CPU at a scale other than 1 draws the picture a capture reads only while one reads it, and
        // a window has a picture only while one reads it.
        let (captured, captured_windows) = if self.capture_allowed() {
            (self.viewed(), self.viewed_windows())
        } else {
            Default::default()
        };
        self.composer.set_captured_views(captured);
        self.composer.set_captured_windows(&captured_windows);
        // The damage is taken once for every output, because the backend renders one
        // output at a time and a per-output take would clear the others' damage.
        self.composer.begin_frame_reading(reader);
        // The plugin's lock screen is drawn over the cover, so a change to it describes the cover again.
        if self.composer.take_lock_ui_changed() && self.lock.state() != LockState::Unlocked {
            self.lock_tables.forget_painted();
        }
        // A View the composer drew again has no read-back of its old picture left for a consumer to find.
        self.sync_view_readbacks();
        // And the picture a reader copies is the one this frame drew: a copy asked for after the frame that applied a
        // `secure` mark must never read the picture drawn before it. The loop's own publish (`poll_capture`) runs
        // before the frame draws, so it alone would serve the old picture for one more turn.
        self.publish_view_pictures();
        // A View's picture is final for this frame, so a plugin's `capture` writes what the View shows now.
        let view_captures = self.tree.take_view_captures();
        self.run_view_captures(view_captures);
        self.last_frame = None;
    }

    fn frame(&mut self, output: OutputId, frame: &mut OutputFrame) -> bool {
        // The plugins' frame hooks run before the output's frame is composed; one that asks for frames damages the output, so
        // this frame is drawn and the next one is due.
        self.plugin_frame_before(output);
        // However the output is described below, the backend asked for its frame: the damage the iteration took for it
        // is spent here. An output nobody asks for keeps its damage for the iteration that does.
        self.composer.frame_asked(output);
        // An output with no place of its own shows its source's picture or black; the scene knows nothing of it.
        if let Some(shadow) = self.output_policy.shadow(output) {
            return self.shadow_frame(shadow, frame);
        }
        // An output the plugin blacked out shows black, once, and nothing of the scene.
        if let Some(changed) = self.black_out_frame(output, frame) {
            return changed;
        }
        // `compose` and `cover_frame` clear the frame, and clearing drops the magnified view
        // and colour transform, so the settings are applied after them. A locked session
        // draws no accessibility, so the lock cover reads the same whatever the user has set.
        // The plugin's colour transform of the output (a night light, the screen's `colour_matrix`) applies after the
        // accessibility filter, and on the lock cover too.
        let screen_colour = self.screen_colour(output);
        let settings = if self.lock.state() == LockState::Unlocked {
            crate::server::VisualAccessibilitySettings {
                magnifier_zoom: self.composer.zoom(),
                colour_matrix: crate::screen_switches::then_colour(self.composer.colour_filter(), screen_colour),
            }
        } else {
            crate::server::VisualAccessibilitySettings {
                colour_matrix: screen_colour,
                ..crate::server::VisualAccessibilitySettings::default()
            }
        };
        let changed = if self.lock.state() == LockState::Unlocked {
            let changed = self.composer.compose(output, frame);
            // A client's drag icon is drawn over everything the composer drew, and under the cursor.
            self.push_drag_icon(output, frame);
            changed
        } else {
            self.cover_frame(output, frame)
        };
        apply_visual_accessibility(settings, self.output_rect(output), self.pointer_position, frame);
        if changed {
            self.last_frame = Some((output, frame.damage().to_vec()));
            // The clients are told to draw their next frame as soon as this one is decided, before it is drawn, so a
            // slow draw does not shorten the time they have for the next. Once per iteration, for every window shown,
            // and also after the commit wait answered early: a commit that wait took asked for the client's next
            // callback, and a window whose hold ended since was skipped, and this frame draws both. An answer takes the
            // callbacks it answers, so none is answered twice.
            if !self.frame_answered {
                self.frame_answered = true;
                self.send_frame_callbacks(crate::frame::frame_time());
                self.flush();
            }
        }
        // The frame draws its cursor above every layer, so a pointer shown while locked
        // would sit over the cover. A locked output shows no pointer.
        let cursor = if self.lock.state() == LockState::Unlocked {
            self.pointer_cursor(output)
        } else {
            None
        };
        frame.set_cursor_image(cursor);
        // The modal overlay is the last layer on the output it covers. `compose` and
        // `cover_frame` clear the frame first, so a cleared or moved modal leaves no stale
        // overlay behind. A locked session draws no modal: the cover is what the output shows.
        if let Some(modal) = self.active_modal().filter(|modal| modal.output() == output) {
            frame.push_layer(Layer::Overlay(modal.overlay().clone()));
        }
        changed
    }

    fn drawn(&mut self, output: OutputId, frame: &mut OutputFrame) {
        self.composer.shader_drawn(frame);
        self.plugin_frame_drawn(output);
    }

    fn presented(&mut self, output: OutputId, presentation: Option<gnoblin_backend::Presentation>) {
        let shown = presentation.as_ref().map(|presentation| presentation.time);
        // A report for a frame the host never queued (it described nothing of it) has no draw time to credit.
        if self.answer_presentation(output, presentation) {
            self.frame_shown(output, shown.is_some(), shown);
        }
    }

    fn input(&mut self, event: InputEvent) {
        let time = InputTime::now();
        // A keyboard's layout and modifier state are not input a person made: they are the seat's, applied whatever takes
        // the keys now (a modal), and they count as no activity.
        let event = match event {
            InputEvent::Keymap { keymap, .. } => return self.set_device_keymap(keymap),
            InputEvent::Modifiers {
                depressed,
                latched,
                locked,
                group,
                ..
            } => return self.set_device_modifiers(depressed, latched, locked, group),
            event => event,
        };
        // The plugins' input filters see the event before anything routes it, and what they inject is routed right after it. The
        // routing below runs once for the filtered event and once for each injected one, none of which meets the filters again.
        if !self.input_filtered {
            let filtered = self.filter_input(crate::plugin_hooks::HookedInput::Event(event));
            self.route_filtered(filtered.event.into_iter().chain(filtered.injected));
            return;
        }
        if self.intercept_input(&event) {
            return;
        }
        match event {
            InputEvent::PointerMotion { output, position, .. } => {
                let Some(entry) = self.outputs.iter().find(|entry| entry.backend == output) else {
                    log::debug!(area = "input", output = ?output, "an absolute point names an output the seat does not have");
                    return;
                };
                let position = SmithayPoint::from((
                    f64::from(position.x + entry.rect.x),
                    f64::from(position.y + entry.rect.y),
                ));
                let delta = position - self.pointer_position;
                // The first position a device gives the pointer places it, and a pointer that was never anywhere has
                // travelled from nowhere: reporting the distance from the layout's corner would be a vector nothing
                // moved by.
                let travelled = self.pointer_placed;
                // A locked pointer does not move: its whole motion becomes a relative
                // vector for the client that asked for the lock, and nothing else changes.
                // A modal is answered with the pointer, so under one neither the lock nor a
                // confinement holds it.
                let modal = self.active_modal().is_some();
                if !modal && self.locked_surface().is_some() {
                    self.send_relative_motion(delta, time);
                    return;
                }
                let position = if modal { position } else { self.confine(position) };
                // The vector goes out with the position, in its frame, so a client that only wants
                // relative motion does not have to difference two positions.
                self.move_pointer_by(position, travelled.then_some(delta), time);
            }
            InputEvent::PointerMotionRelative { dx, dy, .. } => {
                // A relative device states a delta rather than a position, which is what
                // a mouse and an EI client both send. It is the vector a client that asked
                // for relative motion hears, whatever becomes of the pointer: a locked
                // pointer does not move, and one held at the edge of a layout or a
                // confinement still reports the whole motion.
                let delta = SmithayPoint::from((f64::from(dx), f64::from(dy)));
                let modal = self.active_modal().is_some();
                if !modal && self.locked_surface().is_some() {
                    self.send_relative_motion(delta, time);
                    return;
                }
                // The delta is applied to the position the seat holds and the result is kept
                // inside the layout, so a fast move stops at an edge instead of leaving every
                // output, and then inside the region a client confined the pointer to.
                let wanted = self.within_layout(self.pointer_position + delta);
                let position = if modal { wanted } else { self.confine(wanted) };
                self.move_pointer_by(position, Some(delta), time);
            }
            InputEvent::PointerLeave => {
                self.plugin_pointer(None);
                let pointer = self.pointer.clone();
                let serial = SERIAL_COUNTER.next_serial();
                pointer.motion(
                    self,
                    None,
                    &MotionEvent {
                        location: self.pointer_position,
                        serial,
                        time,
                    },
                );
                pointer.frame(self);
                self.update_pointer_constraints();
            }
            InputEvent::PointerButton {
                device,
                button,
                pressed,
            } => {
                // An observation of the buttons hears every edge, wherever it goes next.
                self.observe_button(button, pressed);
                // A button a claimed pointer chord matches is the plugin's: neither a client nor a plugin node
                // hears it, and the plugin hears the drag it starts instead.
                if self.route_pointer_button(device, button, pressed, time) {
                    return;
                }
                // A press or release over a plugin node, or over a window while the plugin host holds the tree, is an
                // edge the plugin reads: its focus and raise policy follows the window's. Otherwise the window-manager
                // provider decides what a press on a window does (`activate_at`).
                //
                // A press that lands on a node of the plugin's own holds it, as an implicit grab does, until that button
                // is released: the node hears the motion and the release wherever the pointer has gone, so a drag that
                // starts on a thin resize handle or on a titlebar is not lost when the pointer leaves it.
                let held = self.plugin_grab.map(|(node, _)| node);
                let target = match held {
                    Some(node) => self.grab_local(node).map(|local| (node, local)),
                    None => self.pointer_target(self.pointer_position),
                };
                log::debug!(
                    area = "pointer",
                    button,
                    pressed,
                    held = ?self.plugin_grab,
                    target = ?target,
                    window = ?target.and_then(|(node, _)| self.composer.window_of_node(node)),
                    surface = ?self.pointer_surface(),
                    "a pointer button and what it picked"
                );
                if pressed && held.is_none() {
                    self.layer_press(self.pointer_position);
                    self.plugin_grab = target
                        .filter(|(node, local)| self.is_grabbable(*node, *local))
                        .map(|(node, _)| (node, button));
                }
                if let Some((node, local)) = target {
                    let (x, y) = (local.x, local.y);
                    let input = if pressed {
                        TreeInput::Press { x, y, button }
                    } else {
                        TreeInput::Release { x, y, button }
                    };
                    self.tree.input(node, input);
                } else if pressed {
                    self.activate_under_pointer();
                }
                let released_grab = !pressed && self.plugin_grab.is_some_and(|(_, started)| started == button);
                if released_grab {
                    self.plugin_grab = None;
                }
                let request_drag = self.request_drag_holds_pointer();
                let pointer = self.pointer.clone();
                let serial = SERIAL_COUNTER.next_serial();
                // A button serial is the one an application names in
                // `xdg_activation_token.set_serial`, so it has to be remembered.
                self.activation.remember_serial(u32::from(serial));
                pointer.button(
                    self,
                    &ButtonEvent {
                        serial,
                        time,
                        button,
                        state: if pressed {
                            ButtonState::Pressed
                        } else {
                            ButtonState::Released
                        },
                    },
                );
                // A pointer a grab let go of is given the surface it is over now.
                if released_grab {
                    self.move_pointer(self.pointer_position, time);
                }
                // A drag a client's request started ends with the last button released, and the pointer is given the
                // surface it is over now.
                if request_drag && !self.request_drag_holds_pointer() {
                    self.move_pointer(self.pointer_position, time);
                }
                // A press or release is a group of its own, and a client that bound `wl_pointer` at version 5 or
                // later applies nothing of it before the frame that closes the group.
                pointer.frame(self);
            }
            InputEvent::Key {
                device,
                keycode,
                pressed,
            } => {
                let serial = SERIAL_COUNTER.next_serial();
                self.activation.remember_serial(u32::from(serial));
                let state = if pressed {
                    gnoblin_types::KeyState::Pressed
                } else {
                    gnoblin_types::KeyState::Released
                };
                // The whole delivery rule is in `dispatch_key`: the router decides whether
                // the edge belongs to a grab, a binding or the client, and only a client
                // edge reaches the seat. The evdev-to-X11 offset is applied there too, so
                // a client's `wl_keyboard.key` is the code the protocol defines.
                self.dispatch_key(device, keycode, state, serial, time);
            }
            // A scroll goes to the client the pointer is over. The value is in 1/120 of a step, so
            // it is both the discrete `v120` value and, scaled, the pixel distance. The backend
            // cannot tell a wheel from a touchpad finger, so the source is the wheel: a client
            // that smooths scrolling still gets the exact fractional steps. A scroll that moved
            // nothing sends nothing, so a client never sees an empty frame.
            // A turn a plugin's scroll claim takes (`<Super>ScrollDown`) is the plugin's and that axis reaches no client.
            InputEvent::PointerAxis {
                device,
                horizontal,
                vertical,
            } => {
                let (horizontal, vertical) = self.route_scroll_claims(device, horizontal, vertical);
                self.route_scroll(
                    gnoblin_wayland_protocols::zwlr_virtual_pointer_v1::ScrollFrame::wheel(horizontal, vertical),
                    time,
                );
            }
            // A gesture a plugin claimed goes to that plugin and to no client; any other is dropped, and none reaches a
            // client. While the session is locked no claim takes a gesture: the lock screen is the hard boundary.
            InputEvent::Touchpad(sample) => {
                let lock = if self.lock.state() == LockState::Unlocked {
                    gnoblin_input::GestureLock::Unlocked
                } else {
                    gnoblin_input::GestureLock::Locked
                };
                let device = self.keyboard_tables.router.device_name(sample.device);
                if let crate::touchpad::TouchpadRoute::Claimed(delivery) =
                    self.touchpad_gestures.route_from(self.clock, lock, device, sample)
                {
                    self.tree.gesture(NodeId::new(delivery.holder), delivery);
                }
            }
            InputEvent::Touch {
                output,
                slot,
                position,
                phase,
                ..
            } => {
                let Some(entry) = self.outputs.iter().find(|entry| entry.backend == output) else {
                    return;
                };
                let rect = entry.rect;
                let location = SmithayPoint::from((f64::from(position.x + rect.x), f64::from(position.y + rect.y)));
                // An observation of touch hears every point, wherever it goes next.
                let step = match phase {
                    TouchPhase::Down => crate::tree_frame::TouchStep::Down,
                    TouchPhase::Motion => crate::tree_frame::TouchStep::Motion,
                    TouchPhase::Up => crate::tree_frame::TouchStep::Up,
                    TouchPhase::Cancel => crate::tree_frame::TouchStep::Cancel,
                };
                self.observe_touch(step, slot, location.x, location.y);
                // A grab that takes touch takes a point that goes down while it holds, until that point lifts.
                if self.route_grab_touch(slot, PointF::new(location.x, location.y), phase) {
                    return;
                }
                // A touchscreen gesture a plugin claimed takes the points from its begin until the last one lifts.
                if self.route_touch_gesture(rect, slot, (location.x, location.y), phase) {
                    return;
                }
                self.touch_input(slot, location, phase, time);
            }
            // A device joining or leaving changes no focus or pointer state; the seat records it, tells the
            // router its name and publishes the list. The release a removal sends for the buttons and touches
            // it held came before this event.
            InputEvent::DeviceAdded { device } => self.device_added(device),
            InputEvent::DeviceRemoved { id } => self.device_removed(id),
            // Taken before the gates, above.
            InputEvent::Keymap { .. } | InputEvent::Modifiers { .. } => {}
            // A drawing tablet's tool goes to the client under it and its pad to the client with the keyboard; a tool
            // moves no pointer. A grab that takes tablets takes a tool that comes near while it holds.
            InputEvent::Tablet(event) => {
                if !self.route_grab_tablet(&event) {
                    gnoblin_wayland_protocols::zwp_tablet_v2::input(self, event);
                }
            }
        }
    }

    fn host_selection(&mut self, target: gnoblin_backend::SelectionTarget, mime_types: Option<Vec<String>>) {
        self.host_selection_changed(target, mime_types);
    }

    fn session_selection_wanted(
        &mut self,
        target: gnoblin_backend::SelectionTarget,
        mime_type: String,
        fd: std::os::fd::OwnedFd,
    ) {
        self.session_selection_read(target, mime_type, fd);
    }
}

/// What the plugins' hit tests made of a point (`State::hooked_pick`).
#[derive(Clone, Copy, Debug)]
enum HookedPick {
    /// A pickable window, with the point in its node's local space.
    Window(WindowId, PointF),
    /// A node of the tree's holder, with the point in its local space.
    Node(NodeId, PointF),
    /// Nothing takes the pointer.
    Nothing,
}

impl State {
    /// What the plugins' hooks left the loop: the globals of the protocols they serve are advertised or removed, and the events
    /// and errors they queued are sent.
    pub(crate) fn plugin_hooks_turn(&mut self) {
        let handle = self.display_handle.backend_handle();
        let hooks = self.plugin_hooks.clone();
        hooks.reconcile_globals(&handle, &mut self.plugin_globals);
        hooks.drain_protocols(&handle, self);
    }
}

impl std::fmt::Debug for State {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("State")
            .field("windows", &self.windows.len())
            .field("outputs", &self.outputs.len())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod visual_accessibility_tests {
    //! The magnifier and colour filter reach each output's frame, and nowhere else.

    use super::*;
    use crate::server::VisualAccessibilitySettings;
    use gnoblin_render_frame::frame::MIN_ZOOM;

    /// A 1920 by 1080 output at the origin, and a second one to its right.
    fn left_output() -> Rect {
        Rect::new(0, 0, 1920, 1080)
    }

    fn right_output() -> Rect {
        Rect::new(1920, 0, 1280, 720)
    }

    /// A layout point, for a pointer somewhere on the desktop.
    fn point(x: f64, y: f64) -> SmithayPoint<f64, Logical> {
        SmithayPoint::from((x, y))
    }

    /// A point on no output, so a view is centred on the middle of its output.
    fn nowhere() -> SmithayPoint<f64, Logical> {
        point(-100.0, -100.0)
    }

    /// Settings that magnify by `zoom` and apply no colour transform.
    fn zoomed(zoom: f32) -> VisualAccessibilitySettings {
        VisualAccessibilitySettings {
            magnifier_zoom: Some(zoom),
            colour_matrix: None,
        }
    }

    #[test]
    fn the_default_settings_leave_the_frame_unchanged() {
        let mut frame = OutputFrame::new();
        apply_visual_accessibility(
            VisualAccessibilitySettings::default(),
            Some(left_output()),
            nowhere(),
            &mut frame,
        );
        assert!(frame.view().is_none(), "no magnifier by default");
        assert!(frame.colour_matrix().is_none(), "no colour transform by default");
    }

    #[test]
    fn a_zoom_of_one_is_the_identity() {
        assert!(magnifier_view(MIN_ZOOM, left_output(), point(100.0, 100.0)).is_none());
        let mut frame = OutputFrame::new();
        apply_visual_accessibility(zoomed(1.0), Some(left_output()), point(100.0, 100.0), &mut frame);
        assert!(frame.view().is_none());
    }

    #[test]
    fn a_zoom_that_is_not_a_number_is_not_applied() {
        assert!(magnifier_view(f32::NAN, left_output(), nowhere()).is_none());
    }

    #[test]
    fn with_no_pointer_on_the_output_the_view_is_centred() {
        let left = magnifier_view(2.0, left_output(), nowhere()).expect("a view for 2x");
        assert_eq!((left.zoom, left.centre_x, left.centre_y), (2.0, 960.0, 540.0));
        let right = magnifier_view(2.0, right_output(), nowhere()).expect("a view for 2x");
        assert_eq!((right.zoom, right.centre_x, right.centre_y), (2.0, 640.0, 360.0));
    }

    #[test]
    fn the_centre_follows_the_pointer_on_its_output() {
        // Left output: the pointer at (500, 300) is inside the clamp range for 2x.
        let left = magnifier_view(2.0, left_output(), point(500.0, 300.0)).expect("a view");
        assert_eq!((left.centre_x, left.centre_y), (500.0, 300.0));
        // Right output: the origin is (1920, 0), so the pointer is at local (400, 300).
        let right = magnifier_view(2.0, right_output(), point(2320.0, 300.0)).expect("a view");
        assert_eq!((right.centre_x, right.centre_y), (400.0, 300.0));
    }

    #[test]
    fn the_centre_is_clamped_at_each_edge() {
        // At 2x the visible area is half the output, so the centre stays 480 by 270 from the
        // top left and 480 by 270 from the bottom right of a 1920 by 1080 output.
        let top_left = magnifier_view(2.0, left_output(), point(5.0, 5.0)).expect("a view");
        assert_eq!((top_left.centre_x, top_left.centre_y), (480.0, 270.0));
        let bottom_right = magnifier_view(2.0, left_output(), point(1915.0, 1075.0)).expect("a view");
        assert_eq!((bottom_right.centre_x, bottom_right.centre_y), (1440.0, 810.0));
    }

    #[test]
    fn a_pointer_on_a_neighbour_does_not_move_this_output_view() {
        // The pointer is on the left output, so the right output stays on its own middle.
        let right = magnifier_view(2.0, right_output(), point(100.0, 100.0)).expect("a view");
        assert_eq!((right.centre_x, right.centre_y), (640.0, 360.0));
    }

    #[test]
    fn the_zoom_reaches_the_frame_of_its_own_output_only() {
        // The pointer is on the left output, so only the left frame's view follows it.
        let mut left = OutputFrame::new();
        apply_visual_accessibility(zoomed(2.0), Some(left_output()), point(500.0, 300.0), &mut left);
        let mut right = OutputFrame::new();
        apply_visual_accessibility(zoomed(2.0), Some(right_output()), point(500.0, 300.0), &mut right);
        assert_eq!(
            left.view().map(|view| (view.centre_x, view.centre_y)),
            Some((500.0, 300.0))
        );
        assert_eq!(
            right.view().map(|view| (view.centre_x, view.centre_y)),
            Some((640.0, 360.0))
        );
    }

    #[test]
    fn an_unknown_output_is_drawn_unmagnified() {
        let mut frame = OutputFrame::new();
        apply_visual_accessibility(zoomed(2.0), None, nowhere(), &mut frame);
        assert!(frame.view().is_none());
    }

    #[test]
    fn the_colour_filter_reaches_the_frame() {
        let invert = [
            [-1.0, 0.0, 0.0, 0.0, 1.0],
            [0.0, -1.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, -1.0, 0.0, 1.0],
            [0.0, 0.0, 0.0, 1.0, 0.0],
        ];
        let settings = VisualAccessibilitySettings {
            magnifier_zoom: None,
            colour_matrix: Some(invert),
        };
        let mut frame = OutputFrame::new();
        apply_visual_accessibility(settings, Some(left_output()), nowhere(), &mut frame);
        assert_eq!(frame.colour_matrix().map(|matrix| matrix.rows), Some(invert));
    }

    #[test]
    fn a_rejected_colour_matrix_is_not_applied() {
        let mut bad = [[0.0f32; 5]; 4];
        bad[0][0] = f32::NAN;
        let settings = VisualAccessibilitySettings {
            magnifier_zoom: None,
            colour_matrix: Some(bad),
        };
        let mut frame = OutputFrame::new();
        apply_visual_accessibility(settings, Some(left_output()), nowhere(), &mut frame);
        assert!(frame.colour_matrix().is_none());
    }
}
