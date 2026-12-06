//! Composition root: one runnable compositor process, and the only crate that
//! knows every subsystem.
//!
//! This is the integration crate: a process that
//! starts a Wayland session on a backend, keeps the live object graph the IPC
//! serves, and answers `gnoblinctl` and every other IPC client on
//! `$XDG_RUNTIME_DIR/gnoblin/ipc.sock`. Nothing here decides policy, renders or
//! speaks a protocol by hand: it wires [`gnoblin_wayland`], [`gnoblin_backend`],
//! [`gnoblin_model`] and the wire vocabulary together and gets out of the way.
//!
//! # What a run does
//!
//! 1. The schema is the graph's vocabulary, embedded at build time, and the
//!    version its `gnoblin` namespace declares is the IPC version this process
//!    serves — the plan makes that exactly the Gnoblin version.
//! 2. The IPC socket is prepared and bound before anything else, on a directory
//!    only this user can reach. Binding first is what lets a plugin connect the
//!    moment it sees the file, and it is where a second compositor is refused
//!    rather than allowed to overwrite a live socket.
//! 3. The Wayland session starts on the backend [`SessionConfig::backend`] names, with
//!    an [`gnoblin_wayland::Observer`] that forwards every published snapshot.
//! 4. The loop runs on this thread. The IPC server owns the graph on another one,
//!    because a calloop loop and the backend it drives are not `Send`; the two
//!    sides meet at the snapshot, which is the session's own description of its
//!    windows and lock state.
//! 5. When the loop stops, the IPC server is told to stop, both threads are
//!    joined and the socket is removed.
//!
//! # The object graph
//!
//! [`SessionSync`] owns it: one `session` object carrying the version, and one
//! `window` object per managed window carrying the title, the app id, focus and the
//! frame rectangle. Every change is a property diff with its revision, published
//! from the same [`SessionSnapshot`] every other reader sees, so the graph cannot
//! describe a window the session does not have. `window.focus` is the one method
//! this slice serves, and it goes through [`gnoblin_wayland::ControlHandle::focus`]
//! into the window manager, so focus policy still decides.
//!
//! # Failure modes first
//!
//! Each entry names the test that covers it, in `tests/ipc.rs` unless it says
//! otherwise.
//!
//! 1. **A stale socket blocks the next session.** A socket file a crashed session
//!    left behind is replaced, because nothing is listening on it:
//!    `a_stale_socket_is_replaced`.
//! 2. **Two compositors bind one socket.** The second start is refused with the
//!    path named and the first session keeps serving its clients:
//!    `two_compositors_on_one_socket_are_refused`.
//! 3. **The socket directory is reachable by other users.** A directory that is not
//!    `0700` and owned by this user is refused before anything binds, so no other
//!    account can drive the compositor: `a_reachable_socket_directory_is_refused`.
//! 4. **An IPC peer's crash stops the compositor.** A connection that dies
//!    mid-subscription ends that connection, its subscriptions and its pending
//!    operations, and the session keeps serving everyone else:
//!    `an_ipc_peer_that_dies_does_not_stop_the_compositor`.
//! 5. **A window object outlives its surface.** A client that disconnects leaves no
//!    `window` object behind, and the object it had is closed once:
//!    `a_window_object_outlives_its_surface_only_until_the_surface_ends`.
//! 6. **Focus is called on a window that is gone.** The call is refused with
//!    `object-unknown` instead of focusing an identity nobody holds, and the session
//!    keeps running: `focus_on_a_closed_window_is_refused`.
//! 7. **A client speaks a version this compositor cannot serve.** The handshake
//!    refuses before any envelope is decoded and names both versions:
//!    `a_wrong_version_client_is_refused`.
//! 8. **The graph publishes a window the session does not have, or keeps one it
//!    lost.** The diffs are computed from the snapshot, and the pure mapping is
//!    tested on its own in `ipc::session`'s tests.
//!
//! # Where the next lane plugs in
//!
//! Every seam below is a trait, a channel or a match arm, so a subsystem lands
//! without editing an existing module:
//!
//! - a backend is a variant of [`Backend`] and one arm of its `build`;
//! - a new IPC member is one arm of the IPC server's dispatch (a private module:
//!   `src/ipc/server.rs`), or a schema member plus a generated client;
//! - a snapshot consumer is a second [`gnoblin_wayland::Observer`];
//! - requests (prompts, polkit, GeoClue) are the [`gnoblin_model::RequestBroker`] the
//!   dispatcher owns: a privileged connection offers one, the slot registry routes it to
//!   the connection that provides the slot, and both sides learn its one completion;
//! - a setting read only at start is one applier, a pure function of the accepted document, called from
//!   [`StartupDocument::apply`], which reads that document once for every applier.

