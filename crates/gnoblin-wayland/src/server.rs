//! Starting a session: the event loop, the socket and the run loop.
//!
//! The server owns three things that must stay separate: the calloop event loop, the
//! compositor state and the backend. They are separate so a backend can be replaced
//! without rebuilding the state, and so the state can be handed to the dispatcher
//! without handing it the loop.
//!
//! ## Why the loop is built this way
//!
//! `Display::dispatch_clients` needs `&mut Display` and `&mut State` at the same
//! time, and `Display` is generic over the state. Smithay's examples solve that with
//! an `unsafe` `get_mut` on a `calloop::generic::Generic<Display<State>>`. This crate
//! keeps the workspace's `unsafe_code = "forbid"` instead:
//!
//! - the display lives in [`State`] and is taken out for the duration of a dispatch
//!   ([`State::dispatch`](crate::State)), which is safe because nothing else can
//!   reach it then;
//! - the loop watches a duplicate of the display's poll file descriptor, which
//!   shares readiness with the original, so the source needs no access to the
//!   display at all.
//!
//! ## The socket
//!
//! The listening socket is a plain `UnixListener` at an explicit path, not
//! `ListeningSocketSource`, so a test can put it in its own temporary directory and
//! no environment variable has to be read or written. A session that wants the usual
//! location passes it in [`Config::socket_path`]; with no path the socket is
//! `gnoblin-wayland.sock` inside `$XDG_RUNTIME_DIR`, which is where clients look.

use std::collections::VecDeque;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::ping::{Ping, make_ping};
use smithay::reexports::calloop::{Error as CalloopError, EventLoop, Interest, Mode, PostAction};
use smithay::reexports::wayland_server::Display;
use smithay::reexports::wayland_server::backend::InitError;

use crate::clock::{Clock, SystemClock};
use crate::modal::{Modal, ModalEvent};
use gnoblin_backend::render::compose::Setting;
use gnoblin_backend::{Backend, BackendEvent, Host, InputEvent};
use gnoblin_cursor::{DEFAULT_CURSOR_SIZE, DEFAULT_CURSOR_THEME, ProviderKind};
use gnoblin_render_frame::image::Image;

use gnoblin_capture::{SessionId, Target};
use gnoblin_config::Protocols;
use gnoblin_output::LayoutError;
use gnoblin_types::{ClientId, OutputId, Rect, WindowId};
use gnoblin_wm_api::{WindowManager, WindowManagerFactory, WmOptions};

use crate::extension::{Extension, ExtensionError, TitlebarActions};
use crate::frame::{FrameStats, Screenshots};
use crate::glue::ClientState as WlCompositorClientState;
use crate::observation::{
    MenuAnchor, MenuSource, Observer, PresentAnswer, SessionSnapshot, WindowChange, WindowChangeRefusal, WindowVisual,
    WindowVisualRefusal,
};
use crate::protocols::capture_shared::{CastRefusal, CastStream};
use crate::state::State;
use gnoblin_wayland_api::access::ClientRole;
use gnoblin_wayland_protocols::ext_background_effect_v1::ExtBackgroundEffectV1ObservedBlurRect;
use gnoblin_wayland_protocols::ext_idle_notify_v1::IdleNotifyExt as _;

use crate::log;

/// The file a session binds when no socket path is configured.
///
/// The name is also the display name a client puts in `WAYLAND_DISPLAY`, which is why it is
/// public: the guardian publishes that variable to every later child, and a second spelling
/// here would be a session nothing can connect to.
pub const DEFAULT_SOCKET_NAME: &str = "gnoblin-wayland.sock";

/// The file name of the privileged socket, in the runtime directory.
///
/// Exported to the session's children as `GNOBLIN_PRIVILEGED_DISPLAY` so a tool the user
/// declares can name it as `WAYLAND_DISPLAY`. It is a separate socket from
/// [`DEFAULT_SOCKET_NAME`] so that the two cannot be confused in a `WAYLAND_DISPLAY`.
pub const DEFAULT_PRIVILEGED_SOCKET_NAME: &str = "gnoblin-wayland-privileged.sock";

/// How long [`ControlHandle::focus`] waits for the loop's answer.
///
/// A focus request is applied in the loop's next turn, so the wait is a scheduling
/// delay and not work; the limit exists so a stopped loop answers "no" instead of
/// hanging the caller.
pub const FOCUS_TIMEOUT: Duration = Duration::from_secs(2);

/// How long [`ControlHandle::output_apply`] waits for the loop's answer.
///
/// Unlike a focus, an output change is work: on hardware it allocates buffers and commits a modeset, which a panel
/// takes a second or two to settle. The limit exists so a stopped loop answers "no" instead of hanging the caller.
pub const OUTPUT_APPLY_TIMEOUT: Duration = Duration::from_secs(10);

/// How long [`ControlHandle::start_cast`] waits for the loop's answer.
///
/// Starting a stream connects to the PipeWire daemon and waits for it to give the stream a node,
/// which the export bounds at five seconds, so the wait is a little longer than that and no
/// longer than a caller should hold a consent answer.
pub const CAST_TIMEOUT: Duration = Duration::from_secs(8);

/// The pointer cursor a session draws: the theme name, its logical size and the
/// providers searched for it, in order.
///
/// The composition root fills it from the `cursor` section of the configuration. The
/// default is the built-in theme at the default size with the default provider order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CursorSettings {
    /// The theme name a provider looks up.
    pub theme: String,
    /// The logical size in pixels.
    pub size: u16,
    /// The providers, searched in order. The built-in arrow is always the last resort.
    pub providers: Vec<ProviderKind>,
}

impl Default for CursorSettings {
    fn default() -> Self {
        Self {
            theme: DEFAULT_CURSOR_THEME.to_owned(),
            size: DEFAULT_CURSOR_SIZE,
            providers: ProviderKind::DEFAULT_ORDER.to_vec(),
        }
    }
}

/// The `monitors` table the Wayland host applies: the privacy-screen request and the
/// global integer scale.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MonitorSettings {
    /// The privacy-screen request, or `None` to leave the outputs as they are.
    pub privacy_screen: Option<bool>,
    /// The integer scale new outputs start at, or `None` to follow the backend.
    pub global_scale: Option<u32>,
}

/// The visual accessibility a frame applies to an output, as the composer's `a11y.zoom` and `a11y.filter` settings hold
/// it.
///
/// The default is off: no magnification and no colour transform, so a frame is drawn as the clients painted it. Each
/// output takes its own view, so a magnifier centred on one output never moves another.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct VisualAccessibilitySettings {
    /// The magnification factor, or `None` for no magnifier. A factor of 1 is the identity and is treated as no
    /// magnifier.
    pub(crate) magnifier_zoom: Option<f32>,
    /// The colour transform rows, or `None` for colours left unchanged.
    pub(crate) colour_matrix: Option<[[f32; 5]; 4]>,
}

/// How a session is configured.
#[derive(Clone, Debug)]
pub struct Config {
    /// Where to listen for clients.
    ///
    /// [`None`] means `gnoblin-wayland.sock` inside `$XDG_RUNTIME_DIR`, which is
    /// where a client looks when it has no explicit socket. A test passes its own
    /// path so the run touches no shared directory.
    pub socket_path: Option<PathBuf>,
    /// Where the session's own processes connect.
    ///
    /// A connection accepted here is recorded as [`gnoblin_wayland_api::access::ClientRole::Privileged`]
    /// and may bind the privileged globals; a connection on the ordinary socket may
    /// not. [`None`] means a session with no privileged path, which is the safe
    /// default: nothing is privileged by accident.
    pub privileged_socket_path: Option<PathBuf>,
    /// The seat name clients see in `wl_seat.name`.
    pub seat_name: String,
    /// Whether the session offers `wp_fractional_scale_manager_v1`. Off, it is a host that states its scale only as the
    /// integer scale of `wl_output`, as Mutter does until fractional scaling is enabled, which is what a client of a
    /// session such as a nested one has to cope with. A test knob: the shipped session always offers it.
    pub fractional_scale: bool,
    /// The declared workspaces, one `id:name` item each, published on the main seat for the plugin to build from.
    pub workspace_names: Vec<String>,
    /// The window management options from the configuration document.
    pub wm: WmOptions,
    /// How long a client may leave a ping unanswered before its windows are marked
    /// unresponsive. Zero disables the liveness pings. The default is the configuration observer's
    /// ([`gnoblin_config::observer::CHECK_ALIVE_TIMEOUT_MS`]), so a session no observer configures and one whose
    /// observer sends the default agree.
    pub check_alive_timeout: Duration,
    /// How often each output's memory numbers (`gpu_memory_*`) are published to the tree. The first publication
    /// comes one period after the session starts. Zero never publishes them, which is what a test needs that reads the
    /// tree's serial: a publication is a change batch, so it advances the serial at a time the test does not choose.
    pub gpu_memory_period: Duration,
    /// The bounds on what clients and the session may hold (`gpu_memory::MemoryLimits`): per-client buffer bytes and
    /// surfaces, and the session's aggregate budget. A zero value turns that bound off.
    pub gpu_limits: crate::gpu_memory::MemoryLimits,
    /// Whether the tree accepts a `shader` effect (`compositor.user-shaders`). The seat publishes it as `user_shaders`; the tree
    /// host, which the compositor builds from the same value, does the refusing.
    pub user_shaders: bool,
    /// The sources the frame-cost watchdog refused for the session (`gnoblin_render_frame::shader::watchdog`). The composer adds to it; the
    /// tree host, which the compositor builds from a clone of the same list, answers a write of one `bad-value`.
    pub shader_refusals: gnoblin_render_frame::shader::watchdog::ShaderRefusals,
    /// The source of the session clock. The loop reads it once per turn and advances the
    /// session clock by the time elapsed since the previous turn, so idle and a rest focus
    /// fire without a caller advancing it. A test that must not depend on wall time passes a
    /// [`ManualClock`](crate::ManualClock) and moves it instead, or advances the session with
    /// [`Session::advance`].
    pub clock: Arc<dyn Clock>,
    /// A reader outside the loop that is told when the observable state changed.
    ///
    /// It is how the composition root feeds its object graph from the same
    /// snapshot every other reader sees, without a second description of the
    /// window state that could drift from this one.
    pub observer: Option<Arc<dyn Observer>>,
    /// The tree's queue, schema and publish hook. `TreeHooks::default` refuses every class
    /// and publishes nowhere.
    pub tree: crate::tree_frame::TreeHooks,
    /// Which globals the session advertises (`gnoblin.configure.protocols`).
    pub protocols: Protocols,
    /// The document's `input-sources`: the keyboard layouts the session can switch
    /// between, and whether a window remembers its own.
    ///
    /// [`None`] leaves the seat's keymap alone, which is what the configuration reference
    /// asks for a document that says nothing about layouts.
    pub input_sources: Option<gnoblin_config::InputSources>,
    /// The document's `input.keyboard`: repeat delay, repeat interval and XKB options.
    pub keyboard: Option<gnoblin_config::Keyboard>,
    /// The document's whole `input` section, given to the backend's devices when the session starts
    /// ([`Backend::set_input_settings`]); a later commit hands it over again through
    /// [`ControlHandle::set_input_settings`]. [`None`] configures no device.
    pub input: Option<gnoblin_config::Input>,
    /// The document's `shortcuts`: each named binding and the command it runs, or the plugin export it calls.
    pub shortcuts: Option<gnoblin_config::Shortcuts>,
    /// Where a shortcut whose action is `call` sends the call: the plugin host's table of exports, which the compositor that runs a
    /// plugin host gives. [`None`] in a session with no plugin host: such a shortcut logs that nothing can run it.
    pub export_calls: Option<ExportCalls>,
    /// The plugins' synchronous hooks and protocols (`crate::plugin_hooks`), which the compositor thread calls. The core library keeps
    /// one table for the process and registers into it as plugins ask; the default is an empty table, a session no plugin hooks.
    pub hooks: crate::PluginHooks,
    /// The document's `touchpad-gestures`, in declaration order.
    pub touchpad_gestures: Vec<gnoblin_config::Gesture>,
    /// A test seam: the process every window reports in place of its client's, so a test
    /// can name a process it chose. `None` reads each window's connection.
    pub window_process_override: Option<crate::WindowProcess>,
    /// The titlebar actions `window_management` declares.
    ///
    /// The redirect in `gnoblin-compat-wayland-gtk-shell1` maps a titlebar gesture to one of
    /// these three, and the session is what it asks, so the values travel with the
    /// session rather than with the adapter: one session, one set of actions.
    pub titlebar_actions: TitlebarActions,
    /// The pointer cursor the document declares: the theme, its logical size and the
    /// providers searched in order.
    pub cursor: CursorSettings,
    /// The `monitors` table: the privacy-screen request and the global integer scale.
    pub monitors: MonitorSettings,
    /// The compositor settings applied before the session serves, in order: the window motion, the magnifier and
    /// colour filter, the visual bell. Empty is every setting at the default, which is the motion the compositor
    /// always had and no magnifier, no colour filter and no flash. The providers that read them from a document
    /// (std's configuration observer, through `gnoblin-compositor`'s provider slots) fill it; [`ControlHandle::setting_set`] changes one live.
    pub settings: Vec<Setting>,
    /// The redirect adapters this session serves.
    ///
    /// Each one registers its globals before the loop runs. An empty list is a session
    /// with no redirect, which is a working session: no global is advertised and no
    /// adapter's code is linked in.
    pub extensions: Vec<Arc<dyn Extension>>,
    /// The PipeWire daemon's socket a screen cast connects to, or [`None`] for the daemon the
    /// environment names (`PIPEWIRE_REMOTE`, then `$XDG_RUNTIME_DIR/pipewire-0`). A test names
    /// its private daemon here, so it never reaches the user's own.
    pub pipewire_socket: Option<PathBuf>,
    /// What checks the lock's password, or [`None`] for PAM's `gnoblin-lock` service against the session user. A test
    /// names a scripted authenticator and the user it is asked about, so the lock is exercised without PAM.
    pub lock_check: Option<LockCheck>,
    /// Builds the window-manager provider the session starts with, or [`None`] for a session with no provider, which
    /// runs `NullWm`: windows at the origin and no focus policy. The default is [`None`]: this crate holds no stock
    /// provider. One registered later through `gnoblin-compositor`'s provider slots replaces it
    /// ([`ControlHandle::set_window_manager`]).
    pub window_manager: Option<WindowManagerFactory>,
}

