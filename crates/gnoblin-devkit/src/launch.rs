//! Starting a nested Gnoblin session for the devkit.
//!
//! A started session is the whole session a user logs into (the guardian, its plugin host, services and portal) on the
//! headless backend, kept apart from the desktop the devkit runs on:
//!
//! - its own `0700` runtime directory (`$XDG_RUNTIME_DIR/gnoblin-devkit-<pid>-<n>`), which holds its IPC and Wayland
//!   sockets, and its own state and cache directories under it, so its log, output profiles and caches are its own;
//! - its own `dbus-daemon`, so its services own their names on a bus of their own and not on the desktop's. The bus runs
//!   in the session's environment (its runtime, state and cache directories, `PIPEWIRE_REMOTE`, the variables removed
//!   from it, and [`LaunchOptions::env`]), so a service or application it starts on demand resolves the session's
//!   Wayland socket and not one in the desktop's runtime directory;
//! - the devkit link ([`crate::display`]): one end of a socket pair, inherited under
//!   [`gnoblin_proto::devkit_link::LINK_VARIABLE`], which the guardian hands to the compositor and to nothing else. Its
//!   headless backend shows each output's frames to the devkit over it and takes the devkit window's input from it; no
//!   path names it, so no other process reaches it;
//! - the desktop's PipeWire daemon (`PIPEWIRE_REMOTE`), where the session publishes the screen casts its own clients
//!   ask for (a screenshot tool, a screen recorder);
//! - the user's configuration and data directories, so the user's plugins load, and the `config.kdl` the devkit names
//!   with `--config`.
//!
//! What it writes to its standard output and error is the session's log, kept in a [`SessionLog`]. Dropping the
//! [`NestedSession`] ends the session (TERM, then KILL after [`STOP_PATIENCE`]), its bus, and removes its directory;
//! so does a TERM, INT or HUP the devkit gets once [`stop_sessions_on_signals`] runs, for every session it started.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gnoblin_proto::devkit_link;

use crate::display::{DisplayHandle, DisplayLink};
use crate::renderer::{self, Renderer, RendererChoice};

/// The file name of the session's Wayland socket in its runtime directory: the compositor's default socket name.
pub const WAYLAND_SOCKET_NAME: &str = "gnoblin-wayland.sock";

/// The file name of the IPC socket the devkit gives a session it starts, in its runtime directory.
pub const IPC_SOCKET_NAME: &str = "ipc.sock";

/// How long a started session may take to serve its IPC and Wayland sockets.
pub const START_PATIENCE: Duration = Duration::from_secs(60);

/// How long a session has to end after TERM before it is killed.
pub const STOP_PATIENCE: Duration = Duration::from_secs(10);

/// How many lines of the session's output the log keeps.
pub const LOG_LINES: usize = 5000;

/// How often a wait looks again.
const POLL: Duration = Duration::from_millis(25);

/// The variable the session reads its `config.kdl` path from, which must not leak in from the devkit's own session.
const CONFIG_VARIABLE: &str = gnoblin_plugin_lookup::CONFIG_VARIABLE;

/// Numbers the runtime directories of the sessions one devkit process starts.
static NEXT_SESSION: AtomicUsize = AtomicUsize::new(0);

/// The file name of the configuration a session started with a renderer reads, in its runtime directory
/// ([`renderer::override_text`]).
pub const RENDERER_CONFIG_NAME: &str = "devkit-session.kdl";

/// Every session this process started and has not stopped, by number: what a signal stops ([`stop_all`]).
static LIVE: Mutex<BTreeMap<usize, OwnedSession>> = Mutex::new(BTreeMap::new());

fn live() -> std::sync::MutexGuard<'static, BTreeMap<usize, OwnedSession>> {
    LIVE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How to start a session.