mod backend;
/// Which backend a started session drives: the setting, the environment override and the host.
pub mod backend_select;
mod compat;
mod config_source;
mod cursor;
mod eis;
/// A plugin that runs in the compositor process on its own thread, through the tree link and the mailbox the host serves.
pub mod inproc_plugin;
mod ipc;
mod log_store;
mod monitors;
/// Portal negotiation, the pure decision layer behind the `org.freedesktop.impl.portal` services.
pub mod portal;
/// Where a library that is not the core registers the desktop policy the compositor asks it for: the window manager, the
/// portal dialog UI and the configuration observer.
pub mod providers;
/// The plugins' synchronous hooks and protocols, which the compositor thread runs (`gnoblin_wayland`'s `plugin_hooks`), and the
/// input types a filter is given: what the core library registers a plugin's hooks with.
pub mod plugin_hooks {
    pub use gnoblin_backend::{
        DeviceCaps, DeviceInfo, DeviceKind, InputEvent, RawTouchpadKind, RawTouchpadPhase, RawTouchpadSample,
        TabletAxes, TabletEvent, TouchPhase,
    };
    pub use gnoblin_types::{DeviceId, OutputId, Point, PointF};
    pub use gnoblin_wayland::{
        AxisSource, FrameHook, FrameInfo, FramePhase, Hit, HitTester, HookOwner, HookedInput, InArg, InputFilter,
        OutArg, PluginHooks, ProtocolError, ProtocolEvent, ProtocolHandler, ProtocolMessage, ScrollAxis, ScrollFrame,
        Verdict,
    };
}
mod renderer;
mod schema;
mod session_tables;
mod startup;
mod xwayland;

use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;

use gnoblin_wayland::{ControlHandle, LoopError, Server, StartupError};

#[cfg(feature = "drm")]
pub use backend::drm_hint;
pub use backend::{Backend, OutputTap};
pub use backend_select::SelectError as BackendSelectError;
pub use compat::configure_compat_extensions;
pub use config_source::ConfigSource;
pub use eis::EisGate;
pub use gnoblin_config::{LogConsole, Logging, logging_from_environment};
pub use gnoblin_proto::LOGOUT_EXIT_CODE;
pub use gnoblin_types::Version;
pub use gnoblin_wayland::{Extension, Observer, SessionSnapshot, default_privileged_socket_path};
pub use gnoblin_xwayland::xsettings::XSettings;
pub use ipc::{IpcError, Privileged, SessionSync, guardian_from_environment};
pub use log_store::open_log_file;
pub use schema::catalog;
pub use startup::{DocumentHome, StartupDocument};

use gnoblin_backend::nested::NestedError;
use gnoblin_model::ModelError;
use gnoblin_schema::SchemaError;

gnoblin_log::logger!(log = "compositor");