/// An authenticator and the user it checks the lock's password for.
#[derive(Clone)]
pub struct LockCheck {
    /// Answers each password check.
    pub authenticator: Arc<dyn gnoblin_lock_auth::Authenticator>,
    /// The user the password is checked for; with none every attempt fails closed.
    pub user: Option<String>,
}

impl std::fmt::Debug for LockCheck {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LockCheck")
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

/// Where a `call` shortcut's call goes: a function the compositor gives, called on the loop with the shortcut's name, the export's
/// name and its arguments. It must not block: the plugin host runs the export on its own thread.
#[derive(Clone)]
pub struct ExportCalls(Arc<ExportCallFn>);

/// The function behind [`ExportCalls`]: `(shortcut, export, args)`.
type ExportCallFn = dyn Fn(&str, &str, &[String]) + Send + Sync;

impl ExportCalls {
    /// Calls go to `call(shortcut, export, args)`.
    pub fn new(call: impl Fn(&str, &str, &[String]) + Send + Sync + 'static) -> Self {
        Self(Arc::new(call))
    }

    /// Sends the call of `export` with `args` that the shortcut `shortcut` makes.
    pub(crate) fn call(&self, shortcut: &str, export: &str, args: &[String]) {
        (self.0)(shortcut, export, args);
    }
}

impl std::fmt::Debug for ExportCalls {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("ExportCalls").finish_non_exhaustive()
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            socket_path: None,
            privileged_socket_path: None,
            seat_name: "seat0".to_owned(),
            fractional_scale: true,
            workspace_names: Vec::new(),
            wm: WmOptions::default(),
            check_alive_timeout: Duration::from_millis(gnoblin_config::observer::CHECK_ALIVE_TIMEOUT_MS),
            gpu_memory_period: crate::gpu_memory::DEFAULT_PERIOD,
            gpu_limits: crate::gpu_memory::MemoryLimits::default(),
            user_shaders: true,
            shader_refusals: gnoblin_render_frame::shader::watchdog::ShaderRefusals::default(),
            clock: Arc::new(SystemClock),
            observer: None,
            tree: crate::tree_frame::TreeHooks::default(),
            protocols: Protocols::default(),
            input_sources: None,
            keyboard: None,
            input: None,
            shortcuts: None,
            export_calls: None,
            hooks: crate::PluginHooks::new(),
            touchpad_gestures: Vec::new(),
            titlebar_actions: TitlebarActions::default(),
            cursor: CursorSettings::default(),
            monitors: MonitorSettings::default(),
            extensions: Vec::new(),
            settings: Vec::new(),
            window_process_override: None,
            pipewire_socket: None,
            lock_check: None,
            window_manager: None,
        }
    }
}

/// Moves the backend's outputs from the `previous` global scale to the `next` one and returns
/// whether anything changed. `None` is the scale an output has when no global scale is set: its
/// backend's natural scale (a nested session's window has its host's), or the identity scale.
///
/// Only outputs still at the previous scale and with no scale of their own (`own_scale`, a scale their profile names) move,
/// so a scale a person, a client of `zwlr_output_management_v1` or a configuration section set is not overwritten by a
/// global change. The backend is the one source of output scale, so the zwlr heads and the `wl_output` globals agree. A
/// backend that refuses the change keeps its scale and says so in the log.
///
/// The session start and a live commit both run this, so a document committed after the
/// compositor started takes the same path as one read before it.
pub(crate) fn apply_global_scale(
    backend: &mut dyn Backend<State>,
    previous: Option<u32>,
    next: Option<u32>,
    own_scale: &dyn Fn(&gnoblin_backend::Output) -> bool,
) -> bool {
    if previous == next {
        return false;
    }
    let targets: Vec<_> = backend
        .outputs()
        .iter()
        .filter_map(|output| {
            let natural = backend
                .natural_scale(output.id)
                .unwrap_or(gnoblin_types::Scale::IDENTITY);
            let from = previous.map_or(natural, gnoblin_types::Scale::integral);
            let to = next.map_or(natural, gnoblin_types::Scale::integral);
            (output.scale == from && output.scale != to && !own_scale(output)).then_some((
                output.id,
                output.mode,
                to,
                output.supersample,
                output.orientation,
            ))
        })
        .collect();
    for (id, mode, to, supersample, orientation) in targets {
        if let Err(error) = backend.configure_output(id, mode, to, supersample, orientation) {
            log::warn!(area = "monitors", %error, scale = to.as_f64(), "global-scale refused; the output keeps its scale");
        }
    }
    true
}

/// Hands the document's `input` section to the backend's devices.
///
/// A backend with no devices of its own refuses, and the refusal is a line in the log and not a failure: a nested
/// session's devices are the host's, and the host applies its own settings to them.
fn apply_input_settings(backend: &mut dyn Backend<State>, input: &gnoblin_config::Input) {
    if let Err(refusal) = backend.set_input_settings(input) {
        log::debug!(area = "input", %refusal, backend = backend.name(), "the input settings were not applied to the backend's devices");
    }
}

/// A session that is ready to run.
pub struct Server {
    event_loop: EventLoop<'static, State>,
    state: State,
    backend: Box<dyn Backend<State>>,
    socket_path: PathBuf,
    control: Arc<Control>,
    frames: Arc<Mutex<FrameStats>>,
    clock: Arc<dyn Clock>,
    /// The global scale the outputs were last moved to, so a change moves them from the
    /// scale they have now.
    global_scale: Option<u32>,
}

impl Server {
    /// Starts a session: globals, outputs, socket and event-loop sources.
    ///
    /// Nothing runs until [`Server::run`], so a caller can read the socket path and
    /// the observation first, which is exactly what a test does.
    ///
    /// # Errors
    ///
    /// [`StartupError::EventLoop`] when the loop or its sources cannot be created,
    /// [`StartupError::Display`] when the Wayland display cannot be created,
    /// [`StartupError::Socket`] when the path cannot be bound,
    /// [`StartupError::Keyboard`] when the seat has no keymap, and
    /// [`StartupError::Layout`] when the backend's outputs cannot be laid out.
    pub fn new(backend: Box<dyn Backend<State>>, config: Config) -> Result<Self, StartupError> {
        Self::start(backend, config, None)
    }

    /// Starts a session that also runs Xwayland.
    ///
    /// The session is a separate argument rather than a [`Config`] field because it is
    /// not a setting: it owns the process, the X11 connection and the window table, and it
    /// is the only thing in the server that cannot be compared or cloned. `None` in
    /// [`Server::new`] means no X11 support at all — no `xwayland-shell-v1`, no keyboard
    /// grab manager, no data device and no process — which is a different statement from
    /// "the server is not running yet", and that is what the session's status reports.
    ///
    /// # Errors
    ///
    /// The same as [`Server::new`].
    pub fn with_xwayland(
        backend: Box<dyn Backend<State>>,
        config: Config,
        xwayland: crate::xwayland::XwaylandSession,
    ) -> Result<Self, StartupError> {
        Self::start(backend, config, Some(xwayland))
    }