#[derive(Clone, Debug)]
pub struct LaunchOptions {
    /// The `gnoblin` launcher to run.
    pub gnoblin: PathBuf,
    /// The `config.kdl` the session reads (`--config`), and the file plugin switches edit.
    pub config: PathBuf,
    /// The PipeWire daemon's socket the session publishes its casts on; `None` for the desktop's (`PIPEWIRE_REMOTE`, else
    /// `$XDG_RUNTIME_DIR/pipewire-0`).
    pub pipewire: Option<PathBuf>,
    /// More environment for the session, applied last (a test points the configuration and data directories at a
    /// private home with it).
    pub env: Vec<(OsString, OsString)>,
    /// The renderer the session draws with, written over `config`'s `compositor.renderer` in a file of the session's
    /// own ([`RENDERER_CONFIG_NAME`]); `None` leaves the setting to `config`. `config` itself is not changed, and stays
    /// the file plugin switches edit.
    pub renderer: Option<Renderer>,
}

/// Why a session did not start.
#[derive(Debug)]
pub enum LaunchError {
    /// The runtime directory could not be made.
    Directory {
        /// The directory.
        path: PathBuf,
        /// The error.
        error: std::io::Error,
    },
    /// The private bus did not start.
    Bus(String),
    /// The devkit link could not be made.
    Link(std::io::Error),
    /// The launcher could not be run.
    Spawn {
        /// The launcher.
        program: PathBuf,
        /// The error.
        error: std::io::Error,
    },
    /// The session ended before it served.
    Exited {
        /// How it ended.
        status: ExitStatus,
        /// The last lines it wrote.
        log: String,
    },
    /// The session did not serve within [`START_PATIENCE`].
    Timeout {
        /// What it did not reach.
        what: String,
        /// The last lines it wrote.
        log: String,
    },
}

impl std::fmt::Display for LaunchError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Directory { path, error } => {
                write!(
                    formatter,
                    "the session directory {} could not be made: {error}",
                    path.display()
                )
            }
            Self::Bus(reason) => write!(formatter, "the session's D-Bus bus did not start: {reason}"),
            Self::Link(error) => write!(formatter, "the devkit link to the session could not be made: {error}"),
            Self::Spawn { program, error } => write!(formatter, "{} could not be run: {error}", program.display()),
            Self::Exited { status, log } => write!(formatter, "the session ended before it served ({status}):\n{log}"),
            Self::Timeout { what, log } => write!(
                formatter,
                "the session did not reach {what} within {} s:\n{log}",
                START_PATIENCE.as_secs()
            ),
        }
    }
}

impl std::error::Error for LaunchError {}

/// The last [`LOG_LINES`] lines a session (and the commands launched in it) wrote, shared with the threads that read
/// them. Clones share one log.
#[derive(Clone, Debug, Default)]
pub struct SessionLog {
    inner: Arc<Mutex<LogLines>>,
}

#[derive(Debug, Default)]
struct LogLines {
    lines: VecDeque<String>,
    /// Every line ever pushed, so a reader can tell that new lines arrived.
    total: u64,
}

impl SessionLog {
    /// Adds a line, dropping the oldest past [`LOG_LINES`].
    pub fn push(&self, line: String) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if inner.lines.len() == LOG_LINES {
            inner.lines.pop_front();
        }
        inner.lines.push_back(line);
        inner.total = inner.total.saturating_add(1);
    }

    /// The lines kept, oldest first.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.lines.iter().cloned().collect()
    }

    /// How many lines were ever pushed.
    #[must_use]
    pub fn total(&self) -> u64 {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).total
    }

    /// The lines pushed after the first `seen` (a [`Self::total`] read earlier) that are still kept, oldest first, and
    /// the total now: a reader that keeps its own copy takes only what is new.
    #[must_use]
    pub fn since(&self, seen: u64) -> (Vec<String>, u64) {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let new = usize::try_from(inner.total.saturating_sub(seen)).unwrap_or(usize::MAX);
        let skip = inner.lines.len().saturating_sub(new);
        (inner.lines.iter().skip(skip).cloned().collect(), inner.total)
    }

    /// The kept lines as one text, for an error.
    #[must_use]
    pub fn tail(&self, count: usize) -> String {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let skip = inner.lines.len().saturating_sub(count);
        inner.lines.iter().skip(skip).cloned().collect::<Vec<_>>().join("\n")
    }

    /// Reads `stream` line by line into the log on a thread of its own, each line after `prefix`.
    pub fn follow(&self, stream: impl Read + Send + 'static, prefix: &'static str) {
        let log = self.clone();
        let spawned = std::thread::Builder::new()
            .name("devkit-log".to_owned())
            .spawn(move || {
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    log.push(format!("{prefix}{line}"));
                }
            });
        if let Err(error) = spawned {
            self.push(format!("[devkit] the log reader could not start: {error}"));
        }
    }
}