/// How a compositor session is configured.
///
/// Not `Clone`: a session's configuration owns the privileged connections it was handed,
/// and duplicating a descriptor would give two owners of one socket.
#[derive(Debug, Default)]
pub struct SessionConfig {
    /// The backend the session drives.
    pub backend: Backend,
    /// The renderer the `compositor.renderer` setting names, or [`None`] for `auto`, which is the
    /// renderer the backend draws with by default.
    ///
    /// [`StartupDocument::apply`] fills it from the accepted document. A renderer the
    /// backend cannot use is refused at startup with [`Error::RendererRefused`].
    pub renderer: Option<gnoblin_config::RendererChoice>,
    /// The treatment a capture gives a secure layer, from the `capture.secure-treatment` setting,
    /// or [`None`] for the default, `mask`.
    ///
    /// [`StartupDocument::apply`] fills it from the accepted document, beside [`Self::renderer`].
    pub secure_treatment: Option<gnoblin_config::CaptureSecureTreatment>,
    /// The X11 session, or [`None`] for a session that starts no X server.
    ///
    /// [`None`] is the default. [`Some`] starts Xwayland under `gnoblin-xwayland`'s
    /// supervisor with these settings, and the compositor ticks it and owns its window policy.
    pub xwayland: Option<gnoblin_xwayland::Settings>,
    /// The XSETTINGS owner the X11 session publishes to X11 clients, or [`None`] for none.
    ///
    /// Only read when [`Self::xwayland`] is [`Some`]: without an X server there is no root window to
    /// publish on. The owner is asked for its values once the X11 window manager is up.
    pub xsettings: Option<Box<dyn gnoblin_xwayland::xsettings::XSettings>>,
    /// The directory the `Xwayland` binary is looked for in, or [`None`] for `PATH`.
    ///
    /// A test points it at a directory with a fake server, so the session never reads the
    /// process's own `PATH`. [`run`](Self::run) takes it once; every later start uses the same.
    pub xwayland_path: Option<std::ffi::OsString>,
    /// How the Wayland session itself is configured: its socket, seat, workspaces
    /// and window management options.
    pub wayland: gnoblin_wayland::Config,
    /// The IPC socket, or [`None`] for `$XDG_RUNTIME_DIR/gnoblin/ipc.sock`.
    ///
    /// A test passes its own path so the run touches no shared directory.
    pub ipc_socket: Option<PathBuf>,
    /// The uid whose connections to the IPC socket are the session owner's, or [`None`] for the
    /// uid this process runs as, which is what every real session uses.
    ///
    /// The owner is read from the kernel's peer credentials, so a test cannot make a connection
    /// of another uid. It sets this to a uid that is not its own instead, and its ordinary
    /// connections are then not the owner's: they are refused every owner member. Privileged
    /// role connections are the guardian's and stay the owner's either way.
    pub ipc_owner_uid: Option<u32>,
    /// The `polkit-agent-helper-1` the polkit dialog runs, or [`None`] to look for the distribution's
    /// in the usual install paths. No environment variable overrides the search, because the helper runs PAM. A
    /// test passes a fake helper here, so no test touches the machine's PAM or polkitd.
    pub polkit_helper: Option<PathBuf>,
    /// The EIS endpoint's consent gate. The endpoint is served at `eis.sock` beside the IPC
    /// socket, and every connection on it waits until the gate grants it input.
    pub eis: EisGate,
    /// A handle a supervisor or a test stops the session with.
    pub stop: Option<StopHandle>,
    /// The privileged roles this process serves, which [`ipc::Privileged::declared`] builds. The
    /// connections arrive over [`SessionConfig::guardian`], one handover per privileged child.
    pub privileged: Vec<ipc::Privileged>,
    /// The guardian's control socket, from which privileged connections arrive as handovers.
    ///
    /// The guardian keeps this open for the whole session and sends one handover for each
    /// privileged child it starts, naming the role the child was made for. The binary role
    /// reads it with [`guardian_from_environment`]. `None` means there is no guardian, so no
    /// privileged connection is ever accepted; a test passes one end of a socket pair it made.
    pub guardian: Option<UnixStream>,
    /// The power backend `gnoblin.session.poweroff()`, `reboot()`, `suspend()` and `hibernate()`
    /// reach, or [`None`] for a session that links none: every power verb is then refused
    /// `unavailable`. The binary passes the machine's init-system backend; a test passes a fake.
    pub power: Option<Box<dyn gnoblin_model::PowerBackend>>,
    /// The accepted document the settings this process reads only at start came from, or [`None`]
    /// when it started with none, which is the defaults.
    ///
    /// [`StartupDocument::apply`] records it beside the settings it reads. A commit is
    /// compared with it to name the settings the running compositor cannot apply
    /// (`crates/gnoblin-config/reload.md`); a test that sets those tables by hand sets this too.
    pub started_with: Option<gnoblin_config::Config>,
    /// Where each document the runtime commits is kept as the last accepted one, so a restart, and the services role
    /// at its start, read it back; or [`None`] to keep nothing, which is what a test that sets no home gets.
    ///
    /// [`StartupDocument::apply`] sets it to the home the start-up document was read from.
    pub last_good: Option<DocumentHome>,
    /// The `config.kdl` this session reads its configuration from, or [`None`] for a session whose configuration is only what
    /// a plugin commits.
    ///
    /// [`StartupDocument::apply`] sets it when the configuration it located is a `config.kdl`. The session then applies the
    /// document at start, watches the files it read and applies an edit to any of them, and answers `config.reload` by reading
    /// the files again. What a plugin commits is laid under it: each section of the file replaces the plugin's whole.
    pub config_source: Option<ConfigSource>,
    /// A tap a test feeds the input events a real device sends and the EIS protocol cannot carry (a touchpad's
    /// gestures), or [`None`] for the usual session. The session fills it when it starts serving.
    pub input_tap: Option<InputTap>,
    /// A tap a test hotplugs virtual outputs of a headless session with, or [`None`] for the usual session. The
    /// session fills it when it builds its backend.
    pub output_tap: Option<OutputTap>,
    /// The plugin host to run in this process, on a thread of its own, or [`None`] for a session with no plugins. There is
    /// one plugin host and it serves every plugin of the session; it holds the tree through an in-process link
    /// ([`inproc_plugin`]), and the loop never runs its code.
    pub plugin_host: Option<inproc_plugin::InProcPluginSpec>,
    /// Where providers are registered. The default is empty slots, which is the core-only session: `NullWm`, no dialog UI
    /// and the default settings. The core library keeps one for the process and registers std in it; a test registers the
    /// provider it wants to run under. Registrations made before the session serves take effect when it does.
    pub providers: providers::ProviderSlots,
}