    fn start(
        mut backend: Box<dyn Backend<State>>,
        mut config: Config,
        xwayland: Option<crate::xwayland::XwaylandSession>,
    ) -> Result<Self, StartupError> {
        let event_loop: EventLoop<'static, State> = EventLoop::try_new().map_err(StartupError::EventLoop)?;
        let display: Display<State> = Display::new().map_err(StartupError::Display)?;

        // A duplicate of the poll file descriptor, so the loop source can be
        // `'static` and the display can stay in the state.
        let poll_fd = display.as_fd().try_clone_to_owned().map_err(StartupError::Io)?;

        let workspace_names = config.workspace_names;
        let global_scale = config.monitors.global_scale;
        apply_global_scale(backend.as_mut(), None, global_scale, &|_| false);
        // The devices the backend has, and the ones that arrive, take the document's settings from the first turn.
        if let Some(input) = &config.input {
            apply_input_settings(backend.as_mut(), input);
        }
        let outputs = backend.outputs().to_vec();
        let (ping, source) = make_ping().map_err(StartupError::Io)?;
        // A plugin's submission wakes the loop, so a frame drains it even when nothing else
        // would draw. The queue is shared by every clone, so the hook reaches the frame's copy.
        config.tree.queue.on_submit({
            let ping = ping.clone();
            move || ping.ping()
        });
        // The lock's password check runs on a worker thread against the session user; with no
        // user in the environment every attempt fails closed.
        let (lock_authenticator, lock_user): (Arc<dyn gnoblin_lock_auth::Authenticator>, Option<String>) =
            match config.lock_check.take() {
                Some(check) => (check.authenticator, check.user),
                None => (
                    Arc::new(gnoblin_lock_auth::PamAuthenticator::new(
                        gnoblin_lock_auth::DEFAULT_SERVICE,
                    )),
                    std::env::var("USER").or_else(|_| std::env::var("LOGNAME")).ok(),
                ),
            };
        let (lock_auth, lock_results) = crate::lock_auth::LockAuth::new(lock_authenticator, lock_user);
        let mut state = State::new(
            display,
            &outputs,
            &config.seat_name,
            config.wm,
            xwayland,
            config.observer,
            config.tree,
            &config.protocols,
            config.titlebar_actions,
            config.cursor,
            &config.extensions,
            lock_auth,
            WindowManagerFactory::start(config.window_manager),
        )?;
        // The host's per-output controls are learnt before any client connects, so an
        // unsupported control's global is removed before it is ever advertised.
        state.start_output_controls(&mut crate::output_control::BackendControl(backend.as_mut()));
        if !config.fractional_scale {
            state.withdraw_fractional_scale();
        }
        state.loop_handle = Some(event_loop.handle());
        // What the renderer does is asked once, before any client connects: its answer to "can you import a client's
        // GPU buffer" decides whether `zwp_linux_dmabuf_v1` exists at all.
        let capabilities = backend.capabilities();
        let display_handle = state.display_handle.clone();
        state.start_dmabuf(capabilities.dmabuf.as_ref(), &display_handle);
        // Explicit sync is offered only by a backend whose renderer says when the GPU has finished with a buffer, so a
        // release point is never signalled under a draw.
        state.start_syncobj(capabilities.explicit_sync.clone(), &display_handle);
        // The same for a capture: a session offers `dma_buf` only when the backend can write into a client's GPU
        // buffer, which only the backend knows.
        state.refresh_dmabuf_capture(backend.as_mut(), Some(&capabilities));
        // A View's capture picture replaces a secure node the way the backend replaces a secure layer of an output.
        state.composer.set_secure_treatment(backend.secure_treatment());
        // A node asks for effects the renderer may not draw: the composer names those in its `skipped` list.
        state.composer.set_effect_kinds(capabilities.draws.effect_kinds);
        // Whether the tree accepts a shader effect: the seat says so, so a plugin can adapt before it writes one.
        state.composer.set_user_shaders(config.user_shaders);
        // A renderer that finishes work after its draw (a shader pipeline built on a worker thread) wakes the loop through the
        // same ping a plugin's submission does, so the frame that shows the result is drawn at once.
        state.redraw_waker = Some(Arc::new({
            let ping = ping.clone();
            move || ping.ping()
        }));
        // The watchdog refuses a source into the list the tree host asks, so a refused source is refused again at the next write.
        state.composer.set_shader_refusals(config.shader_refusals.clone());
        // A renderer that draws a View's subtree into a texture takes the View's description instead of its pixels.
        state.composer.set_gpu_views(capabilities.draws.views);
        state.liveness = crate::liveness::Liveness::new(config.check_alive_timeout);
        state.gpu_memory = crate::gpu_memory::Publisher::new(config.gpu_memory_period);
        state.gpu_ledger = Arc::new(crate::gpu_memory::Ledger::new(config.gpu_limits));
        state.window_process_override = config.window_process_override;
        state.keyboard_tables.export_calls = config.export_calls.clone();
        state.plugin_hooks = config.hooks.clone();
        let clock = config.clock.clone();
        // A worker's answer lands here, so the lock settles on the loop that owns the state.
        event_loop
            .handle()
            .insert_source(lock_results, |event, (), state: &mut State| {
                if let smithay::reexports::calloop::channel::Event::Msg(done) = event {
                    state.finish_authentication(done);
                }
            })
            .map_err(|error| StartupError::EventLoop(error.into()))?;
        let heads = state.output_heads(backend.as_ref());
        state.publish_output_heads(heads);
        // The keyboard is configured before the socket is bound, so the first client that
        // connects already sees the keymap the document asked for.
        if let Some(keyboard) = &config.keyboard {
            state.apply_keyboard_settings(keyboard);
        }
        if let Some(sources) = &config.input_sources {
            state.apply_input_sources(sources);
        }
        if let Some(shortcuts) = &config.shortcuts {
            state.apply_shortcuts(shortcuts);
        }
        state.workspace_names = workspace_names;
        for setting in config.settings {
            state.setting_set(setting);
        }
        state.use_pipewire_socket(config.pipewire_socket);
        state.publish_seat_policy();
        match crate::touchpad::TouchpadGestures::from_config(&config.touchpad_gestures) {
            Ok(gestures) => state.touchpad_gestures = gestures,
            Err(error) => log::error!(area = "touchpad", "touchpad gestures refused, none will run: {error}"),
        }

        backend.register(&event_loop.handle()).map_err(StartupError::Io)?;

        // A View still may be written under the directory the socket is in, which is the runtime directory unless a
        // caller chose another; with no runtime directory the temporary one is shared, and stills go nowhere.
        let still_root = match (&config.socket_path, std::env::var_os("XDG_RUNTIME_DIR")) {
            (Some(path), _) => path.parent().map(Path::to_path_buf),
            (None, Some(runtime)) => Some(PathBuf::from(runtime)),
            (None, None) => None,
        };
        state.capture.set_still_root(still_root);
        let socket_path = config.socket_path.unwrap_or_else(default_socket_path);
        let listener = bind(&socket_path)?;
        log::info!(socket = %socket_path.display(), "listening");

        event_loop
            .handle()
            .insert_source(
                Generic::new(listener, Interest::READ, Mode::Level),
                |_, listener, state: &mut State| {
                    accept_clients(listener, state, ClientRole::Unprivileged);
                    Ok(PostAction::Continue)
                },
            )
            .map_err(|error| StartupError::EventLoop(error.into()))?;

        if let Some(path) = &config.privileged_socket_path {
            let privileged = bind_owner_only(path)?;
            log::info!(socket = %path.display(), "listening for privileged clients");
            event_loop
                .handle()
                .insert_source(
                    Generic::new(privileged, Interest::READ, Mode::Level),
                    |_, listener, state: &mut State| {
                        accept_clients(listener, state, ClientRole::Privileged);
                        Ok(PostAction::Continue)
                    },
                )
                .map_err(|error| StartupError::EventLoop(error.into()))?;
        }

        event_loop
            .handle()
            .insert_source(
                Generic::new(poll_fd, Interest::READ, Mode::Level),
                |_, _, state: &mut State| state.dispatch().map(|_| PostAction::Continue),
            )
            .map_err(|error| StartupError::EventLoop(error.into()))?;

        let control = Arc::new(Control {
            queue: Mutex::new(VecDeque::new()),
            ping,
            screenshots: Screenshots::default(),
            monitors: Mutex::new(MonitorsRequest::default()),
            input_settings: Mutex::new(None),
            stopping: std::sync::atomic::AtomicBool::new(false),
            logout: std::sync::atomic::AtomicBool::new(false),
            backend_lost: std::sync::atomic::AtomicBool::new(false),
        });
        // A plugin that serves a protocol or sends an event from its own thread wakes the loop to advertise the global or send it. The
        // globals of protocols registered before the session served are advertised now.
        state.plugin_hooks.attach(Arc::new({
            let control = Arc::clone(&control);
            move || control.push(Command::PluginHooks)
        }));
        state.plugin_hooks_turn();
        event_loop
            .handle()
            .insert_source(source, {
                let control = Arc::clone(&control);
                move |(), _, state: &mut State| {
                    for command in control.drain() {
                        match command {
                            Command::Input(event) => state.input(event),
                            Command::PluginHooks => state.plugin_hooks_turn(),
                            Command::MoveWindow { window, geometry } => state.move_window(window, geometry),
                            Command::SetOpacity { window, opacity } => state.set_window_opacity(window, opacity),
                            Command::GrantRole { pid, role } => state.grant_role(pid, role),
                            Command::AdoptView { stream } => {
                                if let Err(error) = state.adopt_view(stream) {
                                    log::warn!(%error, "a view connection could not be adopted");
                                }
                            }
                            Command::AdoptClient { stream, reply } => {
                                let tag = state.adopt_client(stream);
                                if let Err(error) = &tag {
                                    log::warn!(%error, "an application connection could not be adopted");
                                }
                                let _ = reply.send(tag.ok());
                            }
                            Command::PlaceSurface {
                                client,
                                surface,
                                at,
                                reply,
                            } => {
                                let _ = reply.send(state.place_surface(client, surface, at));
                            }
                            Command::Sync { reply } => {
                                let _ = reply.send(());
                            }
                            Command::BlurRegion { window, reply } => {
                                let _ = reply.send(state.window_blur_region(window));
                            }
                            Command::DrawnNode { window, reply } => {
                                let _ = reply.send(state.drawn_node(window));
                            }
                            Command::ReducedMotion(reduced) => state.set_reduced_motion(reduced),
                            Command::Setting(setting) => state.setting_set(setting),
                            Command::WindowManagement {
                                options,
                                titlebar,
                                check_alive_timeout,
                                reply,
                            } => {
                                state.apply_window_management(options, titlebar, check_alive_timeout);
                                let _ = reply.send(());
                            }
                            Command::WindowManager { provider, reply } => {
                                state.set_window_manager(provider);
                                let _ = reply.send(());
                            }
                            Command::Xwayland { session, reply } => {
                                let _ = reply.send(state.reconcile_xwayland(session));
                            }
                            Command::KeyboardSettings(keyboard) => state.apply_keyboard_settings(&keyboard),
                            Command::CursorSettings(cursor) => state.apply_cursor_settings(&cursor),
                            Command::InputSources(sources) => state.apply_input_sources(&sources),
                            Command::Shortcuts(shortcuts) => state.apply_shortcuts(&shortcuts),
                            Command::TouchpadGestures(gestures) => state.apply_touchpad_gestures(&gestures),
                            Command::Focus { window, reply } => {
                                // The answer is sent after the publish, so a caller that
                                // reads the observation on the strength of it sees what
                                // the focus request did.
                                let _ = reply.send(state.focus_window(window));
                            }
                            Command::Present { window, reply } => {
                                // The answer follows the publish inside the state, so a caller
                                // that reads the observation on the strength of it sees the focus.
                                let _ = reply.send(state.present_window(window));
                            }
                            Command::RequestMenu { window, anchor, reply } => {
                                // The source is the extension's: the window menu is asked
                                // for by a client or script, not by the keyboard or a
                                // client's own serial. The answer follows the publish, so
                                // the caller's sync sees the request.
                                let _ = reply.send(state.request_window_menu(window, anchor, MenuSource::Extension));
                            }
                            Command::WindowControl { window, change, reply } => {
                                // The answer follows the request's effect, so a caller that
                                // reads the observation on the strength of it sees the change.
                                let _ = reply.send(state.window_control(window, change));
                            }
                            Command::WindowVisual { window, change, reply } => {
                                // The answer follows the drawing change, so the caller's next
                                // read of the window's pose sees it.
                                let _ = reply.send(state.window_visual(window, change));
                            }
                            Command::OutputApply { output, text, reply } => {
                                // Queued here and run once this turn's dispatch has finished, where the backend it
                                // drives is held; the answer is sent from that run.
                                state.queue_output_apply(output, text, reply);
                            }
                            Command::VirtualOutputAdd { mode, scale, reply } => {
                                // Run with the output applies, where the backend is held.
                                state.queue_virtual_output_add(mode, scale, reply);
                            }
                            Command::VirtualOutputRemove { output, reply } => {
                                state.queue_virtual_output_remove(output, reply);
                            }
                            Command::IdleHold {
                                client,
                                holder,
                                held,
                                reply,
                            } => {
                                let _ = reply.send(state.idle_hold(client, holder, held));
                            }
                            Command::IdleReleaseHolds { client } => state.release_idle_holds_of(client),
                            Command::WindowProcess { window, reply } => {
                                let _ = reply.send(state.window_process_for_control(window));
                            }
                            Command::ExportedWindow { handle, reply } => {
                                let _ = reply.send(state.exported_window(&handle));
                            }
                            Command::CastStart { client, target, reply } => {
                                let _ = reply.send(state.start_cast(client, target));
                            }
                            Command::CastStop { session } => state.stop_cast(session),
                            Command::CastStopAll { client } => state.stop_casts_of(client),
                            Command::Advance(milliseconds) => state.tick_clock(milliseconds),
                            Command::SelectSource(index) => {
                                if !state.select_input_source(index) {
                                    log::warn!(area = "keyboard", index, "no such input source");
                                }
                            }
                            Command::SetModal(modal) => state.set_modal(modal),
                            Command::ModalEvents { reply } => {
                                let _ = reply.send(state.take_modal_events());
                            }
                            Command::InputStats { reply } => {
                                let _ = reply.send(state.keyboard_tables.router.stats());
                            }
                            Command::Bind { name, chord } => {
                                if !state.add_binding(&name, &chord) {
                                    log::warn!(area = "input", name, chord, "the binding was refused");
                                }
                            }
                        }
                    }
                }
            })
            .map_err(|error| StartupError::EventLoop(error.into()))?;

        Ok(Self {
            event_loop,
            state,
            backend,
            socket_path,
            control,
            frames: Arc::new(Mutex::new(FrameStats::default())),
            clock,
            global_scale,
        })
    }