/// What the devkit owns of a session it started.
#[derive(Debug)]
struct OwnedSession {
    child: Child,
    bus: Child,
    directory: PathBuf,
}

impl OwnedSession {
    /// Ends the session (TERM, then KILL after [`STOP_PATIENCE`]: the guardian stops its children in order on TERM),
    /// then its bus, and removes its directory.
    fn stop(self) {
        stop_child(self.child, STOP_PATIENCE);
        stop_child(self.bus, Duration::ZERO);
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

/// A session the devkit started.
#[derive(Debug)]
pub struct NestedSession {
    ipc: PathBuf,
    wayland: PathBuf,
    config: PathBuf,
    bus_address: String,
    log: SessionLog,
    /// The session's number in [`LIVE`], which holds what it owns, and its runtime directory; `None` once stopped.
    owned: Option<(usize, PathBuf)>,
    /// The devkit's end of the session's link: its outputs' frames, and the input sent back.
    display: DisplayLink,
}

impl NestedSession {
    /// Starts a session as [`LaunchOptions`] says and waits until it serves its IPC and Wayland sockets.
    ///
    /// # Errors
    ///
    /// [`LaunchError`] when the directory, the bus or the launcher fails, or the session ends or does not serve in time.
    pub fn start(options: &LaunchOptions) -> Result<Self, LaunchError> {
        let host_runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|dir| !dir.is_empty())
            .map_or_else(std::env::temp_dir, PathBuf::from);
        let number = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
        let directory = host_runtime.join(format!("gnoblin-devkit-{}-{number}", std::process::id()));
        if directory.exists() {
            let _ = std::fs::remove_dir_all(&directory);
        }
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .map_err(|error| LaunchError::Directory {
                path: directory.clone(),
                error,
            })?;
        let pipewire = options.pipewire.clone().unwrap_or_else(|| host_pipewire(&host_runtime));
        let environment = SessionEnvironment {
            directory: &directory,
            pipewire: &pipewire,
            extra: &options.env,
        };
        let (bus, bus_address) = match start_bus(&environment) {
            Ok(bus) => bus,
            Err(reason) => {
                let _ = std::fs::remove_dir_all(&directory);
                return Err(LaunchError::Bus(reason));
            }
        };
        let (ours, theirs) = match devkit_link::pair() {
            Ok(pair) => pair,
            Err(error) => {
                stop_child(bus, Duration::ZERO);
                let _ = std::fs::remove_dir_all(&directory);
                return Err(LaunchError::Link(error));
            }
        };
        let ipc = directory.join(IPC_SOCKET_NAME);
        let wayland = directory.join(WAYLAND_SOCKET_NAME);
        let session_config = match options.renderer {
            None => options.config.clone(),
            Some(chosen) => {
                let wrapper = directory.join(RENDERER_CONFIG_NAME);
                let config = std::path::absolute(&options.config).unwrap_or_else(|_| options.config.clone());
                if let Err(error) = std::fs::write(&wrapper, renderer::override_text(&config, chosen)) {
                    stop_child(bus, Duration::ZERO);
                    let _ = std::fs::remove_dir_all(&directory);
                    return Err(LaunchError::Directory { path: wrapper, error });
                }
                wrapper
            }
        };
        let mut command = Command::new(&options.gnoblin);
        command
            .arg("--config")
            .arg(&session_config)
            .env("GNOBLIN_IPC_SOCKET", &ipc)
            .env("GNOBLIN_BACKEND", "headless")
            .env("GNOBLIN_LOG_FORMAT", "plain")
            .env("DBUS_SESSION_BUS_ADDRESS", &bus_address)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        environment.apply(&mut command);
        // The session's end of the link is inheritable for this spawn alone, as the guardian hands descriptors on; the
        // devkit's copy closes once the session has it.
        let inheritable = rustix::io::fcntl_setfd(&theirs, rustix::io::FdFlags::empty());
        if inheritable.is_ok() {
            command.env(devkit_link::LINK_VARIABLE, theirs.as_raw_fd().to_string());
        }
        let spawned = command.spawn();
        drop(theirs);
        let display = match DisplayLink::new(ours) {
            Ok(display) => display,
            Err(error) => {
                if let Ok(child) = spawned {
                    stop_child(child, Duration::ZERO);
                }
                stop_child(bus, Duration::ZERO);
                let _ = std::fs::remove_dir_all(&directory);
                return Err(LaunchError::Link(error));
            }
        };
        if let Err(error) = inheritable {
            crate::log::warn!("the session was started without the devkit link: {error}");
        }
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                stop_child(bus, Duration::ZERO);
                let _ = std::fs::remove_dir_all(&directory);
                return Err(LaunchError::Spawn {
                    program: options.gnoblin.clone(),
                    error,
                });
            }
        };
        let log = SessionLog::default();
        if let Some(stdout) = child.stdout.take() {
            log.follow(stdout, "");
        }
        if let Some(stderr) = child.stderr.take() {
            log.follow(stderr, "");
        }
        live().insert(
            number,
            OwnedSession {
                child,
                bus,
                directory: directory.clone(),
            },
        );
        let mut session = Self {
            ipc,
            wayland,
            config: options.config.clone(),
            bus_address,
            log,
            owned: Some((number, directory)),
            display,
        };
        session.wait_serving()?;
        Ok(session)
    }

    /// The devkit's end of the session's link: each output's frames come from it and the window's input goes to it.
    #[must_use]
    pub fn display(&self) -> DisplayHandle {
        self.display.handle()
    }

    /// The session's IPC socket.
    #[must_use]
    pub fn ipc(&self) -> &Path {
        &self.ipc
    }

    /// The session's Wayland socket.
    #[must_use]
    pub fn wayland(&self) -> &Path {
        &self.wayland
    }

    /// The `config.kdl` the session reads.
    #[must_use]
    pub fn config(&self) -> &Path {
        &self.config
    }

    /// What the session and the commands launched in it wrote.
    #[must_use]
    pub fn log(&self) -> &SessionLog {
        &self.log
    }

    /// The runtime directory of the session, which holds its sockets; `None` once it is stopped.
    #[must_use]
    pub fn runtime_dir(&self) -> Option<&Path> {
        self.owned.as_ref().map(|(_, directory)| directory.as_path())
    }

    /// How the session ended, once it has; `None` while it runs and once it is stopped.
    pub fn exited(&mut self) -> Option<ExitStatus> {
        let (number, _) = self.owned.as_ref()?;
        live()
            .get_mut(number)
            .and_then(|owned| owned.child.try_wait().ok().flatten())
    }

    /// The environment a program run in the session gets: its Wayland socket, its bus, its IPC socket and, once the
    /// session's X server is up, its `DISPLAY` ([`Self::x11_display`]). The desktop's own `DISPLAY` is never passed on,
    /// so an X11 program reaches the session's X server or none, not the desktop the devkit runs on.
    #[must_use]
    pub fn client_env(&self) -> Vec<(OsString, OsString)> {
        let mut env = vec![
            (OsString::from("WAYLAND_DISPLAY"), self.wayland.clone().into_os_string()),
            (OsString::from("GNOBLIN_IPC_SOCKET"), self.ipc.clone().into_os_string()),
            (OsString::from("XDG_SESSION_TYPE"), OsString::from("wayland")),
            (
                OsString::from("DBUS_SESSION_BUS_ADDRESS"),
                OsString::from(&self.bus_address),
            ),
        ];
        if let Some(display) = self.x11_display() {
            env.push((OsString::from("DISPLAY"), display));
        }
        env
    }

    /// The display of the session's X server (`:N`), while one runs: the display argument of the `Xwayland` process
    /// among the session's descendants. The compositor publishes the same value to the programs it starts; the devkit
    /// is not one of them.
    #[must_use]
    pub fn x11_display(&self) -> Option<OsString> {
        let (number, _) = self.owned.as_ref()?;
        let root = live().get(number)?.child.id();
        x11_display_under(Path::new("/proc"), root)
    }

    /// The process id of the session (its guardian, the root of its processes); `None` once it is stopped.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        let (number, _) = self.owned.as_ref()?;
        Some(live().get(number)?.child.id())
    }

    /// Runs `command_line` with `sh -c` in the session ([`Self::client_env`]); what it writes goes to the log, and its
    /// end is logged.
    ///
    /// # Errors
    ///
    /// The error of starting the shell.
    pub fn launch(&self, command_line: &str) -> std::io::Result<u32> {
        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg(command_line)
            .env_remove("DISPLAY")
            .envs(self.client_env())
            .env_remove("WAYLAND_SOCKET")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let pid = child.id();
        if let Some(stdout) = child.stdout.take() {
            self.log.follow(stdout, "[launch] ");
        }
        if let Some(stderr) = child.stderr.take() {
            self.log.follow(stderr, "[launch] ");
        }
        self.log.push(format!("[devkit] launched `{command_line}` (pid {pid})"));
        let log = self.log.clone();
        let line = command_line.to_owned();
        let reaper = std::thread::Builder::new()
            .name("devkit-launch".to_owned())
            .spawn(move || match child.wait() {
                Ok(status) => log.push(format!("[devkit] `{line}` ended ({status})")),
                Err(error) => log.push(format!("[devkit] `{line}` could not be waited for: {error}")),
            });
        if let Err(error) = reaper {
            self.log
                .push(format!("[devkit] the launch reaper could not start: {error}"));
        }
        Ok(pid)
    }

    /// Ends the session: TERM, then KILL after [`STOP_PATIENCE`]; then its bus, and its directory. Nothing happens for a
    /// session a signal already stopped ([`stop_all`]).
    pub fn stop(&mut self) {
        if let Some((number, _)) = self.owned.take() {
            let owned = live().remove(&number);
            if let Some(owned) = owned {
                owned.stop();
            }
        }
    }

    /// Waits until the IPC socket accepts a connection and the Wayland socket is there.
    fn wait_serving(&mut self) -> Result<(), LaunchError> {
        let deadline = Instant::now() + START_PATIENCE;
        let mut what = "its IPC socket";
        loop {
            let serving = UnixStream::connect(&self.ipc).is_ok();
            if serving {
                what = "its Wayland socket";
                if self.wayland.exists() {
                    return Ok(());
                }
            }
            if let Some(status) = self.exited() {
                let log = self.log.tail(40);
                self.stop();
                return Err(LaunchError::Exited { status, log });
            }
            if Instant::now() >= deadline {
                let log = self.log.tail(40);
                self.stop();
                return Err(LaunchError::Timeout {
                    what: what.to_owned(),
                    log,
                });
            }
            std::thread::sleep(POLL);
        }
    }
}