/// Where a test sends input a device would, into a running session.
///
/// An event goes through the same seat path as a device's: the lock gate, the grabs, the bindings and the claims
/// apply to it. It is empty until the session serves, and every clone shares one session.
#[derive(Clone, Debug, Default)]
pub struct InputTap {
    sink: Arc<std::sync::Mutex<Option<gnoblin_wayland::InputSink>>>,
}

impl InputTap {
    /// A tap with no session behind it.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sends `event` to the session as if the backend had delivered it. `false` when no session serves yet.
    pub fn inject(&self, event: gnoblin_backend::InputEvent) -> bool {
        let sink = self.sink.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(sink) = sink.as_ref() else {
            return false;
        };
        sink.inject(event);
        true
    }

    /// Points the tap at the session that serves through `sink`.
    fn fill(&self, sink: gnoblin_wayland::InputSink) {
        *self.sink.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(sink);
    }
}

/// A handle that stops a running session from another thread.
///
/// A [`gnoblin_wayland::Server`] is created and run on one thread, so a supervisor
/// that started the process in another thread cannot hold its
/// [`ControlHandle`]. This is the seam: the handle is a request, and the run's own
/// watcher resolves it into `ControlHandle::stop`, which is the only way the loop
/// is ever stopped.
#[derive(Clone, Debug)]
pub struct StopHandle {
    requested: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
}

impl Default for StopHandle {
    fn default() -> Self {
        Self::new()
    }
}