    /// The socket clients connect to.
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// The running window state, as tests and a diagnostics reader see it.
    #[must_use]
    pub fn observation(&self) -> Arc<Mutex<SessionSnapshot>> {
        self.state.observation()
    }

    /// What each client holds and the bounds on it, which a test or a diagnostics reader reads while the loop runs.
    #[must_use]
    pub fn gpu_ledger(&self) -> Arc<crate::gpu_memory::Ledger> {
        Arc::clone(&self.state.gpu_ledger)
    }

    /// The compositor state, for a caller that wants to read it before running.
    #[must_use]
    pub fn state(&self) -> &State {
        &self.state
    }

    /// What the loop's frame hook has done, for a test or a diagnostics reader.
    #[must_use]
    pub fn frames(&self) -> Arc<Mutex<FrameStats>> {
        Arc::clone(&self.frames)
    }

    /// A handle that stops the loop, injects input and takes screenshots.
    #[must_use]
    pub fn control(&self) -> ControlHandle {
        ControlHandle {
            control: Arc::clone(&self.control),
        }
    }

    /// Promises a role to a process, before it connects.
    ///
    /// The server's own seam for the composition root, which records the promise and
    /// only then starts the session.
    pub fn promise_role(&mut self, pid: u32, role: ClientRole) {
        self.state.access().promise(pid, role);
    }

    /// Runs until the loop is stopped.
    ///
    /// A stop asked for before this call, or while the loop is still being entered, ends the run before its first
    /// turn: the request stays until the loop sees it, so a session dropped right after it started cannot be left
    /// running.
    ///
    /// Each iteration flushes the clients, takes the backend's input and state
    /// changes, and runs the frame hook: every output asks the scene for its
    /// damage and draws only when something changed, so an idle iteration costs no
    /// rendering at all.
    ///
    /// # Errors
    ///
    /// Any error the event loop or the Wayland backend reports. A client's protocol
    /// error is not one of them.
    pub fn run(self) -> Result<(), LoopError> {
        let socket_path = self.socket_path.clone();
        // `control` is dropped with the loop below; the flag it sets is read after the loop through this second handle.
        let lost = Arc::clone(&self.control);
        let result = {
            let Self {
                mut event_loop,
                mut state,
                mut backend,
                control,
                frames,
                clock,
                mut global_scale,
                ..
            } = self;
            // The loop's own handle, so a sandbox listener created during a dispatch
            // can be watched from inside the turn that created it, and so the Xwayland
            // session can be ticked from the loop's own timeout.
            let handle = event_loop.handle();
            let mut turns = crate::clock::TurnClock::default();
            // The document's `output` sections and what has been done about them.
            let mut output_sections = crate::output_sections::OutputSections::default();
            // What the backend was last told the session's clients hold the pointer to.
            let mut last_constraint = gnoblin_backend::PointerConstraint::Free;
            let mut turn = |state: &mut State| {
                // The session clock follows the loop's real time, so idle fires without a
                // caller having to advance it; a caller that advances it as well is jumping
                // the same counter forwards.
                if let Some(milliseconds) = turns.elapsed_ms(clock.now()) {
                    state.tick_clock(milliseconds);
                    state.advance_motion(u32::try_from(milliseconds).unwrap_or(u32::MAX));
                }
                // The global scale and the `output` sections of one document arrive together and are applied in one step:
                // the outputs that follow the global scale move in the same transaction as the sections, so a section's
                // position is checked against the scale every output ends the turn with.
                let request = control.take_monitors();
                if let Some(sections) = request.sections {
                    output_sections.accept(sections);
                }
                if request.retry {
                    output_sections.retry();
                }
                let next_scale = request.global_scale.unwrap_or(global_scale);
                let outputs_moved = output_sections.step(state, backend.as_mut(), global_scale, next_scale);
                global_scale = next_scale;
                // A document committed since the last turn is handed to the devices here, where the backend is held.
                if let Some(input) = control.take_input_settings() {
                    apply_input_settings(backend.as_mut(), &input);
                }
                state.poll_liveness();
                state.flush();
                // A locker that dies sends no request, so the lock is told to look for
                // a connection that is gone, once per turn.
                state.poll_lock();
                // The Xwayland session is ticked here: the loop's own timeout is the only
                // clock its process needs, and a dead or hung instance is noticed within
                // one turn.
                state.poll_xwayland(&handle, Instant::now());
                state.sync_authority_lock();
                for source in state.take_pending_contexts() {
                    let inserted = handle.insert_source(source, |stream, (), state: &mut State| {
                        if let Err(error) = state.accept_sandbox(stream) {
                            log::warn!(area = "access", %error, "a sandboxed client could not be inserted");
                        }
                    });
                    if let Err(error) = inserted {
                        log::warn!(area = "access", ?error, "a sandbox listener could not be watched");
                    }
                }
                let events = backend.dispatch(state);
                // A client that locks or confines the pointer holds the host's pointer too, when the host is
                // another compositor: the backend is told once per change.
                let constraint = state.backend_pointer_constraint();
                if constraint != last_constraint {
                    last_constraint = constraint;
                    backend.pointer_constraint(constraint);
                }
                // What the session's clients did with the selections this turn is told to the backend, and the host's
                // selection a client pastes is read for it. A backend with no host ignores both.
                for change in state.take_backend_selection() {
                    match change {
                        crate::glue::BackendSelection::Session { target, mime_types } => {
                            backend.session_selection(target, mime_types);
                        }
                        crate::glue::BackendSelection::Read { target, mime_type, fd } => {
                            if let Err(refusal) = backend.read_host_selection(target, &mime_type, fd) {
                                log::debug!(area = "selection", ?target, %refusal, "a paste of the host's selection was refused");
                            }
                        }
                    }
                }
                // The two ways a backend ends a session are different endings. The person closing the last
                // window of a session that is a window of another compositor is a logout; the device that drives
                // the backend going away is a failure no output survives, and a loop that kept running would
                // serve nothing for ever.
                if events.iter().any(|event| matches!(event, BackendEvent::SessionEnded)) {
                    control.logout.store(true, std::sync::atomic::Ordering::SeqCst);
                    control.request_stop();
                }
                if events.iter().any(|event| matches!(event, BackendEvent::Disconnected)) {
                    control.backend_lost.store(true, std::sync::atomic::Ordering::SeqCst);
                    control.request_stop();
                }
                // A backend that changed an output on its own (a nested session's host moved or resized its window) is
                // put back to what the document sets before the layout is settled: the configuration wins.
                let resized: Vec<gnoblin_types::OutputId> = events
                    .iter()
                    .filter_map(|event| match event {
                        BackendEvent::OutputResized { output, .. } => Some(*output),
                        _ => None,
                    })
                    .collect();
                let reasserted =
                    !resized.is_empty() && output_sections.reassert(state, backend.as_mut(), global_scale, &resized);
                // A section that moved, turned off or mirrored an output changes the layout and the heads
                // `zwlr_output_management_v1` publishes as much as a hotplug does.
                let outputs_changed = outputs_moved || reasserted || events.iter().any(is_output_change);
                if outputs_changed {
                    // A hotplug, a removal or a mode change: the whole layout is
                    // recomputed from the connected set, once, rather than patched
                    // per event.
                    state.settle_outputs(backend.as_mut());
                    state.refresh_output_controls(&crate::output_control::BackendControl(backend.as_mut()));
                }
                // A plugin's `screen.apply` is run here, where the backend it drives is held. A change it makes is
                // settled at once rather than waiting for the backend's own report on the next turn.
                state.run_output_applies(backend.as_mut());
                // A virtual output the IPC added or removed: the backend reports it on its next dispatch, as a hotplug.
                state.run_virtual_outputs(backend.as_mut());
                sync_output_manager(state, backend.as_mut(), outputs_changed);
                state.apply_output_controls(&mut crate::output_control::BackendControl(backend.as_mut()));
                // The shared-memory buffers admitted this turn on the strength of caches that may be given back are
                // given back now, before anything is drawn or imported. A turn that needs nothing pays one check.
                if state.gpu_ledger.needs_room() {
                    state.settle_gpu_memory(backend.as_mut());
                }
                state.apply_dmabuf_imports(backend.as_mut());
                // What a capture may be written into on the GPU is learnt as outputs appear, so a session made in
                // the next turn offers `dma_buf` exactly when the backend can fill one.
                state.refresh_dmabuf_capture(backend.as_mut(), None);
                crate::frame::render(backend.as_mut(), state, &frames, &control.screenshots);
                // What the GPU has finished with is released to the clients that named a release point for it.
                state.retire_syncobj(backend.as_mut());
                // The frame just drawn produced buffer releases and frame callbacks;
                // flushing them now rather than on the next wake is the difference
                // between a client drawing at once and drawing up to a timeout later.
                state.flush();
            };
            // The loop is calloop's `EventLoop::run` written out. `run` clears the loop's stop flag as it starts, so a
            // stop that arrived between the session being built and the loop being entered was forgotten and the loop
            // then ran for ever: a session dropped as soon as it was up never ended, and the thread joining it waited
            // for good. The flag read here is `Control::stopping`, which nothing clears.
            let mut ended = Ok(());
            // How long the loop sleeps when nothing wakes it.
            let idle = Duration::from_millis(100);
            while !control.is_stopping() {
                // A release point that waits for the GPU is looked at again soon: a frame retiring wakes no loop.
                let timeout = state.syncobj_poll().map_or(idle, |poll| poll.min(idle));
                if let Err(error) = event_loop.dispatch(timeout, &mut state) {
                    ended = Err(error);
                    break;
                }
                turn(&mut state);
            }
            ended
        };
        let _ = std::fs::remove_file(&socket_path);
        if lost.backend_lost.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(LoopError::BackendLost);
        }
        result.map_err(LoopError::Stopped)
    }
}