impl Drop for NestedSession {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Stops every session this process started and has not stopped yet, as [`NestedSession::stop`] does, and answers how
/// many there were. A [`NestedSession`] whose session this stopped finds nothing to stop later.
pub fn stop_all() -> usize {
    let sessions: Vec<OwnedSession> = std::mem::take(&mut *live()).into_values().collect();
    let count = sessions.len();
    for owned in sessions {
        owned.stop();
    }
    count
}

/// Makes TERM, INT and HUP stop every session this process started ([`stop_all`]) and then end the process with
/// `128 +` the signal's number, as the signal would have ended it. Without this the signal ends the devkit at once:
/// nothing stops its session, whose guardian, compositor and services keep running, and its runtime directory stays.
///
/// # Errors
///
/// Why the signals cannot be watched.
pub fn stop_sessions_on_signals() -> std::io::Result<()> {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let mut signals = signal_hook::iterator::Signals::new([SIGTERM, SIGINT, SIGHUP])?;
    std::thread::Builder::new()
        .name("devkit-signals".to_owned())
        .spawn(move || {
            if let Some(signal) = signals.forever().next() {
                crate::log::info!("signal {signal}: stopping the session");
                stop_all();
                std::process::exit(128 + signal);
            }
        })?;
    Ok(())
}

/// A session started with a renderer choice ([`start_with`]).
#[derive(Debug)]
pub struct Started {
    /// The session.
    pub session: NestedSession,
    /// The renderer it draws with; `None` when the devkit left it to a configuration it could not read.
    pub renderer: Option<Renderer>,
    /// What the choice came to, a line each: why each renderer `auto` tried first did not start, or where the
    /// renderer came from.
    pub notes: Vec<String>,
}

/// Starts a session as `options` says (its `renderer` is set from `choice`) drawing with what `choice` asks:
///
/// - [`RendererChoice::Config`]: `options.config` decides ([`renderer::configured`]);
/// - [`RendererChoice::Fixed`]: that renderer, or the session's refusal;
/// - [`RendererChoice::Auto`]: each of [`renderer::auto_order`] in turn, for a machine with a render node or not, until
///   one starts; each one that did not is noted with why.
///
/// # Errors
///
/// Why the session did not start, with every renderer tried.
pub fn start_with(options: &LaunchOptions, choice: RendererChoice) -> Result<Started, String> {
    let attempt = |renderer: Option<Renderer>| {
        let options = LaunchOptions {
            renderer,
            ..options.clone()
        };
        NestedSession::start(&options)
    };
    match choice {
        RendererChoice::Config => {
            let session = attempt(None).map_err(|error| error.to_string())?;
            let (renderer, note) = match renderer::configured(&options.config) {
                Ok(renderer) => (
                    Some(renderer),
                    format!("renderer {}: as {} says", renderer.label(), options.config.display()),
                ),
                Err(error) => (
                    None,
                    format!("renderer unknown: {} cannot be read: {error}", options.config.display()),
                ),
            };
            Ok(Started {
                session,
                renderer,
                notes: vec![note],
            })
        }
        RendererChoice::Fixed(renderer) => {
            let session = attempt(Some(renderer))
                .map_err(|error| format!("the session did not start with {}: {error}", renderer.label()))?;
            Ok(Started {
                session,
                renderer: Some(renderer),
                notes: vec![format!("renderer {}: asked for", renderer.label())],
            })
        }
        RendererChoice::Auto => {
            let node = renderer::render_node();
            let mut notes = Vec::new();
            if node.is_none() {
                notes.push("renderer auto: no render node in /dev/dri, so no GPU renderer is tried".to_owned());
            }
            for renderer in renderer::auto_order(node.as_deref()) {
                match attempt(Some(renderer)) {
                    Ok(session) => {
                        notes.push(format!("renderer {}: automatic", renderer.label()));
                        return Ok(Started {
                            session,
                            renderer: Some(renderer),
                            notes,
                        });
                    }
                    Err(error) => notes.push(format!("renderer {} did not start: {error}", renderer.label())),
                }
            }
            Err(format!("no renderer started the session:\n{}", notes.join("\n")))
        }
    }
}

/// The environment of a session's processes that is not the desktop's: its runtime, state and cache directories, its
/// PipeWire daemon, the variables that name the desktop's displays removed, and [`LaunchOptions::env`] on top.
///
/// The session and its bus both get it ([`Self::apply`]), so what the bus starts on demand sees the session's
/// `XDG_RUNTIME_DIR` and no display of the desktop's: the session publishes a `WAYLAND_DISPLAY` that is a file name in
/// its runtime directory.
struct SessionEnvironment<'a> {
    /// The session's runtime directory.
    directory: &'a Path,
    /// The PipeWire daemon's socket.
    pipewire: &'a Path,
    /// [`LaunchOptions::env`], applied last.
    extra: &'a [(OsString, OsString)],
}