impl StopHandle {
    /// A handle that has not been asked to stop.
    #[must_use]
    pub fn new() -> StopHandle {
        StopHandle {
            requested: Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new())),
        }
    }

    /// Asks the session to stop after its current turn. It is safe to call more than
    /// once, and from any thread.
    pub fn request(&self) {
        let (requested, wake) = &*self.requested;
        let mut guard = requested.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // The flag is set under the lock and the waiter is woken after it, so a waiter that
        // checks the flag before this call cannot miss the wake-up.
        *guard = true;
        wake.notify_all();
    }

    /// Whether a stop has been requested.
    #[must_use]
    pub fn requested(&self) -> bool {
        let (requested, _) = &*self.requested;
        *requested.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Blocks until a stop is requested.
    fn wait(&self) {
        let (requested, wake) = &*self.requested;
        let mut guard = requested.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while !*guard {
            guard = wake.wait(guard).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

/// The Gnoblin version this build serves, which is its IPC version.
///
/// It is the schema's, not the package's: the plan makes the IPC version exactly the
/// Gnoblin version, and a candidate build (`0.2.0-alpha.N`) advertises the triple of
/// the release it becomes.
#[must_use]
pub fn version() -> Version {
    let (major, minor, patch) = gnoblin_proto::IPC_VERSION;
    Version::new(major, minor, patch)
}

/// The compositor process.
pub struct Compositor;

/// How a session ended, when [`Compositor::run`] returns without an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionEnd {
    /// The session stopped for a reason other than a logout.
    Stopped,
    /// A logout request ended the session. The session wrapper exits with the logout code, so
    /// the guardian ends the session instead of restarting it.
    LoggedOut,
}

impl Compositor {
    /// Runs a session until it stops, and reports whether a logout ended it.
    ///
    /// The Wayland loop runs on the calling thread — a calloop loop and the backend
    /// it drives cannot move between threads — so this returns only when the session
    /// does. A supervisor that needs the handle back passes a [`StopHandle`] in
    /// [`SessionConfig::stop`].
    ///
    /// # Errors
    ///
    /// [`Error::Schema`] when the embedded schema cannot be loaded,
    /// [`Error::Ipc`] when the socket cannot be prepared or bound,
    /// `Error::Drm` a machine that cannot start the hardware backend (`Error::DrmNotBuilt` in a build without the `drm`
    /// feature), and
    /// [`Error::Nested`] a parent compositor that cannot host the session. [`Error::Wayland`]
    /// when the Wayland session cannot start, and [`Error::Loop`] when the running loop fails.
    pub fn run(mut config: SessionConfig) -> Result<SessionEnd, Error> {
        // The schema is embedded at build time (see `schema.rs`), so a failure here is a
        // problem with this build rather than with the host configuration.
        let catalog = schema::catalog().map_err(Error::Schema)?;
        let version = version();
        let mut store = SessionSync::new(catalog, version).map_err(Error::Model)?;

        let path = match &config.ipc_socket {
            Some(path) => path.clone(),
            None => gnoblin_client::unix::socket_path(|name| std::env::var(name).ok()).map_err(Error::IpcPath)?,
        };

        // Everything the socket has to be — its directory, its mode, no live
        // compositor — is settled before a Wayland session exists to tear down, and
        // the socket is bound before the loop starts so a plugin that sees the file can
        // connect.
        let prepared = ipc::SocketPath::prepare(&path, version).map_err(Error::Ipc)?;
        let (events, received) = ipc::events();
        // The tree is built before the Wayland session starts, because its frame runs the tree's
        // hooks, and its events go to the same channel the dispatcher reads. It accepts a shader effect only when
        // `compositor.user-shaders` is on; the seat publishes the same value.
        let tree = ipc::TreeHostHandle::new(events.clone())
            .map_err(|error| Error::Ipc(ipc::IpcError::Tree(error)))?
            .with_user_shaders(config.wayland.user_shaders)
            .with_shader_refusals(config.wayland.shader_refusals.clone());
        // The plugin host, when the session runs one, is served by the same tree host as a connection on the socket.
        let tree_for_host = tree.clone();
        let (observer, pending) = ipc::wake(events.clone());

        // The display name a client puts in `WAYLAND_DISPLAY` is the Wayland socket's file
        // name, and it has to be read before the configuration is moved into the server.
        let display_name = config
            .wayland
            .socket_path
            .as_ref()
            .and_then(|path| path.file_name())
            .map_or_else(
                || gnoblin_wayland::DEFAULT_SOCKET_NAME.to_owned(),
                |name| name.to_string_lossy().into_owned(),
            );
        // The privileged display is named the same way, and read here for the same reason.
        let privileged_display = config
            .wayland
            .privileged_socket_path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned());
        let started_document = config.started_with.as_ref().map(gnoblin_config::Config::document_json);
        // The accepted document the session starts with asks for reduced motion the way a commit does: a plugin that commits no document of
        // its own (a Rust or a Python one) would otherwise never see its setting take effect.
        let started_reduced_motion = config
            .started_with
            .as_ref()
            .and_then(|started| started.appearance.as_ref())
            .and_then(|appearance| appearance.reduced_motion)
            .unwrap_or(false);
        let backend_name = config.backend.name();
        // The tree says where the session runs and which configuration file it reads, before anything is ready to read it.
        store.set_backend(backend_name);
        store.set_config_file(
            &config
                .config_source
                .as_ref()
                .map(|source| source.path().display().to_string())
                .unwrap_or_default(),
        );
        let backend = config.backend.build_tapped(
            config.renderer.unwrap_or(gnoblin_config::RendererChoice::Auto),
            config.secure_treatment.map_or_else(
                Default::default,
                gnoblin_backend::render::renderer::secure_treatment_from_setting,
            ),
            config.output_tap.as_ref(),
        )?;
        // A `call` shortcut reaches the plugin host's exports; the loop queues the call and never waits for it.
        let export_calls = config
            .plugin_host
            .as_ref()
            .and_then(inproc_plugin::InProcPluginSpec::control)
            .map(|control| {
                gnoblin_wayland::ExportCalls::new(move |shortcut, export, args| {
                    let (shortcut, export_name) = (shortcut.to_owned(), export.to_owned());
                    control.call(
                    export.to_owned(),
                    args.to_vec(),
                    Box::new(move |outcome| {
                        if let Err(reason) = outcome {
                            log::warn!(%shortcut, export = %export_name, %reason, "the shortcut's call ran nothing");
                        }
                    }),
                );
                })
            });
        let wayland = gnoblin_wayland::Config {
            observer: Some(observer),
            tree: tree.hooks(),
            export_calls,
            ..config.wayland
        };
        // The guardian's report goes out once the server is ready, and the X11 factory reports the
        // display through the same reporter, so the reporter is made before the factory.
        let reporter = Arc::new(std::sync::Mutex::new(gnoblin_client::Reporter::new(|name| {
            std::env::var(name).ok()
        })));
        // The X11 factory outlives this start: a commit that changes the `xwayland` table builds the
        // next server through it, so the search path and the XSETTINGS owner stay the same.
        let xwayland_path = config.xwayland_path.take().or_else(|| std::env::var_os("PATH"));
        let x11_status = Arc::new(std::sync::Mutex::new(xwayland::X11Status::default()));
        let mut xwayland_factory = xwayland::factory(
            xwayland_path.clone(),
            config.xsettings.take(),
            Arc::clone(&reporter),
            Arc::clone(&x11_status),
        );
        let applied = config.xwayland.clone();
        let server = match xwayland_factory(applied.clone()) {
            // No X11: the server has no X server, no grab manager and no process.
            None => Server::new(backend, wayland),
            Some(session) => Server::with_xwayland(backend, wayland, session),
        }
        .map_err(Error::Wayland)?;
        let control = server.control();
        if started_reduced_motion {
            control.set_reduced_motion(true);
        }
        // The providers registered before the session served (std, which the core library registers while it starts) take
        // effect now, with the accepted document the session started with, which an observer is told first.
        if let Some(started) = &started_document {
            config.providers.commit_document(started.clone());
        }
        config.providers.attach(control.clone());
        if let Some(tap) = &config.input_tap {
            tap.fill(control.input_sink());
        }
        let observation = server.observation();

        // The EIS endpoint is bound first: the IPC socket is what a client connects to, and the
        // session's ready signal goes out with it, so a client that sees either looks for
        // `eis.sock` straight away and has to find it. Every connection on it waits for a grant.
        let eis_gate = config.eis.clone();
        eis_gate
            .serve(&eis::socket_path(&path), control.input_sink())
            .map_err(Error::Eis)?;
        store.ready();

        let ipc = ipc::IpcServer::start(
            prepared,
            store,
            control.clone(),
            ipc::Channels {
                events,
                received,
                pending,
                observation,
            },
            ipc::PrivilegedInputs {
                roles: config.privileged,
                guardian: config.guardian,
                owner_uid: config.ipc_owner_uid,
                eis: eis_gate.clone(),
            },
            ipc::Services {
                tree,
                xwayland: xwayland::XwaylandReconciler::new(
                    applied,
                    xwayland_path,
                    xwayland_factory,
                    Arc::clone(&reporter),
                    x11_status,
                ),
                power: config.power.take(),
                started_with: config.started_with.take().unwrap_or_else(|| {
                    gnoblin_config::Config::from_json_bytes(b"{}").expect("the empty document is valid")
                }),
                last_good: config.last_good.take(),
                config_source: config.config_source.take(),
                polkit_helper: config.polkit_helper.take(),
                plugin_host: config
                    .plugin_host
                    .as_ref()
                    .and_then(inproc_plugin::InProcPluginSpec::control),
                providers: config.providers.clone(),
                reporter: Arc::clone(&reporter),
            },
        )
        .map_err(Error::Ipc)?;

        // The guardian waits for this report before it starts anything else: the session's
        // later children need the display, and the plan ends the session when a required
        // variable is missing.
        let mut environment = vec![
            ("WAYLAND_DISPLAY".to_owned(), display_name.clone()),
            ("GNOBLIN_IPC_SOCKET".to_owned(), path.display().to_string()),
        ];
        // Only a session with a runtime directory has a privileged socket; without one the
        // variable is left out, and the guardian then publishes nothing for it.
        if let Some(name) = &privileged_display {
            environment.push(("GNOBLIN_PRIVILEGED_DISPLAY".to_owned(), name.clone()));
        }
        // The programs this process starts for the user (a plugin's, a shortcut's) get the same variables the guardian
        // gives the children it starts from now on, not the ones this process was started with: a nested session's
        // `WAYLAND_DISPLAY` is its host's.
        gnoblin_client::children::publish(&environment);
        reporter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .ready(&environment);
        log::info!(socket = %path.display(),
            display = %display_name,
            version = %version,
            backend = backend_name,
            "serving"
        );
        // The plugin host starts last, when the tree it attaches to is served. Its thread is the only place plugin code runs;
        // the loop below never runs it.
        let plugin = match config.plugin_host.take() {
            // It reports to the guardian on the descriptor the compositor reports its own readiness on.
            Some(spec) => {
                match inproc_plugin::InProcPlugin::spawn(&tree_for_host, spec.reporting_to(Arc::clone(&reporter))) {
                    Ok(plugin) => Some(plugin),
                    Err(error) => {
                        eis_gate.stop();
                        ipc.shutdown();
                        let _ = std::fs::remove_file(&path);
                        return Err(Error::Plugin(error));
                    }
                }
            }
            None => None,
        };
        // The watcher is joined below, and it only returns once a stop is requested. The stop
        // is therefore requested after the loop ends, even when the loop stopped on its own.
        let stop = config.stop.clone();
        let watcher = spawn_watcher(stop.clone(), control.clone());

        // The loop's result is kept and returned after cleanup, so a loop error still stops the
        // EIS gate and shuts the IPC server down first.
        let loop_result = server.run();
        // The loop answers nothing from here: a provider that ends now must not wait for it.
        config.providers.detach();
        // The plugin goes first: it talks to the tree and to the guardian, and neither is torn down yet.
        if let Some(plugin) = plugin {
            let end = plugin.stop();
            log::info!(%end, "the in-process plugin is stopped");
        }
        eis_gate.stop();
        ipc.shutdown();
        if let Some(watcher) = watcher {
            // The watcher waits for exactly this: a stop it can then resolve.
            if let Some(stop) = &stop {
                stop.request();
            }
            let _ = watcher.join();
        }
        // The socket file is removed after both threads have stopped. A removal error is
        // ignored because the file may already be gone.
        let _ = std::fs::remove_file(&path);
        let session_end = if control.logged_out() {
            SessionEnd::LoggedOut
        } else {
            SessionEnd::Stopped
        };
        loop_result.map(|()| session_end).map_err(Error::Loop)
    }
}

/// Why a session could not start or did not stop cleanly.
#[derive(Debug)]
pub enum Error {
    /// The embedded schema could not be loaded or is not valid.
    Schema(SchemaError),
    /// The EIS socket could not be bound.
    Eis(std::io::Error),
    /// The in-process plugin's thread or mailbox could not be created.
    Plugin(std::io::Error),
    /// No IPC socket path could be resolved from the environment.
    IpcPath(String),
    /// The IPC socket could not be prepared or bound.
    Ipc(IpcError),
    /// The Wayland session could not start.
    Wayland(StartupError),
    /// The running Wayland loop failed.
    Loop(LoopError),
    /// The object graph refused the session object, which means the schema and this
    /// crate disagree about it.
    Model(ModelError),
    /// The nested backend could not connect to its parent compositor.
    Nested(NestedError),
    /// The hardware backend could not start. The step that failed is in the error and the way out is the hint, so
    /// the session is refused with what to do rather than started on another backend.
    #[cfg(feature = "drm")]
    Drm {
        /// What could not be opened.
        error: gnoblin_backend_drm::DrmError,
        /// What to do about it ([`drm_hint`]).
        hint: &'static str,
    },
    /// The session asked for the hardware backend, and this build was made without the `drm` feature, so none of its
    /// code is in the process. Nothing else is started in its place.
    #[cfg(not(feature = "drm"))]
    DrmNotBuilt,
    /// The renderer the `compositor.renderer` setting names cannot be used by the selected
    /// backend. The setting is named, and the session does not start with another renderer in
    /// its place.
    RendererRefused {
        /// The setting, as the configuration spells it.
        leaf: &'static str,
        /// The renderer the setting names.
        renderer: &'static str,
        /// The backend's name, as [`Backend::name`] reports it.
        backend: &'static str,
        /// Why the backend cannot draw with it.
        reason: &'static str,
    },
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Schema(error) => write!(formatter, "the object schema cannot be loaded: {error}"),
            Error::IpcPath(reason) => write!(formatter, "{reason}"),
            Error::Ipc(error) => write!(formatter, "{error}"),
            Error::Eis(error) => write!(formatter, "the EIS socket cannot be served: {error}"),
            Error::Plugin(error) => write!(formatter, "the in-process plugin cannot be started: {error}"),
            Error::Wayland(error) => write!(formatter, "the Wayland session cannot start: {error}"),
            Error::Loop(error) => write!(formatter, "the Wayland session stopped: {error}"),
            Error::Model(error) => write!(formatter, "the object graph refused the session: {error}"),
            Error::Nested(error) => write!(formatter, "the nested session cannot start: {error}"),
            #[cfg(feature = "drm")]
            Error::Drm { error, hint } => write!(formatter, "the drm backend cannot start: {error}; {hint}"),
            #[cfg(not(feature = "drm"))]
            Error::DrmNotBuilt => write!(
                formatter,
                "the drm backend cannot start: this build has no DRM backend; rebuild with feature drm"
            ),
            Error::RendererRefused {
                leaf,
                renderer,
                backend,
                reason,
            } => write!(
                formatter,
                "{leaf} = {renderer}: the {backend} backend cannot draw with it: {reason}"
            ),
        }
    }
}

impl std::error::Error for Error {}

/// A watcher that turns a [`StopHandle`] into the loop's own stop.
///
/// It exists because the server is created and run on this thread: the handle is
/// the only part of the session another thread may hold, so it is resolved here into
/// the [`ControlHandle`] the loop answers.
fn spawn_watcher(stop: Option<StopHandle>, control: ControlHandle) -> Option<JoinHandle<()>> {
    let stop = stop?;
    Some(std::thread::spawn({
        let stop = stop.clone();
        move || {
            stop.wait();
            control.stop();
        }
    }))
}