/// What can stop a running session.
#[derive(Clone)]
pub struct ControlHandle {
    control: Arc<Control>,
}

impl ControlHandle {
    /// Stops the loop after the current iteration.
    ///
    /// A stop asked for before [`Server::run`] starts is kept: the loop ends before its first turn.
    pub fn stop(&self) {
        self.control.request_stop();
    }

    /// Ends the session by logout: the loop stops after the current iteration, and
    /// [`ControlHandle::logged_out`] reports the stop as a logout.
    pub fn logout(&self) {
        self.control.logout.store(true, std::sync::atomic::Ordering::SeqCst);
        self.control.request_stop();
    }

    /// Whether the loop was stopped by [`ControlHandle::logout`].
    #[must_use]
    pub fn logged_out(&self) -> bool {
        self.control.logout.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Queues an input event as if the backend had delivered it.
    ///
    /// This is how a test clicks a window and how a parity scenario drives input
    /// without a device: the event takes the same path through `Host::input` that a
    /// libinput event will.
    pub fn inject_input(&self, event: InputEvent) {
        self.control.push(Command::Input(event));
    }

    /// Moves a window through the window manager, as a drag would.
    ///
    /// The event takes the policy's own path, so the work-area constraint, the
    /// configure to the client and the scene's damage are the ones a real drag
    /// produces. It is the seam a test and the parity harness drive movement with
    /// until the input layer computes drag rectangles of its own.
    pub fn move_window(&self, window: WindowId, geometry: Rect) {
        self.control.push(Command::MoveWindow { window, geometry });
    }

    /// Sets a window's scene opacity, as an animation would.
    pub fn set_window_opacity(&self, window: WindowId, opacity: f32) {
        self.control.push(Command::SetOpacity { window, opacity });
    }

    /// Asks the window manager to focus a window, as the IPC's `window.focus` does.
    ///
    /// The request is applied in the loop's next turn through the same event a click
    /// produces, so focus policy still decides: `Some(true)` means the window holds
    /// focus now, `Some(false)` means the policy declined or the window has closed,
    /// and [`None`] means the loop did not answer within [`FOCUS_TIMEOUT`] because it
    /// is stopping.
    #[must_use]
    pub fn focus(&self, window: WindowId) -> Option<bool> {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::Focus { window, reply });
        answer.recv_timeout(FOCUS_TIMEOUT).ok()
    }