impl SessionEnvironment<'_> {
    fn apply(&self, command: &mut Command) {
        command
            .env("XDG_RUNTIME_DIR", self.directory)
            .env("XDG_STATE_HOME", self.directory.join("state"))
            .env("XDG_CACHE_HOME", self.directory.join("cache"))
            .env("PIPEWIRE_REMOTE", self.pipewire)
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("WAYLAND_SOCKET")
            .env_remove("DISPLAY")
            .env_remove(CONFIG_VARIABLE)
            .envs(self.extra.iter().map(|(key, value)| (key, value)));
    }
}

/// Starts a private `dbus-daemon` in the session's environment and answers it with its address.
fn start_bus(environment: &SessionEnvironment<'_>) -> Result<(Child, String), String> {
    let mut command = Command::new("dbus-daemon");
    command
        .args(["--session", "--nofork", "--print-address"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    environment.apply(&mut command);
    let mut bus = command.spawn().map_err(|error| {
        format!("dbus-daemon could not be run ({error}); the session's services need a bus of their own")
    })?;
    let Some(stdout) = bus.stdout.take() else {
        stop_child(bus, Duration::ZERO);
        return Err("dbus-daemon's output could not be read".to_owned());
    };
    let address = BufReader::new(stdout)
        .lines()
        .map_while(Result::ok)
        .find(|line| line.starts_with("unix:"));
    match address {
        Some(address) => Ok((bus, address)),
        None => {
            stop_child(bus, Duration::ZERO);
            Err("dbus-daemon printed no bus address".to_owned())
        }
    }
}

/// The desktop's PipeWire socket: `PIPEWIRE_REMOTE` when it names a path, else `pipewire-0` in the runtime directory.
fn host_pipewire(host_runtime: &Path) -> PathBuf {
    match std::env::var_os("PIPEWIRE_REMOTE").map(PathBuf::from) {
        Some(remote) if remote.is_absolute() => remote,
        Some(remote) if !remote.as_os_str().is_empty() => host_runtime.join(remote),
        _ => host_runtime.join("pipewire-0"),
    }
}

/// Ends `child`: TERM, then KILL when it is still there after `patience`.
fn stop_child(mut child: Child, patience: Duration) {
    if let Ok(Some(_)) = child.try_wait() {
        return;
    }
    if let Some(pid) = i32::try_from(child.id()).ok().and_then(rustix::process::Pid::from_raw) {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
    }
    let deadline = Instant::now() + patience;
    while Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(POLL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// The processes descended from `root`, read from `proc` (`/proc`, or a tree shaped like it in a test), each process's
/// parent from its `stat`: `root`'s children first, then theirs. `root` itself is not one.
#[must_use]
pub fn descendants(proc: &Path, root: u32) -> Vec<u32> {
    let mut parents = Vec::new();
    let Ok(entries) = std::fs::read_dir(proc) else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok()) else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        // `pid (comm) state ppid …`: the name may hold spaces and parentheses, so the fields after it are read from
        // the last `)`.
        let ppid = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().nth(1))
            .and_then(|ppid| ppid.parse::<u32>().ok());
        if let Some(ppid) = ppid {
            parents.push((pid, ppid));
        }
    }
    let mut under = vec![root];
    let mut index = 0;
    while let Some(&parent) = under.get(index) {
        index += 1;
        under.extend(parents.iter().filter(|(_, ppid)| *ppid == parent).map(|(pid, _)| *pid));
    }
    under.remove(0);
    under
}

/// The display argument (`:N`) of an `Xwayland` process descended from `root` ([`descendants`]): its name from `comm`,
/// its arguments from `cmdline`.
fn x11_display_under(proc: &Path, root: u32) -> Option<OsString> {
    descendants(proc, root).iter().find_map(|pid| {
        let directory = proc.join(pid.to_string());
        let name = std::fs::read_to_string(directory.join("comm")).ok()?;
        if name.trim_end() != "Xwayland" {
            return None;
        }
        let arguments = std::fs::read(directory.join("cmdline")).ok()?;
        arguments
            .split(|byte| *byte == 0)
            .skip(1)
            .find(|argument| argument.len() > 1 && argument[0] == b':' && argument[1..].iter().all(u8::is_ascii_digit))
            .map(|argument| OsString::from(String::from_utf8_lossy(argument).into_owned()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes a fake `/proc` entry.
    fn process(proc: &Path, pid: u32, name: &str, ppid: u32, arguments: &[&str]) {
        let directory = proc.join(pid.to_string());
        std::fs::create_dir_all(&directory).expect("a process directory");
        std::fs::write(directory.join("stat"), format!("{pid} ({name}) S {ppid} 0 0")).expect("stat");
        std::fs::write(directory.join("comm"), format!("{name}\n")).expect("comm");
        let mut cmdline = arguments.join("\0");
        cmdline.push('\0');
        std::fs::write(directory.join("cmdline"), cmdline).expect("cmdline");
    }

    #[test]
    fn the_session_display_is_its_own_xwayland_s_not_another_one() {
        let proc = tempfile::tempdir().expect("a temporary directory");
        let proc = proc.path();
        process(proc, 10, "gnoblin", 1, &["gnoblin"]);
        process(
            proc,
            11,
            "gnoblin (compositor)",
            10,
            &["gnoblin", "--role", "compositor"],
        );
        process(
            proc,
            12,
            "Xwayland",
            11,
            &["Xwayland", ":7", "-rootless", "-listenfd", "5"],
        );
        // Another desktop's X server, not under the session.
        process(proc, 20, "Xwayland", 1, &["Xwayland", ":0", "-rootless"]);
        assert_eq!(x11_display_under(proc, 10), Some(OsString::from(":7")));
        assert_eq!(x11_display_under(proc, 20), None, "a process is not its own descendant");
        assert_eq!(x11_display_under(proc, 99), None, "no session, no display");
    }

    #[test]
    fn the_log_keeps_the_newest_lines_and_counts_every_one() {
        let log = SessionLog::default();
        for line in 0..(LOG_LINES + 3) {
            log.push(line.to_string());
        }
        let lines = log.lines();
        assert_eq!(lines.len(), LOG_LINES);
        assert_eq!(lines.first().map(String::as_str), Some("3"));
        assert_eq!(log.total(), (LOG_LINES + 3) as u64);
        assert_eq!(log.tail(2), format!("{}\n{}", LOG_LINES + 1, LOG_LINES + 2));
        let total = (LOG_LINES + 3) as u64;
        assert_eq!(
            log.since(total - 2),
            (vec![(LOG_LINES + 1).to_string(), (LOG_LINES + 2).to_string()], total)
        );
        assert_eq!(log.since(0).0.len(), LOG_LINES, "lines no longer kept are not answered");
        assert_eq!(log.since(total), (Vec::new(), total));
    }

    #[test]
    fn the_pipewire_socket_is_the_remote_or_the_runtime_default() {
        let runtime = Path::new("/run/user/7");
        // The environment of the test process is not changed; only the fallback is checked here.
        if std::env::var_os("PIPEWIRE_REMOTE").is_none() {
            assert_eq!(host_pipewire(runtime), runtime.join("pipewire-0"));
        }
    }
}