    /// Asks the loop to present a window, as the IPC's `window.present` does, and returns
    /// the loop's answer for the state it found.
    ///
    /// Unlike [`Self::focus`], this does not wait out the quiet period or the lock itself.
    /// It answers at once, so the caller can retry `Typing` and `NotShown` on its own
    /// schedule. [`None`] means the loop did not answer within [`FOCUS_TIMEOUT`] because it
    /// is stopping.
    #[must_use]
    pub fn present(&self, window: WindowId) -> Option<PresentAnswer> {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::Present { window, reply });
        answer.recv_timeout(FOCUS_TIMEOUT).ok()
    }

    /// Asks for a window's menu at an anchor, as the IPC's `window.request_menu` does.
    ///
    /// The loop publishes the request with the extension as its source, so the IPC
    /// emits `menu_requested` for it. `Some(true)` means the menu was published,
    /// `Some(false)` means the window is gone, and [`None`] means the loop did not answer
    /// within [`FOCUS_TIMEOUT`] because it is stopping.
    #[must_use]
    pub fn request_menu(&self, window: WindowId, anchor: MenuAnchor) -> Option<bool> {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::RequestMenu { window, anchor, reply });
        answer.recv_timeout(FOCUS_TIMEOUT).ok()
    }

    /// Applies one window-control request, as the IPC's `window.close` and `window.set_*`
    /// do. The loop applies it through the same effect a taskbar produces. `Some(Ok(()))`
    /// means the change was applied, `Some(Err(reason))` means the window is gone or the
    /// window manager refused it, and [`None`] means the loop did not answer within
    /// [`FOCUS_TIMEOUT`].
    #[must_use]
    pub fn window_control(&self, window: WindowId, change: WindowChange) -> Option<Result<(), WindowChangeRefusal>> {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::WindowControl { window, change, reply });
        answer.recv_timeout(FOCUS_TIMEOUT).ok()
    }

    /// Applies one plugin visual request, as the IPC's `window.set_opacity`, `set_scale`,
    /// `set_offset` and `reset_visuals` do. `Some(Ok(()))` means the drawing changed,
    /// `Some(Err(reason))` means the window is gone, the session is locked or the value is
    /// out of range, and [`None`] means the loop did not answer within [`FOCUS_TIMEOUT`].
    #[must_use]
    pub fn window_visual(&self, window: WindowId, change: WindowVisual) -> Option<Result<(), WindowVisualRefusal>> {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::WindowVisual { window, change, reply });
        answer.recv_timeout(FOCUS_TIMEOUT).ok()
    }

    /// Applies one output configuration, as the IPC's `output.apply` does: `text` is the `key=value` lines a plugin's
    /// `screen.apply` takes, and it goes through the same transactional engine. `Some(Ok(()))` means the arrangement
    /// was driven and kept, `Some(Err(reason))` says why it was refused and the last good arrangement stands, and
    /// [`None`] means the loop did not answer within [`OUTPUT_APPLY_TIMEOUT`].
    #[must_use]
    pub fn output_apply(&self, output: OutputId, text: &str) -> Option<Result<(), String>> {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::OutputApply {
            output,
            text: text.to_owned(),
            reply,
        });
        answer.recv_timeout(OUTPUT_APPLY_TIMEOUT).ok()
    }

    /// Connects a new virtual output at `mode` and `scale`, as the IPC's `output.add` does. `Some(Ok((output,
    /// connector)))` names it (it is connected and laid out on the loop's next turn), `Some(Err(error))` is the backend's
    /// refusal ([`gnoblin_backend::BackendError::NoVirtualOutputs`] on a backend of displays or host windows), and
    /// [`None`] means the loop did not answer within [`OUTPUT_APPLY_TIMEOUT`].
    #[must_use]
    pub fn add_virtual_output(
        &self,
        mode: gnoblin_output::DisplayMode,
        scale: gnoblin_types::Scale,
    ) -> Option<Result<(OutputId, String), gnoblin_backend::BackendError>> {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::VirtualOutputAdd { mode, scale, reply });
        answer.recv_timeout(OUTPUT_APPLY_TIMEOUT).ok()
    }

    /// Disconnects the virtual output `output`, as the IPC's `output.remove` does. `Some(Ok(()))` when the backend let it
    /// go (it is gone from the layout on the loop's next turn), `Some(Err(error))` the backend's refusal, and [`None`]
    /// when the loop did not answer within [`OUTPUT_APPLY_TIMEOUT`].
    #[must_use]
    pub fn remove_virtual_output(&self, output: OutputId) -> Option<Result<(), gnoblin_backend::BackendError>> {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::VirtualOutputRemove { output, reply });
        answer.recv_timeout(OUTPUT_APPLY_TIMEOUT).ok()
    }

    /// Adds (`held` true) or removes one named idle holder of the IPC connection `client`. A
    /// name is scoped to its connection, so the same name from another connection is another
    /// hold. `None` when the loop did not answer in time; otherwise `Err` when adding would
    /// exceed the holder cap, and `Ok` with whether the set changed (adding a held name, or
    /// removing one that was held).
    pub fn idle_hold(&self, client: ClientId, holder: &str, held: bool) -> Option<Result<bool, String>> {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::IdleHold {
            client,
            holder: holder.to_owned(),
            held,
            reply,
        });
        answer.recv_timeout(FOCUS_TIMEOUT).ok()
    }

    /// Releases every idle hold the IPC connection `client` made, as when that connection has
    /// ended without giving them back. Holds of other connections and Wayland inhibitor
    /// surfaces are untouched.
    pub fn release_idle_holds_of(&self, client: ClientId) {
        self.control.push(Command::IdleReleaseHolds { client });
    }

    /// The process behind a window's client. `None` when the loop did not answer in time;
    /// otherwise `None` when no such window exists, and the window's process otherwise.
    pub fn window_process(&self, window: WindowId) -> Option<Option<crate::WindowProcess>> {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::WindowProcess { window, reply });
        answer.recv_timeout(FOCUS_TIMEOUT).ok()
    }

    /// The window an xdg-foreign handle names. `None` when the loop did not answer in time;
    /// otherwise `None` when the handle is unknown, revoked, or its surface has no window.
    /// The portal `parent_window` mapping will call this to resolve `wayland:<handle>`; no
    /// caller exists yet.
    pub fn exported_window(&self, handle: &str) -> Option<Option<WindowId>> {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::ExportedWindow {
            handle: handle.to_owned(),
            reply,
        });
        answer.recv_timeout(FOCUS_TIMEOUT).ok()
    }

    /// Starts the PipeWire stream of a screen cast the user approved, for `client`.
    ///
    /// `client` is the IPC connection that holds the consent: it owns the stream, and the
    /// stream ends with it ([`ControlHandle::stop_casts_of`]). The loop refuses a locked
    /// session and a target it does not have, and answers with the node the app reads.
    /// [`None`] means the loop did not answer within [`CAST_TIMEOUT`].
    #[must_use]
    pub fn start_cast(&self, client: ClientId, target: Target) -> Option<Result<CastStream, CastRefusal>> {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::CastStart { client, target, reply });
        answer.recv_timeout(CAST_TIMEOUT).ok()
    }

    /// Ends the stream of one cast session: its PipeWire node goes away on the loop's next turn.
    pub fn stop_cast(&self, session: SessionId) {
        self.control.push(Command::CastStop { session });
    }

    /// Ends every stream `client` started, as when the connection that held the consent is gone.
    pub fn stop_casts_of(&self, client: ClientId) {
        self.control.push(Command::CastStopAll { client });
    }

    /// Promises a role to a process the compositor is about to start.
    ///
    /// A view extension is an ordinary client of the session
    /// socket, and its registry answer is decided when the backend accepts it. The
    /// promise has to be recorded before the process connects, which is the order the
    /// composition root uses: promise, then spawn. A process that connects before the
    /// promise is recorded is served as an ordinary client.
    pub fn grant_role(&self, pid: u32, role: ClientRole) {
        self.control.push(Command::GrantRole { pid, role });
    }

    /// Adopts `stream` as a Wayland client with the `view` role: the capture globals and nothing
    /// else.
    ///
    /// The guardian made the stream's other end and gave it to the extension process, so the
    /// role belongs to the connection and nothing the process does can change it. A stream the
    /// loop cannot insert is closed and logged. Returns once the command is queued; the loop
    /// accepts it before it reads the stream's first request.
    pub fn adopt_view(&self, stream: std::os::unix::net::UnixStream) {
        self.control.push(Command::AdoptView { stream });
    }

    /// Adopts `stream` as an ordinary application and returns the tag that names the client afterwards.
    ///
    /// For an embedder that made both ends of the pair and cannot tell its clients apart by process (the wlcs
    /// integration is one: every conformance client shares its pid). The tag is what [`Self::place_surface`] takes.
    /// [`None`] means the loop did not answer within [`FOCUS_TIMEOUT`] or could not insert the stream.
    #[must_use]
    pub fn adopt_client(&self, stream: std::os::unix::net::UnixStream) -> Option<u64> {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::AdoptClient { stream, reply });
        answer.recv_timeout(FOCUS_TIMEOUT).ok().flatten()
    }

    /// Places the window of the surface an adopted client names by its protocol object id, keeping its size.
    ///
    /// The position is exact: it is not clamped to the work area. `true` when the window was placed, `false` when
    /// the tag or the id names nothing, the surface is no managed window, or the window is maximised or fullscreen.
    /// [`None`] means the loop did not answer within [`FOCUS_TIMEOUT`].
    #[must_use]
    pub fn place_surface(&self, client: u64, surface: u32, at: gnoblin_types::Point) -> Option<bool> {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::PlaceSurface {
            client,
            surface,
            at,
            reply,
        });
        answer.recv_timeout(FOCUS_TIMEOUT).ok()
    }

    /// Waits until the loop has run every command queued before this call, such as injected input.
    ///
    /// Injection returns once the command is queued, so a client that asks for a round trip right after it can be
    /// answered before the loop has applied the input. A caller that must see the effect on the wire first calls this
    /// after injecting. `false` means the loop did not answer within [`FOCUS_TIMEOUT`] because it is stopping.
    pub fn sync(&self) -> bool {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::Sync { reply });
        answer.recv_timeout(FOCUS_TIMEOUT).is_ok()
    }

    /// The matrix and projected bounds a window's node is drawn with, or `None` when it is
    /// not drawn.
    #[must_use]
    pub fn drawn_node(&self, window: WindowId) -> Option<Option<(gnoblin_render::Mat4, Rect)>> {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::DrawnNode { window, reply });
        answer.recv_timeout(FOCUS_TIMEOUT).ok()
    }

    /// Applies the accepted window management options, titlebar gestures and check-alive
    /// timeout (zero stops the pings), and republishes the seat policy the stock plugin reads.
    /// Like the rules, it waits for the change to be applied, so a reload is confirmed before
    /// the reply is sent.
    pub fn set_window_management(&self, options: WmOptions, titlebar: TitlebarActions, check_alive_timeout: Duration) {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::WindowManagement {
            options,
            titlebar,
            check_alive_timeout,
            reply,
        });
        let _ = answer.recv_timeout(FOCUS_TIMEOUT);
    }

    /// Replaces the window-manager provider from the loop: `Some` makes it the session's, `None` puts [`NullWm`] back. The
    /// windows and outputs the old provider held are taught to the new one (`gnoblin_wm_api::hand_over`), and a client the
    /// new provider placed differently is told. Waits for the loop's answer, so a provider registered through the C ABI is
    /// the session's when the registration returns; `false` when the loop did not answer because it is stopping.
    ///
    /// [`NullWm`]: gnoblin_wm_api::NullWm
    pub fn set_window_manager(&self, provider: Option<Box<dyn WindowManager + Send>>) -> bool {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::WindowManager { provider, reply });
        answer.recv_timeout(FOCUS_TIMEOUT).is_ok()
    }

    /// Replaces the X11 session from the loop: `None` stops the running server, a session
    /// starts a fresh one. Waits for the loop's answer, so the caller's reply to a commit is
    /// ordered after the server is up or stopped.
    ///
    /// # Errors
    ///
    /// The reason the loop refused it: X11 windows are open, or the loop did not answer
    /// within [`FOCUS_TIMEOUT`] because it is stopping.
    pub fn set_xwayland(&self, session: Option<crate::xwayland::XwaylandSession>) -> Result<(), String> {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::Xwayland { session, reply });
        answer
            .recv_timeout(FOCUS_TIMEOUT)
            .unwrap_or_else(|_| Err("the compositor loop did not answer".to_owned()))
    }

    /// Sets whether window property changes land at once instead of animating.
    pub fn set_reduced_motion(&self, reduced: bool) {
        self.control.push(Command::ReducedMotion(reduced));
    }

    /// Sets the global output scale to `scale`, or to the identity scale when `None`, from the
    /// next loop turn. The outputs are moved there in place, so a document committed after
    /// the session started takes effect without a restart.
    pub fn set_global_scale(&self, scale: Option<u32>) {
        self.control.request_monitors(Some(scale), None);
    }

    /// Hands the document's `input` section to the backend's devices from the next loop turn, as a committed
    /// document does: every device the backend has is configured again, and a setting that left the document is
    /// put back to the device's own default. A request made before the loop turned is replaced by a later one, so
    /// only the newest section is applied.
    pub fn set_input_settings(&self, input: gnoblin_config::Input) {
        self.control.request_input_settings(input);
    }

    /// Hands the loop the `output` sections of an accepted document, from the next loop turn.
    ///
    /// `sections` is the document's `output` section as [`gnoblin_config::Config::output`] holds it, or [`None`] when
    /// the document has none. The document is the whole truth: a section that was in the previous document and is not
    /// in this one goes back to its defaults, and so does a setting a section no longer sets. An output the documents
    /// never named keeps whatever a person set with `output apply`.
    ///
    /// Each section is applied to its connector through the engine a plugin's `screen.apply` uses, so a section the
    /// outputs cannot take is refused by name and the output keeps what it had; the refusal is logged. A section for a
    /// connector that is not connected is stored with the output profiles and applies when that connector appears. A
    /// scale in a section wins over `monitors.global-scale` for that output. A transform the backend cannot show refuses
    /// the section, as it refuses `output apply`. A refused section is tried again with the next document, at
    /// [`ControlHandle::retry_output_sections`], and whenever an output is connected or removed.
    ///
    /// A request made before the loop turned is replaced by a later one, so only the newest document is applied.
    pub fn set_output_sections(&self, sections: Option<gnoblin_config::Outputs>) {
        self.control.request_monitors(None, Some(sections));
    }

    /// Hands the loop the global scale and the `output` sections of one accepted document together, from the next loop
    /// turn: [`ControlHandle::set_global_scale`] and [`ControlHandle::set_output_sections`] in one request, so the turn
    /// that applies them sees both and moves the outputs to the new scale in the same transaction as the sections. A
    /// section's position is then checked against the scale every output will have.
    pub fn set_monitors(&self, scale: Option<u32>, sections: Option<gnoblin_config::Outputs>) {
        self.control.request_monitors(Some(scale), Some(sections));
    }

    /// Tries again, from the next loop turn, every `output` section of the accepted document that is not in force: one
    /// its output refused, and one a monitor's connect could not drive. A section in force, the global scale and every
    /// other setting are left as they are.
    ///
    /// A reload of a document that says nothing new hands the loop no sections, so it asks for this instead: a person who
    /// made a refused section fit (another mode with `output apply`) and saves the file again, or runs `gnoblinctl config
    /// reload`, sees the section tried.
    pub fn retry_output_sections(&self) {
        self.control.request_output_retry();
    }

    /// Sets a compositor setting from the next loop turn, as a committed document does ([`Setting`]). A change to
    /// the magnifier or the colour filter repaints every output, so the next frame shows it; a ring after a bell
    /// change flashes, or does not, by the new setting.
    pub fn setting_set(&self, setting: Setting) {
        self.control.push(Command::Setting(setting));
    }

    /// The committed blur region a window's surface has, as the renderer's blur pass
    /// reads it.
    ///
    /// [`None`] means the window has no surface or its surface committed no region;
    /// the inner [`None`] means the loop did not answer in time.
    #[must_use]
    pub fn blur_region(&self, window: WindowId) -> Option<Option<Vec<ExtBackgroundEffectV1ObservedBlurRect>>> {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::BlurRegion { window, reply });
        answer.recv_timeout(FOCUS_TIMEOUT).ok()
    }

    /// Advances the session clock, in milliseconds.
    ///
    /// Idle is a function of this clock and of input activity, so a caller that advances it
    /// drives idle deterministically. The loop advances it from real elapsed time as well,
    /// so a session with no caller idles on its own; a test that must not depend on wall
    /// time advances it instead.
    pub fn advance(&self, milliseconds: u64) {
        self.control.push(Command::Advance(milliseconds));
    }

    /// Selects a switchable keyboard layout by index, for the focused window.
    pub fn select_input_source(&self, index: usize) {
        self.control.push(Command::SelectSource(index));
    }

    /// Applies the keyboard repeat and XKB options from the next loop turn. Clients that hold
    /// the seat's keyboard see the new repeat rate and keymap without reconnecting.
    pub fn set_keyboard_settings(&self, keyboard: gnoblin_config::Keyboard) {
        self.control.push(Command::KeyboardSettings(Box::new(keyboard)));
    }

    /// Applies the cursor theme, size and providers from the next loop turn, as a committed
    /// document does.
    pub fn set_cursor_settings(&self, cursor: CursorSettings) {
        self.control.push(Command::CursorSettings(Box::new(cursor)));
    }

    /// Replaces the switchable layouts from the next loop turn, as a committed document does.
    pub fn set_input_sources(&self, sources: gnoblin_config::InputSources) {
        self.control.push(Command::InputSources(Box::new(sources)));
    }

    /// Replaces the shortcuts that run a command from the next loop turn, as a committed document
    /// does. A table the router refuses (an unknown key, a chord another shortcut owns) leaves
    /// the previous shortcuts in force.
    pub fn set_shortcuts(&self, shortcuts: gnoblin_config::Shortcuts) {
        self.control.push(Command::Shortcuts(Box::new(shortcuts)));
    }

    /// Replaces the touchpad gesture bindings from the next loop turn, as a committed document
    /// does. A table that cannot be built leaves the previous bindings in force.
    pub fn set_touchpad_gestures(&self, gestures: Vec<gnoblin_config::Gesture>) {
        self.control.push(Command::TouchpadGestures(gestures));
    }

    /// Adds a key binding to the session's router.
    ///
    /// The chord is written the way the configuration writes it (`<Super>q`); a chord or
    /// a name the grammar refuses is reported as a warning rather than silently dropped.
    pub fn bind(&self, name: &str, chord: &str) {
        self.control.push(Command::Bind {
            name: name.to_owned(),
            chord: chord.to_owned(),
        });
    }

    /// Sets the modal overlay, or clears it with `None`.
    ///
    /// While a modal is set no key or pointer button reaches a client; each one is
    /// queued as a [`ModalEvent`] for [`ControlHandle::modal_events`] instead.
    pub fn set_modal(&self, modal: Option<Modal>) {
        self.control.push(Command::SetModal(modal));
    }

    /// The modal events queued since the last call, or `None` when the loop did not
    /// answer in time.
    #[must_use]
    pub fn modal_events(&self) -> Option<Vec<ModalEvent>> {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::ModalEvents { reply });
        answer.recv_timeout(FOCUS_TIMEOUT).ok()
    }

    /// The router's counters: how many key and button edges it has routed, and how many it found out of
    /// order. `None` when the loop did not answer in time.
    #[must_use]
    pub fn input_stats(&self) -> Option<gnoblin_input::Stats> {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.control.push(Command::InputStats { reply });
        answer.recv_timeout(FOCUS_TIMEOUT).ok()
    }

    /// Takes a picture of what `output` currently shows, as the compositor composed it.
    ///
    /// The request is answered by the frame hook at the end of the next iteration, so
    /// it is the last frame *drawn*, not a fresh one: a screenshot of an idle session
    /// is the screen that is on screen. [`None`] means the loop did not answer within
    /// [`crate::frame::SCREENSHOT_TIMEOUT`], which is what a stopped session does.
    ///
    /// A supersampled output composes more pixels than its mode has, and this is that frame: `mode * supersample`
    /// on each axis. [`ControlHandle::screenshot_display`] is the frame the display shows.
    #[must_use]
    pub fn screenshot(&self, output: OutputId) -> Option<Image> {
        self.control.screenshot(output)
    }

    /// [`ControlHandle::screenshot`] for the frame as the display shows it: the composed frame averaged down to
    /// the output's mode. It is the same picture as `screenshot` when the output is not supersampled.
    #[must_use]
    pub fn screenshot_display(&self, output: OutputId) -> Option<Image> {
        self.control.screenshot_display(output)
    }

    /// A capture a client asked for: [`ControlHandle::screenshot`], or with `display` set
    /// [`ControlHandle::screenshot_display`], except that the lock is asked again at the moment the loop reads the
    /// pixels. A caller that checked the lock from a snapshot of the session and then asked for a picture would
    /// otherwise be answered with the desktop if the lock engaged in between.
    ///
    /// # Errors
    ///
    /// [`ShotRefusal::Locked`] when the loop found the session covered or capture embargoed, and
    /// [`ShotRefusal::Unavailable`] when it did not answer in time or the output has no frame.
    pub fn capture_guarded(&self, output: OutputId, display: bool) -> Result<Image, crate::frame::ShotRefusal> {
        self.control
            .screenshots
            .request_guarded(output, display, &self.control.ping)
    }
}

impl std::fmt::Debug for ControlHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("ControlHandle").finish_non_exhaustive()
    }
}

/// A handle that can only inject input.
///
/// Everything it queues takes the seat's own path, so the session lock's input gate,
/// grabs, bindings and focus apply to it exactly as they do to a device. That is why it
/// is the seam an input producer outside this crate uses: the EIS server in
/// `gnoblin-input` is one, and a test's synthetic click is another. It is deliberately
/// narrower than [`ControlHandle`] — a producer has no reason to move a window, take a
/// screenshot or stop the session, so it never holds the handles that could.
#[derive(Clone)]
pub struct InputSink {
    control: Arc<Control>,
}

impl InputSink {
    /// Queues an event as if the backend had delivered it.
    pub fn inject(&self, event: InputEvent) {
        self.control.push(Command::Input(event));
    }
}

impl std::fmt::Debug for InputSink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("InputSink").finish_non_exhaustive()
    }
}

impl ControlHandle {
    /// The input-only handle a producer outside this crate delivers through.
    #[must_use]
    pub fn input_sink(&self) -> InputSink {
        InputSink {
            control: Arc::clone(&self.control),
        }
    }
}

/// One command a control handle queued for the loop.
///
/// They share a queue because they share a wake-up: a test that moves a window and
/// takes a screenshot must see both in the order it asked for them.
enum Command {
    /// An input event, as the backend would have delivered it.
    Input(InputEvent),
    /// A plugin registered or removed a protocol, or queued an event from its own thread: the loop reconciles the globals and sends.
    PluginHooks,
    /// A window-manager move, as a drag would produce.
    MoveWindow { window: WindowId, geometry: Rect },
    /// A scene opacity, as an animation would produce.
    SetOpacity { window: WindowId, opacity: f32 },
    /// A focus request, and the channel its answer goes back on.
    Focus {
        window: WindowId,
        reply: std::sync::mpsc::SyncSender<bool>,
    },
    /// A present request, and the channel its answer goes back on. The loop answers from
    /// the state it is in, so the caller decides whether to ask again.
    Present {
        window: WindowId,
        reply: std::sync::mpsc::SyncSender<PresentAnswer>,
    },
    /// A window-menu request from the extension path, and the channel its answer goes
    /// back on: `Some(true)` when the menu was published, `Some(false)` when the window
    /// is gone and nothing was.
    RequestMenu {
        window: WindowId,
        anchor: MenuAnchor,
        reply: std::sync::mpsc::SyncSender<bool>,
    },
    /// A window-control request from the IPC, and the channel its answer goes back on:
    /// `Ok(())` when the change was applied, `Err` with the reason when it was not.
    WindowControl {
        window: WindowId,
        change: WindowChange,
        reply: std::sync::mpsc::SyncSender<Result<(), WindowChangeRefusal>>,
    },
    /// A plugin visual request from the IPC, and the channel its answer goes back on: `Ok(())`
    /// when the drawing changed, `Err` with the reason when it did not.
    WindowVisual {
        window: WindowId,
        change: WindowVisual,
        reply: std::sync::mpsc::SyncSender<Result<(), WindowVisualRefusal>>,
    },
    /// An output configuration from the IPC, and the channel its answer goes back on: `Ok(())` when the arrangement was
    /// driven and kept, `Err` with the reason when it was not.
    OutputApply {
        output: OutputId,
        text: String,
        reply: std::sync::mpsc::SyncSender<Result<(), String>>,
    },
    /// A virtual output to connect, from the IPC; see `ControlHandle::add_virtual_output`.
    VirtualOutputAdd {
        mode: gnoblin_output::DisplayMode,
        scale: gnoblin_types::Scale,
        reply: std::sync::mpsc::SyncSender<Result<(OutputId, String), gnoblin_backend::BackendError>>,
    },
    /// A virtual output to disconnect, from the IPC; see `ControlHandle::remove_virtual_output`.
    VirtualOutputRemove {
        output: OutputId,
        reply: std::sync::mpsc::SyncSender<Result<(), gnoblin_backend::BackendError>>,
    },
    /// Adds or removes one idle holder of one connection; see `ControlHandle::idle_hold`.
    IdleHold {
        client: ClientId,
        holder: String,
        held: bool,
        reply: std::sync::mpsc::SyncSender<Result<bool, String>>,
    },
    /// Releases every idle hold one connection made; see `ControlHandle::release_idle_holds_of`.
    IdleReleaseHolds { client: ClientId },
    /// The process behind a window's client; see `ControlHandle::window_process`.
    WindowProcess {
        window: WindowId,
        reply: std::sync::mpsc::SyncSender<Option<crate::WindowProcess>>,
    },
    /// The window an xdg-foreign handle names; see `ControlHandle::exported_window`.
    ExportedWindow {
        handle: String,
        reply: std::sync::mpsc::SyncSender<Option<WindowId>>,
    },
    /// Promise a role to a process the compositor is about to start.
    GrantRole { pid: u32, role: ClientRole },
    /// Adopt a connected socket as a client with the `view` role; see `ControlHandle::adopt_view`.
    AdoptView { stream: std::os::unix::net::UnixStream },
    /// Adopt a connected socket as an unprivileged client and name it; see `ControlHandle::adopt_client`.
    AdoptClient {
        stream: std::os::unix::net::UnixStream,
        reply: std::sync::mpsc::SyncSender<Option<u64>>,
    },
    /// Place the window of a surface an adopted client names; see `ControlHandle::place_surface`.
    PlaceSurface {
        client: u64,
        surface: u32,
        at: gnoblin_types::Point,
        reply: std::sync::mpsc::SyncSender<bool>,
    },
    /// A barrier: answered once every command queued before it has run; see `ControlHandle::sync`.
    Sync { reply: std::sync::mpsc::SyncSender<()> },
    /// The matrix and projected bounds a window's node is drawn with, read from the scene.
    DrawnNode {
        window: WindowId,
        reply: std::sync::mpsc::SyncSender<Option<(gnoblin_render::Mat4, Rect)>>,
    },
    /// Whether window property changes land at once instead of animating.
    ReducedMotion(bool),
    /// The window management options, titlebar gestures and check-alive timeout from an accepted
    /// document.
    WindowManagement {
        options: WmOptions,
        titlebar: TitlebarActions,
        check_alive_timeout: Duration,
        reply: std::sync::mpsc::SyncSender<()>,
    },
    /// A new window-manager provider, or `None` for the null one, replacing the running one.
    WindowManager {
        provider: Option<Box<dyn WindowManager + Send>>,
        reply: std::sync::mpsc::SyncSender<()>,
    },
    /// The X11 session the configuration accepted, replacing the running one (`None` stops
    /// it). The loop answers once it is applied, or with the reason it was refused.
    Xwayland {
        session: Option<crate::xwayland::XwaylandSession>,
        reply: std::sync::mpsc::SyncSender<Result<(), String>>,
    },
    /// The keyboard repeat and XKB options the configuration accepted, applied in place.
    KeyboardSettings(Box<gnoblin_config::Keyboard>),
    /// The cursor theme, size and providers the configuration accepted, applied in place.
    CursorSettings(Box<CursorSettings>),
    /// A compositor setting a provider or the configuration set.
    Setting(Setting),
    /// The switchable layouts the configuration accepted, applied in place.
    InputSources(Box<gnoblin_config::InputSources>),
    /// The shortcuts the configuration accepted, replacing the table in force.
    Shortcuts(Box<gnoblin_config::Shortcuts>),
    /// The touchpad gesture bindings the configuration accepted, replacing the table in force.
    TouchpadGestures(Vec<gnoblin_config::Gesture>),
    /// A tick of the session clock, in milliseconds.
    Advance(u64),
    /// A chosen keyboard layout.
    SelectSource(usize),
    /// A key binding, written as the configuration writes it.
    Bind { name: String, chord: String },
    /// The committed blur region a window's surface has.
    BlurRegion {
        window: WindowId,
        reply: std::sync::mpsc::SyncSender<Option<Vec<ExtBackgroundEffectV1ObservedBlurRect>>>,
    },
    /// Set or clear the modal overlay, which takes input from the clients.
    SetModal(Option<Modal>),
    /// Every modal event queued since the last take, and the channel its answer goes back on.
    ModalEvents {
        reply: std::sync::mpsc::SyncSender<Vec<ModalEvent>>,
    },
    /// The router's counters, and the channel the answer goes back on.
    InputStats {
        reply: std::sync::mpsc::SyncSender<gnoblin_input::Stats>,
    },
    /// Starts the PipeWire stream of a screen cast the user approved, and the channel its
    /// answer goes back on; see [`ControlHandle::start_cast`].
    CastStart {
        client: ClientId,
        target: Target,
        reply: std::sync::mpsc::SyncSender<Result<CastStream, CastRefusal>>,
    },
    /// Ends one screen cast stream; see [`ControlHandle::stop_cast`].
    CastStop { session: SessionId },
    /// Ends every screen cast stream one connection holds; see [`ControlHandle::stop_casts_of`].
    CastStopAll { client: ClientId },
}

/// The commands a control handle queued, and the ping that wakes the loop for them.
struct Control {
    queue: Mutex<VecDeque<Command>>,
    ping: Ping,
    screenshots: Screenshots,
    /// The global scale and the `output` sections a control handle asked for and the loop has not applied yet. The
    /// backend is owned by the loop, so neither can be applied from the command queue, which has no backend. They share
    /// one lock so that a document's two parts are taken in one turn.
    monitors: Mutex<MonitorsRequest>,
    /// The `input` section a control handle asked for and the loop has not given the backend yet. Like the scale,
    /// it waits for the loop because the backend is the loop's, and a newer section replaces an older one.
    input_settings: Mutex<Option<Box<gnoblin_config::Input>>>,
    /// Set when anything asked the loop to end. Nothing clears it: calloop's own stop flag is cleared as the loop is
    /// entered, which loses a request made before that, and this one is read by every turn of the loop, so a request
    /// is never lost and whoever made it can rely on the loop ending.
    stopping: std::sync::atomic::AtomicBool,
    /// Set when a logout ends the loop, so the caller can tell a logout from a stop.
    logout: std::sync::atomic::AtomicBool,
    /// Set when the backend reports that the device driving it is gone, which ends the loop with a failure.
    backend_lost: std::sync::atomic::AtomicBool,
}

/// What a control handle asked of the outputs and the loop has not applied yet. The outer [`Option`] of each part is
/// whether there is a request: the global scale (where [`None`] follows the system setting), and the `output` sections
/// (where [`None`] is a document with none). A newer request for a part replaces an older one that was not applied.
#[derive(Default)]
struct MonitorsRequest {
    global_scale: Option<Option<u32>>,
    sections: Option<Option<Box<gnoblin_config::Outputs>>>,
    /// Whether the sections that are not in force are to be tried again ([`ControlHandle::retry_output_sections`]).
    retry: bool,
}

impl Control {
    fn push(&self, command: Command) {
        self.queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(command);
        self.ping.ping();
    }

    /// Asks the loop to end after the turn it is in, or before its first turn when it has not started.
    ///
    /// The ping wakes a loop that is waiting, so the request is seen at once rather than when the wait times out.
    fn request_stop(&self) {
        self.stopping.store(true, std::sync::atomic::Ordering::SeqCst);
        self.ping.ping();
    }

    fn is_stopping(&self) -> bool {
        self.stopping.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn take_monitors(&self) -> MonitorsRequest {
        std::mem::take(&mut *self.monitors.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Records a request for the global scale, the sections, or both; a part left `None` keeps what is pending for it.
    fn request_monitors(&self, global_scale: Option<Option<u32>>, sections: Option<Option<gnoblin_config::Outputs>>) {
        {
            let mut pending = self.monitors.lock().unwrap_or_else(PoisonError::into_inner);
            if global_scale.is_some() {
                pending.global_scale = global_scale;
            }
            if let Some(sections) = sections {
                pending.sections = Some(sections.map(Box::new));
            }
        }
        self.ping.ping();
    }

    /// Records a request to try the `output` sections that are not in force again.
    fn request_output_retry(&self) {
        self.monitors.lock().unwrap_or_else(PoisonError::into_inner).retry = true;
        self.ping.ping();
    }

    fn take_input_settings(&self) -> Option<Box<gnoblin_config::Input>> {
        self.input_settings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    fn request_input_settings(&self, input: gnoblin_config::Input) {
        *self.input_settings.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(input));
        self.ping.ping();
    }

    fn drain(&self) -> Vec<Command> {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        queue.drain(..).collect()
    }

    fn screenshot(&self, output: OutputId) -> Option<Image> {
        self.screenshots.request(output, &self.ping)
    }

    fn screenshot_display(&self, output: OutputId) -> Option<Image> {
        self.screenshots.request_display(output, &self.ping)
    }
}

/// Binds the listening socket.
fn bind(path: &Path) -> Result<UnixListener, StartupError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(StartupError::Socket)?;
    }
    // A socket file left by a session that crashed makes bind fail with
    // `AddrInUse`; removing it first is what every compositor does.
    match std::fs::remove_file(path) {
        Ok(()) => log::debug!(socket = %path.display(), "removed a stale socket"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(StartupError::Socket(error)),
    }
    let listener = UnixListener::bind(path).map_err(StartupError::Socket)?;
    listener.set_nonblocking(true).map_err(StartupError::Socket)?;
    Ok(listener)
}

/// Binds the privileged socket and restricts it to its owner.
///
/// The privileged socket is the only door to screencopy and the other privileged globals.
/// The socket file is created under the process umask, so the mode is tightened straight
/// after the bind. The default location is `XDG_RUNTIME_DIR`, already owner-only, so this
/// is a second wall rather than the only one.
fn bind_owner_only(path: &Path) -> Result<UnixListener, StartupError> {
    let listener = bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(StartupError::Socket)?;
    Ok(listener)
}

/// Applies any `zwlr_output_configuration_v1` the clients queued this turn through the output engine, then publishes
/// the heads when the outputs changed and a configuration has not already published them.
fn sync_output_manager(state: &mut State, backend: &mut dyn Backend<State>, outputs_changed: bool) {
    let published = state.apply_output_configs(backend);
    if outputs_changed && !published {
        let heads = state.output_heads(backend);
        state.publish_output_heads(heads);
    }
}

/// Whether a backend event changes the connected set or an output's geometry.
fn is_output_change(event: &BackendEvent) -> bool {
    matches!(
        event,
        BackendEvent::OutputConnected(_)
            | BackendEvent::OutputDisconnected(_)
            | BackendEvent::OutputResized { .. }
            // A backend that lost the thing driving it has no outputs left, so the
            // layout is recomputed from an empty connected set.
            | BackendEvent::Disconnected
    )
}

/// Accepts every client that connected since the last wake.
///
/// The role is decided by which socket the connection arrived on and is recorded
/// before the client's first request, so its registry answer already knows.
fn accept_clients(listener: &UnixListener, state: &mut State, role: ClientRole) {
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                if let Err(error) =
                    state.insert_client(stream, Arc::new(WlCompositorClientState::new(&state.access())), role)
                {
                    log::warn!(%error, "a client could not be inserted");
                }
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                log::warn!(%error, "accept failed");
                return;
            }
        }
    }
}

/// The socket a session listens on when the caller names none.
fn default_socket_path() -> PathBuf {
    let directory = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, PathBuf::from);
    directory.join(DEFAULT_SOCKET_NAME)
}

/// The privileged socket a session listens on, or [`None`] when there is no runtime
/// directory to put it in.
///
/// Unlike the ordinary socket this never falls back to the temporary directory: that
/// directory is shared between users, and a privileged socket there would be reachable by
/// every local account. No runtime directory means no privileged socket at all.
#[must_use]
pub fn privileged_socket_path_in(runtime_dir: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    runtime_dir.map(|directory| PathBuf::from(directory).join(DEFAULT_PRIVILEGED_SOCKET_NAME))
}

/// The privileged socket path for the current user, from `XDG_RUNTIME_DIR`.
#[must_use]
pub fn default_privileged_socket_path() -> Option<PathBuf> {
    privileged_socket_path_in(std::env::var_os("XDG_RUNTIME_DIR").as_deref())
}

#[cfg(test)]
mod privileged_path_tests {
    use super::*;

    #[test]
    fn the_privileged_socket_lives_in_the_runtime_directory() {
        let path = privileged_socket_path_in(Some(std::ffi::OsStr::new("/run/user/1000")));
        assert_eq!(
            path,
            Some(PathBuf::from("/run/user/1000/gnoblin-wayland-privileged.sock"))
        );
    }

    #[test]
    fn no_runtime_directory_means_no_privileged_socket_not_a_shared_one() {
        assert_eq!(privileged_socket_path_in(None), None);
    }
}

/// Why a session could not start.
#[derive(Debug)]
pub enum StartupError {
    /// The event loop or one of its sources could not be created.
    EventLoop(CalloopError),
    /// A socket or receive buffer could not be created or duplicated.
    Io(io::Error),
    /// The Wayland display could not be created.
    Display(InitError),
    /// The listening socket could not be bound or cleaned up.
    Socket(io::Error),
    /// The keyboard keymap could not be built, so the seat cannot have a keyboard.
    Keyboard(smithay::input::keyboard::Error),
    /// The outputs could not be laid out.
    Layout(LayoutError),
    /// A redirect adapter could not register its globals.
    Extension(ExtensionError),
}

impl std::fmt::Display for StartupError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EventLoop(error) => write!(formatter, "the event loop could not be created: {error}"),
            Self::Io(error) => write!(formatter, "a socket or buffer could not be created: {error}"),
            Self::Display(error) => write!(formatter, "the Wayland display could not be created: {error:?}"),
            Self::Socket(error) => write!(formatter, "the listening socket could not be bound: {error}"),
            Self::Keyboard(error) => write!(formatter, "the keyboard keymap could not be built: {error}"),
            Self::Layout(error) => write!(formatter, "the output layout could not be computed: {error:?}"),
            Self::Extension(error) => write!(formatter, "a redirect adapter could not register: {error}"),
        }
    }
}

impl std::error::Error for StartupError {}

impl From<LayoutError> for StartupError {
    fn from(error: LayoutError) -> Self {
        Self::Layout(error)
    }
}

/// Why a running session stopped.
#[derive(Debug)]
pub enum LoopError {
    /// The event loop failed. This is a lost socket or a failed dispatch, not a
    /// client's protocol error.
    Stopped(CalloopError),
    /// The device that drives the backend went away: a nested session's parent compositor died, or the GPU was
    /// removed. Every output is gone and none can come back, so the session ends with a failure and a supervisor
    /// may start it again.
    BackendLost,
}

impl std::fmt::Display for LoopError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stopped(error) => write!(formatter, "the compositor loop stopped: {error}"),
            Self::BackendLost => write!(
                formatter,
                "the backend lost the device that drives it, so the session has no output and ends"
            ),
        }
    }
}

impl std::error::Error for LoopError {}
