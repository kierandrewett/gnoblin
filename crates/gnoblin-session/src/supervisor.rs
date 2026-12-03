//! The guardian role: the performer of the policy's effects.
//!
//! [`crate::Guardian`] is the session's whole policy as a pure state machine — a plan of
//! children, [`Event`]s in, [`Effect`]s out — and it owns no process, socket, timer or file.
//! This module is the other half, and it is the only place in the crate that touches the
//! operating system: it spawns the children, signals and kills their process groups, reads
//! their reports, writes the recovery state and turns the session manager's own signals into
//! events.
//!
//! # What a child gets
//!
//! `gnoblin --role <role>` (the compositor with the shell's flags and path, or the isolated shell with them), in a process group of its own so a stop
//! reaches its helpers, with the environment [`Effect::Spawn`] names. Descriptors beyond the
//! standard three, when the child has a use for them:
//!
//! - its end of a privileged IPC stream ([`gnoblin_proto::privilege`]), which the compositor
//!   grants it a capability on. Each spawn makes a stream of its own, so a restarted child
//!   never inherits what its predecessor left unread;
//! - the report descriptor it writes readiness and configuration revisions on
//!   ([`gnoblin_proto::report`]), for every child but an autostart program. That is an
//!   ordinary application: it gets its standard streams and nothing else, and of the display
//!   variables only the ones the compositor published, never the ones the session was started with;
//! - for the XR extension alone, its Wayland connection as `WAYLAND_SOCKET`, one end of a socket
//!   pair made for the spawn. The compositor gets the other end over the same control socket, tagged
//!   [`privilege::VIEW_ROLE`], and serves it with the `view` role, so the extension's registry is the
//!   capture globals and nothing else;
//! - for the compositor alone, the child end of the control socket the guardian hands each
//!   privileged stream over. It is made fresh for every compositor spawn, so a restarted
//!   compositor never reads a handover meant for its predecessor.
//!
//! Each is an ordinary descriptor whose number travels in the environment. `FD_CLOEXEC` is
//! cleared for one descriptor and one `spawn` at a time and restored immediately after,
//! which is what keeps the shell's connection out of the services role: nothing else in
//! this process ever has an inheritable descriptor, and the parent's copy of each end is
//! closed once the child has it.
//!
//! # Why the loop ticks
//!
//! The policy is caller-driven: nothing restarts, expires or escalates without an
//! [`EventKind::Tick`]. The loop therefore waits for an event with the tick as its timeout,
//! which is also what makes an idle session cost one wake-up per tick and nothing else.
//!
//! # Failure modes first
//!
//! 1. **A child that crashes immediately is restarted forever.** The policy's ladder and
//!    circuit breaker bound it, the guardian reports the session degraded, and the loop keeps
//!    running: `crates/gnoblin-bin/tests/guardian.rs::a_crash_looping_shell_is_cut_off_and_reported`.
//! 2. **A compositor crash leaves orphans.** Its exit begins the stop sequence, which signals
//!    and then kills every other child: `crates/gnoblin-bin/tests/guardian.rs::a_compositor_crash_ends_the_guardian_and_stops_every_child`.
//! 3. **A descriptor leaks into an unrelated child.** Only the descriptor a child is given is
//!    inheritable for that spawn, and the parent closes its copy afterwards, so the services
//!    role never holds the shell's connection:
//!    `crates/gnoblin-bin/tests/guardian.rs::a_privileged_descriptor_reaches_only_its_own_role`.
//! 4. **The guardian's own `SIGTERM` is never noticed.** It becomes an event and the stop
//!    sequence runs in reverse start order:
//!    `crates/gnoblin-bin/tests/guardian.rs::a_termination_signal_stops_the_session_in_reverse_order`.
//! 5. **A child that cannot be started stalls the session.** The spawn error is reported to
//!    the policy as `Exited(70)`, so its own restart policy decides instead of the session
//!    waiting for a readiness report that will never come. No test covers this path yet.

use std::collections::BTreeMap;
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use crate::raw;

use gnoblin_proto::{privilege, report};
use rustix::io::FdFlags;
use rustix::process::{Pid, Signal as ProcessSignal};

use crate::activation::{ActivationExport, Ownership};
use crate::effect::{Effect, Level};
use crate::environment::{EnvTarget, Environment, InheritedEnvironment};
use crate::event::{AutostartEntry, Event, EventKind, ExitStatus, ShutdownReason};
use crate::guardian::{Guardian, Rules};
use crate::ids::ChildId;
use crate::plan::{Backoff, ChildKind, ChildSpec, Plan, Restart};
use crate::recovery::{ConfigStatus, Recovery};
use crate::state::{SessionState, StopReason};
use crate::time::{Tick, secs};

use crate::log;

/// A test-only hook: shrinks every deadline so a real-process test can cross one.
///
/// The guardian's shipped numbers are the C supervisor's — a 250 ms first restart, a 4 s
/// ladder and a 2 s stop grace — because that is what a person's desktop needs. A test that
/// had to wait twenty seconds to see the circuit breaker trip would be a test nobody runs, so
/// setting this variable makes the tick, the stop grace and the restart ladders small. It is
/// read once, in [`SupervisorConfig::from_environment`], and nothing else in the workspace looks at it.
pub const TEST_FAST_VARIABLE: &str = "GNOBLIN_TEST_FAST";

/// Set to `1` to log the raw output of the services role, see [`SupervisorConfig::raw_services`].
pub const RAW_SERVICES_VARIABLE: &str = "GNOBLIN_LOG_RAW_SERVICES";

/// The portal backend binary the guardian starts as its `portal` child.
const PORTAL_PROGRAM: &str = "xdg-desktop-portal-gnoblin";

/// Set to `1` in the guardian's environment to start the XR extension. Without it the guardian
/// plans no `xr` child, whether or not the binary is installed: a headset session is the user's
/// choice, not something a package makes for them.
pub const XR_VARIABLE: &str = "GNOBLIN_XR";

/// Names the extension binary to start instead of looking for an installed one. For a build tree
/// that was never installed. It has no effect unless [`XR_VARIABLE`] is `1`.
pub const XR_PROGRAM_VARIABLE: &str = "GNOBLIN_XR_PROGRAM";

/// The XR extension binary the guardian starts as its `xr` child.
const XR_PROGRAM: &str = "gnoblin-xr";

/// The variable a Wayland client reads for an already connected socket. The XR extension is
/// handed its `view` connection this way and has no other way to reach the compositor's display.
const WAYLAND_SOCKET: &str = "WAYLAND_SOCKET";

/// The shell the session runs: what the launcher's discovery resolved before anything started, and how.
///
/// The guardian resolves the shell once and passes it down, so a session never starts
/// a compositor it cannot give a shell to, and the compositor (or, isolated, the shell's own process) does not discover
/// again: it loads exactly this file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellPlan {
    /// The module file to load, absolute.
    pub path: PathBuf,
    /// The language discovery named for it (`native`, `python`, `js`, `ts` or another), so a launcher file's `language =` is
    /// honoured; `None` lets the loader detect it.
    pub language: Option<String>,
    /// Reload the shell when its files change (`--watch`).
    pub watch: bool,
    /// Run the shell in a process of its own instead of the compositor's (`--isolate`).
    pub isolate: bool,
}

impl ShellPlan {
    /// A shell to run in the compositor's process, detected by the loader and not watched.
    #[must_use]
    pub fn in_process(path: PathBuf) -> Self {
        Self {
            path,
            language: None,
            watch: false,
            isolate: false,
        }
    }

    /// The words that follow `--role compositor` or `--role shell`: the flags of this plan and then the path.
    fn arguments(&self) -> Vec<std::ffi::OsString> {
        let mut words: Vec<std::ffi::OsString> = Vec::new();
        if self.watch {
            words.push("--watch".into());
        }
        if let Some(language) = &self.language {
            words.push("--language".into());
            words.push(language.into());
        }
        words.push(self.path.clone().into());
        words
    }
}

/// How the guardian role runs.
pub struct SupervisorConfig {
    /// The executable to start the children from, which is this binary.
    pub program: PathBuf,
    /// The portal backend binary, when one is installed. Without it the plan has no portal child.
    pub portal_program: Option<PathBuf>,
    /// The XR extension binary, when the user opted in with [`XR_VARIABLE`] and it was found.
    /// Without it the plan has no `xr` child.
    pub xr_program: Option<PathBuf>,
    /// The shell the session runs. In process, the compositor child is started with it and the plan has no shell child;
    /// isolated, the compositor is started alone and the plan's `shell` child is started with it.
    pub shell: ShellPlan,
    /// The children to supervise.
    pub plan: Plan,
    /// How the guardian behaves: the stop grace, the safe-mode threshold, the environment.
    pub rules: Rules,
    /// The recovery state the last session left.
    pub recovery: Recovery,
    /// The file the recovery state is written to.
    pub recovery_path: PathBuf,
    /// How often the loop tells the policy that time passed.
    pub tick: Duration,
    /// Whether the raw output of the services role is logged. Raw lines are scrubbed with
    /// heuristics that cannot recognise every secret; do not enable raw capture for a process
    /// that may print secrets.
    pub raw_services: bool,
}

impl SupervisorConfig {
    /// The configuration the process finds: the standard plan, the C supervisor's numbers and
    /// the recovery state under `$XDG_STATE_HOME/gnoblin`.
    ///
    /// An in-process `shell` is loaded by the compositor and the plan has no shell child; an isolated one is the plan's `shell`
    /// child.
    ///
    /// # Errors
    ///
    /// [`SupervisorError::Plan`] when the standard plan is not a valid plan, which would mean the crate
    /// and its own defaults disagree.
    pub fn from_environment(program: PathBuf, shell: ShellPlan) -> Result<SupervisorConfig, SupervisorError> {
        let prefix = install_prefix(&program, std::env::var("GNOBLIN_PREFIX").ok());
        let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
        let library_path = std::env::var("LD_LIBRARY_PATH").unwrap_or_default();
        let data_dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".to_owned());
        let inherited = InheritedEnvironment {
            prefix: &prefix,
            path: &path,
            library_path: &library_path,
            data_dirs: &data_dirs,
        };
        let portal_program = find_program(search_dirs(&program), PORTAL_PROGRAM);
        if portal_program.is_none() {
            log(
                Level::Warning,
                "[guardian] xdg-desktop-portal-gnoblin is not installed; the session starts without its portal",
            );
        }
        let xr_program = match choose_xr(
            std::env::var(XR_VARIABLE).ok().as_deref(),
            std::env::var_os(XR_PROGRAM_VARIABLE).map(PathBuf::from),
            search_dirs(&program),
        ) {
            XrChoice::Off => None,
            XrChoice::Missing => {
                log(
                    Level::Warning,
                    &format!(
                        "[guardian] {XR_VARIABLE}=1 but {XR_PROGRAM} is not installed; the session starts without the XR extension"
                    ),
                );
                None
            }
            XrChoice::Found(path) => Some(path),
        };
        let mut plan = Plan::standard(false, portal_program.is_some(), xr_program.is_some(), Vec::new())
            .map_err(SupervisorError::Plan)?;
        if !shell.isolate {
            plan = plan.without_shell();
        }
        let mut rules = Rules::standard(&inherited);
        let mut tick = Duration::from_millis(200);
        if std::env::var_os(TEST_FAST_VARIABLE).is_some() {
            plan = fast_plan(&plan)?;
            rules.stop_grace = Tick::new(200);
            tick = Duration::from_millis(10);
        }
        let raw_services = std::env::var(RAW_SERVICES_VARIABLE).is_ok_and(|value| value == "1");
        let recovery_path = state_home().join("gnoblin").join("recovery");
        Ok(SupervisorConfig {
            program,
            portal_program,
            xr_program,
            shell,
            plan,
            rules,
            recovery: read_recovery(&recovery_path),
            recovery_path,
            tick,
            raw_services,
        })
    }
}

/// Why the guardian role could not run.
#[derive(Debug)]
pub enum SupervisorError {
    /// The plan the role supervises is not a valid plan.
    Plan(crate::plan::PlanError),
    /// The session's own signals could not be observed.
    Signals(std::io::Error),
    /// A descriptor pair could not be created.
    Descriptors(std::io::Error),
}

impl std::fmt::Display for SupervisorError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SupervisorError::Plan(error) => write!(formatter, "the session plan is not usable: {error}"),
            SupervisorError::Signals(error) => write!(formatter, "the session's signals cannot be observed: {error}"),
            SupervisorError::Descriptors(error) => write!(formatter, "cannot create a descriptor pair: {error}"),
        }
    }
}

impl std::error::Error for SupervisorError {}

/// What the loop is waiting for.
enum LoopWake {
    /// Something the policy has to answer.
    Event(Event),
    /// The session manager asked the session to end.
    Signal,
}

/// One child the guardian has started.
struct RunningChild {
    /// The process group to signal: the child was started in a group of its own, so the
    /// group id is its pid and a helper it started goes with it.
    pid: i32,
}

/// The process supervisor.
struct Supervisor {
    config: SupervisorConfig,
    guardian: Guardian,
    /// The environment every child inherits before [`Effect::Spawn`] adds to it: this
    /// process's own, so `XDG_RUNTIME_DIR`, `HOME` and the bus address reach the session.
    base: Environment,
    /// The children that are alive, by plan slot.
    running: BTreeMap<ChildId, RunningChild>,
    /// The guardian's end of the control socket the compositor reads privileged streams from.
    ///
    /// It is made fresh for each compositor spawn, so a compositor that restarts gets a
    /// socket of its own, and it is kept for the session's life: every later privileged spawn
    /// hands its compositor-side stream over this one socket. `None` until the compositor has
    /// been spawned, and whenever its pair could not be made, in which case a privileged child
    /// starts without a connection rather than with one nothing serves.
    control: Option<OwnedFd>,
    /// The events the children and the signal handler produce.
    sender: Sender<LoopWake>,
    receiver: Receiver<LoopWake>,
    /// The clock every event is stamped with.
    start: Instant,
    /// Where the raw output of the children goes, read by the logger thread.
    raw: raw::RawSink,
    /// The bus's activation environment, sent only when the bus is this session's ([`crate::activation`]).
    activation: ActivationExport,
}

impl Supervisor {
    /// A supervisor over `config`, with this process's environment as the base every child inherits.
    fn new(config: SupervisorConfig, raw: raw::RawSink) -> Supervisor {
        let guardian = Guardian::with_recovery(config.plan.clone(), config.rules.clone(), config.recovery.clone());
        let (sender, receiver) = channel();
        Supervisor {
            raw,
            config,
            guardian,
            base: base_environment(),
            running: BTreeMap::new(),
            control: None,
            sender,
            receiver,
            start: Instant::now(),
            activation: ActivationExport::for_this_process(),
        }
    }

    /// The current tick, measured from the session's start.
    fn now(&self) -> Tick {
        Tick::new(u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX))
    }

    /// Perform one batch of effects, in order.
    fn perform(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Spawn {
                    child,
                    generation,
                    name,
                    environment,
                } => self.spawn(child, generation, &name, &environment),
                Effect::Signal { child, .. } => self.signal(child, ProcessSignal::TERM),
                Effect::Kill { child } => self.signal(child, ProcessSignal::KILL),
                Effect::Log { level, message } => log(level, &message),
                Effect::ExportEnv { target, environment } => match target {
                    EnvTarget::Session => apply(&mut self.base, &environment),
                    // The bus's activation environment, which a service the bus starts (xdg-desktop-portal)
                    // inherits. It is sent only to a bus that is this session's; the variables reach every child
                    // either way, because `EnvTarget::Session` is what a spawn applies.
                    EnvTarget::Activation => {
                        if let Err(error) = self.activation.export(&environment) {
                            log(
                                Level::Warning,
                                &format!("[guardian] the activation environment was not exported: {error}"),
                            );
                        }
                    }
                },
                Effect::SetRecovery(recovery) => write_recovery(&self.config.recovery_path, &recovery),
            }
        }
    }

    /// Start one child, with the descriptors its role needs.
    fn spawn(&mut self, child: ChildId, generation: u64, name: &str, environment: &Environment) {
        let Some(spec) = self.guardian.spec(child).cloned() else {
            log(
                Level::Warning,
                &format!(
                    "[guardian] asked to start child {} which the plan does not declare",
                    child.get()
                ),
            );
            return;
        };
        // The compositor is the only process that serves privileged streams, and it learns of
        // each one over a control socket. The socket is made fresh for every compositor spawn,
        // so a compositor that starts again never reads a handover queued for its predecessor.
        // The guardian keeps its own end, which is the one it sends handovers on; the
        // compositor's end is inherited by this spawn alone and closed straight after.
        let mut control_child = None;
        if spec.kind == ChildKind::Compositor {
            match socket_pair(rustix::net::SocketType::SEQPACKET) {
                Ok((guardian_end, compositor_end)) => {
                    // Assigning drops the previous end, which closes the guardian's copy of
                    // the old socket. SEQPACKET keeps each handover one whole message.
                    self.control = Some(guardian_end);
                    control_child = Some(compositor_end);
                }
                Err(error) => {
                    // Without a socket the compositor cannot be handed privileged streams, so
                    // privileged children start without a connection rather than with one that
                    // nothing serves. The compositor still starts for its unprivileged clients.
                    self.control = None;
                    log(
                        Level::Error,
                        &format!("[guardian] cannot create the privileged control socket: {error}"),
                    );
                }
            }
        }
        // The XR extension reaches the compositor's display on one connection the guardian
        // makes for it, so its role is the connection's and not something it can claim by
        // connecting to the session's socket. Its end travels as `WAYLAND_SOCKET`; the
        // compositor's end is handed over, tagged `view`, once the child exists.
        let mut view_child = None;
        let mut view_number = None;
        let mut view_handover = None;
        if spec.kind == ChildKind::Xr {
            match self.view_connection() {
                Ok((child_end, compositor_end, number)) => {
                    view_child = Some(child_end);
                    view_number = Some(number);
                    view_handover = Some((privilege::VIEW_ROLE.to_owned(), compositor_end));
                }
                Err(reason) => {
                    // The extension is optional and is useless without its connection, so it is
                    // not started at all; its restart policy decides how long to keep asking.
                    log(Level::Warning, &format!("[guardian] {name}: not started: {reason}"));
                    self.report(EventKind::Exited {
                        child,
                        generation,
                        status: ExitStatus::Exited(70),
                    });
                    return;
                }
            }
        }
        let (reader, writer) = match readiness_pipe() {
            Ok(pipe) => pipe,
            Err(error) => {
                log(
                    Level::Error,
                    &format!("[guardian] {name}: cannot create its report descriptor: {error}"),
                );
                self.report(EventKind::Exited {
                    child,
                    generation,
                    status: ExitStatus::Exited(70),
                });
                return;
            }
        };
        let mut command = self.command(&spec);
        command
            .env_clear()
            .envs(self.base.set.iter().map(|(key, value)| (key, value)))
            .envs(environment.set.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        if let Some(number) = view_number {
            command.env(WAYLAND_SOCKET, number.to_string());
        }
        if spec.kind == ChildKind::Autostart {
            // An autostart program is an ordinary application of the session. Its display is the session's: a display variable
            // the compositor has not published is removed rather than inherited from whatever started the session (a nested
            // session's `DISPLAY` names its host's X server). It reports nothing, so it gets no report descriptor, and the
            // variables that name a descriptor of the session go too; its standard streams are all it holds.
            for forwarded in &self.guardian.rules().environment.forwarded {
                if environment.get(forwarded).is_none() {
                    command.env_remove(forwarded);
                }
            }
            command.env_remove(WAYLAND_SOCKET);
        } else if let Ok(number) = inheritable(&writer) {
            // The report descriptor, which every role gets.
            command.env(report::READY_VARIABLE, number.to_string());
        }
        // The privileged connection, for the role that owns one. Each spawn makes a pair of its
        // own: the child gets one end and the compositor gets the other, over the control socket.
        // A child that dies takes its end with it, so the compositor sees the end of stream, and
        // a restarted child never inherits the unread bytes a previous one left in its pair.
        let mut privileged_child = None;
        let mut privileged_handover = view_handover;
        if let Some(role) = self.role_name(&spec).filter(|role| privileged_role(role)) {
            if self.control.is_none() {
                // Without a control socket the compositor cannot receive the stream, so a child
                // given one would hold a connection nothing serves. It starts without one instead.
                log(
                    Level::Warning,
                    &format!("[guardian] {name}: no compositor control socket yet, so no privileged connection"),
                );
            } else {
                let pair = socket_pair(rustix::net::SocketType::STREAM).and_then(|(child_end, compositor_end)| {
                    // The child's end is inheritable for this spawn only, and the number is what
                    // the child reads from its environment.
                    let number = inheritable(&child_end)?;
                    Ok((child_end, compositor_end, number))
                });
                match pair {
                    Ok((child_end, compositor_end, number)) => {
                        command.env(privilege::FD_VARIABLE, number.to_string());
                        privileged_child = Some(child_end);
                        privileged_handover = Some((role, compositor_end));
                    }
                    Err(error) => log(
                        Level::Error,
                        &format!("[guardian] {name}: cannot create its privileged connection: {error}"),
                    ),
                }
            }
        }
        // The compositor reads the control socket, so it is given the child's end of this
        // spawn's socket and nothing else. The number is inheritable for this spawn only, and
        // the guardian's copy is closed straight after the spawn: a copy the guardian kept would
        // take handovers that no compositor ever reads.
        if let Some(control) = &control_child
            && let Ok(number) = inheritable(control)
        {
            command.env(privilege::CONTROL_VARIABLE, number.to_string());
        }

        let started = command.spawn();

        // The window in which a descriptor is inheritable is this call and nothing else.
        // The parent's copies then go entirely: an end this process kept would never report
        // the child's departure to the process at the other end of the pair.
        restore(&writer);
        drop(writer);
        drop(privileged_child);
        drop(view_child);
        drop(control_child);

        let mut process = match started {
            Ok(process) => {
                // The compositor's end of the privileged pair goes over only now that the child
                // exists. A stream sent for a child that never started would sit in the
                // compositor, unserved, for as long as the compositor lives.
                if let Some((role, stream)) = privileged_handover
                    && let Err(error) = self.hand_over(&role, &stream)
                {
                    log(
                        Level::Error,
                        &format!("[guardian] {name}: cannot hand its privileged connection to the compositor: {error}"),
                    );
                }
                process
            }
            Err(reason) => {
                log(Level::Error, &format!("[guardian] cannot start {name}: {reason}"));
                // The policy asked for a start and cannot have one. Reporting the exit is
                // what lets its restart policy decide, instead of the session waiting for a
                // readiness report that will never come.
                self.report(EventKind::Exited {
                    child,
                    generation,
                    status: ExitStatus::Exited(70),
                });
                return;
            }
        };
        let pid = process.id();
        let raw_policy = self
            .role_name(&spec)
            .map_or(raw::RawPolicy::Off, |role| raw::policy(&role, self.config.raw_services));
        if let Some(stdout) = process.stdout.take() {
            raw::capture(name, raw::OutputStream::Stdout, raw_policy, stdout, self.raw.clone());
        }
        if let Some(stderr) = process.stderr.take() {
            raw::capture(name, raw::OutputStream::Stderr, raw_policy, stderr, self.raw.clone());
        }
        log(
            Level::Info,
            &format!("[guardian] started {name} (generation {generation}, pid {pid})"),
        );
        let events = self.sender.clone();
        let start = self.start;
        let spawned = std::thread::Builder::new()
            .name(format!("gnoblin-{name}"))
            .spawn(move || supervise_child(reader, process, child, generation, events, start));
        match spawned {
            Ok(_) => {
                self.running.insert(child, RunningChild { pid: pid as i32 });
            }
            Err(error) => log(
                Level::Error,
                &format!("[guardian] {name}: its report thread could not be started: {error}"),
            ),
        }
    }

    /// The command that starts one child.
    fn command(&self, spec: &ChildSpec) -> Command {
        match spec.kind {
            ChildKind::Autostart => match spec.command.split_first() {
                Some((program, args)) => {
                    let mut command = Command::new(program);
                    command.args(args);
                    command
                }
                // A plan-declared entry without a command runs by name, as it always has.
                None => Command::new(&spec.name),
            },
            ChildKind::Portal => {
                // The portal is planned only when its binary was found, so the binary is there to run.
                let program = self
                    .config
                    .portal_program
                    .as_ref()
                    .expect("the portal child is planned only when its binary was found");
                let mut command = Command::new(program);
                // The backend changes the permission store on the bus only when the bus is this session's: on the
                // host's bus the store is the host desktop's ([`crate::activation`]).
                if matches!(self.activation.ownership(), Ownership::Owned(_)) {
                    command.arg(crate::activation::PORTAL_BUS_OWNED_ARGUMENT);
                }
                command
            }
            ChildKind::Xr => {
                // The extension is planned only when its binary was found, so the binary is there to run.
                let program = self
                    .config
                    .xr_program
                    .as_ref()
                    .expect("the xr child is planned only when its binary was found");
                Command::new(program)
            }
            ChildKind::Compositor | ChildKind::Shell | ChildKind::Services | ChildKind::Front => {
                let mut command = Command::new(&self.config.program);
                let role = self.role_name(spec).unwrap_or_else(|| "guardian".to_owned());
                command.arg("--role").arg(role);
                // The shell is loaded by the compositor, in its process, unless it is isolated; then the shell's own process
                // is the one that is told which.
                let loads_shell = match spec.kind {
                    ChildKind::Compositor => !self.config.shell.isolate,
                    ChildKind::Shell => true,
                    _ => false,
                };
                if loads_shell {
                    command.args(self.config.shell.arguments());
                }
                command
            }
        }
    }

    /// The role word a planned child is started as.
    fn role_name(&self, spec: &ChildSpec) -> Option<String> {
        match spec.kind {
            ChildKind::Compositor => Some("compositor".to_owned()),
            ChildKind::Shell => Some("shell".to_owned()),
            ChildKind::Services => Some("services".to_owned()),
            ChildKind::Front => Some("front".to_owned()),
            ChildKind::Portal => Some("portal".to_owned()),
            ChildKind::Xr => Some("xr".to_owned()),
            ChildKind::Autostart => None,
        }
    }

    /// A connected pair of sockets for the XR extension's Wayland connection: its end, with the
    /// descriptor number it is inheritable as, and the end the compositor adopts.
    ///
    /// Without the control socket the compositor cannot receive its end, so the extension would hold
    /// a connection nothing serves; that is refused here instead.
    fn view_connection(&self) -> Result<(OwnedFd, OwnedFd, i32), String> {
        if self.control.is_none() {
            return Err("there is no compositor control socket to hand its connection over".to_owned());
        }
        let (child_end, compositor_end) = socket_pair(rustix::net::SocketType::STREAM)
            .map_err(|error| format!("cannot create its Wayland connection: {error}"))?;
        let number = inheritable(&child_end).map_err(|error| format!("cannot pass its Wayland connection: {error}"))?;
        Ok((child_end, compositor_end, number))
    }

    /// Hand one privileged stream to the compositor over the control socket.
    ///
    /// `SCM_RIGHTS` duplicates the stream into the compositor, so the caller may close its own
    /// copy straight after. An error is returned rather than the stream dropped silently, so
    /// the caller can say which child lost its connection.
    fn hand_over(&self, role: &str, stream: &OwnedFd) -> std::io::Result<()> {
        let Some(control) = &self.control else {
            return Err(std::io::Error::other("the compositor has no control socket"));
        };
        privilege::send_handover(control, role, stream)
    }

    /// Signal one child's process group.
    fn signal(&mut self, child: ChildId, signal: ProcessSignal) {
        let Some(running) = self.running.get(&child) else {
            return;
        };
        let Some(group) = Pid::from_raw(running.pid) else {
            return;
        };
        if let Err(error) = rustix::process::kill_process_group(group, signal) {
            log(
                Level::Debug,
                &format!("[guardian] cannot signal child {}: {error}", child.get()),
            );
        }
    }

    /// Send one event to the loop's queue.
    fn report(&self, kind: EventKind) {
        let _ = self.sender.send(LoopWake::Event(Event::new(self.now(), kind)));
    }
}

/// Whether a role is one the compositor grants a capability to.
///
/// The guardian only creates a pair for a role that will be granted something, because a
/// pair created for nothing is a descriptor a child cannot use. The table itself is the
/// compositor's (`gnoblin-compositor`); this is the guardian's side of the same contract.
fn privileged_role(role: &str) -> bool {
    matches!(role, "shell" | "services" | "portal")
}

/// The installation prefix the session runs from: `GNOBLIN_PREFIX` when it is set, otherwise the directory above the
/// `bin` directory the guardian's own binary sits in, otherwise `/usr`.
///
/// A display manager starts the guardian from the session file's `Exec=<prefix>/bin/gnoblin` and sets no variable, so
/// the binary's place is what says where the session's data is: an install under `/opt` or `~/.local/opt` has its
/// `share` (the portal configuration, the D-Bus service files, the shells) there and not under `/usr`. A binary that is
/// not in a `bin` directory (a build tree's `target/debug`) names no prefix, and `/usr` stands.
fn install_prefix(program: &Path, configured: Option<String>) -> String {
    if let Some(prefix) = configured.filter(|prefix| !prefix.is_empty()) {
        return prefix;
    }
    program
        .parent()
        .filter(|directory| directory.file_name().is_some_and(|name| name == "bin"))
        .and_then(Path::parent)
        // `/bin` itself is a link to `/usr/bin` on a merged system, and a prefix of `/` would make `/share` of it.
        .filter(|prefix| prefix.is_absolute() && prefix.parent().is_some())
        .and_then(Path::to_str)
        .map_or_else(|| "/usr".to_owned(), str::to_owned)
}

/// The directories an optional child's binary is looked for in: beside the guardian, in the
/// prefix's `libexec`, then on the path.
fn search_dirs(program: &Path) -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let beside = program
        .parent()
        .into_iter()
        .flat_map(|dir| [dir.to_path_buf(), dir.join("../libexec")]);
    beside.chain(std::env::split_paths(&path)).collect()
}

/// The first directory that holds a regular file named `name`.
fn find_program(dirs: impl IntoIterator<Item = PathBuf>, name: &str) -> Option<PathBuf> {
    dirs.into_iter()
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// What the user's choice and the installed files make of the XR extension.
#[derive(Debug, PartialEq, Eq)]
enum XrChoice {
    /// Not requested: no `xr` child, and nothing is looked for.
    Off,
    /// Requested, but no binary was found.
    Missing,
    /// Requested, and this binary starts.
    Found(PathBuf),
}

/// Decide whether the session plans an `xr` child.
///
/// `requested` is the value of [`XR_VARIABLE`]: only `1` opts in, so an unset variable, `0` and
/// a typo all leave the extension off. `explicit` is [`XR_PROGRAM_VARIABLE`], which names the
/// binary; without it the binary is looked for in `dirs`.
fn choose_xr(requested: Option<&str>, explicit: Option<PathBuf>, dirs: impl IntoIterator<Item = PathBuf>) -> XrChoice {
    if requested != Some("1") {
        return XrChoice::Off;
    }
    let found = match explicit {
        Some(path) => path.is_file().then_some(path),
        None => find_program(dirs, XR_PROGRAM),
    };
    found.map_or(XrChoice::Missing, XrChoice::Found)
}

/// A plan whose restart ladders are short, for the test-only hook.
fn fast_plan(plan: &Plan) -> Result<Plan, SupervisorError> {
    let fast = Backoff {
        initial: Tick::new(20),
        factor: 2,
        max: Tick::new(80),
        max_restarts: 3,
        stable_after: secs(1),
    };
    let children: Vec<ChildSpec> = plan
        .children()
        .iter()
        .map(|child| {
            let mut child = child.clone();
            child.restart = match child.restart {
                Restart::Backoff(_) => Restart::Backoff(fast),
                Restart::Optional(_) => Restart::Optional(fast),
                other => other,
            };
            child
        })
        .collect();
    Plan::new(children).map_err(SupervisorError::Plan)
}

/// Read the recovery state the last session wrote, or a fresh one.
///
/// A file this build cannot read is treated as no state: it is a hint about the last
/// session, and refusing to start over it would make a corrupt file a session that never
/// starts.
fn read_recovery(path: &Path) -> Recovery {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Recovery::default();
    };
    let mut recovery = Recovery::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key {
            "failed_starts" => recovery.failed_starts = value.parse().unwrap_or(0),
            "safe_mode" => recovery.safe_mode = value == "1",
            "last_good" => recovery.config.last_good = value.parse().ok(),
            "status" if value == "accepted" => recovery.config.status = ConfigStatus::Accepted,
            _ => {}
        }
    }
    recovery
}

/// Write the recovery state, replacing the file in one step.
fn write_recovery(path: &Path, recovery: &Recovery) {
    if let Some(parent) = path.parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        log(
            Level::Warning,
            &format!("[guardian] cannot create {}: {error}", parent.display()),
        );
        return;
    }
    let status = match &recovery.config.status {
        ConfigStatus::Idle => "idle",
        ConfigStatus::Accepted => "accepted",
        ConfigStatus::Rejected { .. } => "rejected",
        ConfigStatus::Defaults { .. } => "defaults",
    };
    let text = format!(
        "failed_starts={}\nsafe_mode={}\nlast_good={}\nstatus={status}\n",
        recovery.failed_starts,
        u8::from(recovery.safe_mode),
        recovery
            .config
            .last_good
            .map(|revision| revision.to_string())
            .unwrap_or_default(),
    );
    let temporary = path.with_extension("new");
    if let Err(error) = std::fs::write(&temporary, text).and_then(|()| std::fs::rename(&temporary, path)) {
        log(
            Level::Warning,
            &format!("[guardian] cannot write {}: {error}", path.display()),
        );
    }
}

/// `$XDG_STATE_HOME`, or `$HOME/.local/state`.
fn state_home() -> PathBuf {
    if let Some(state) = std::env::var_os("XDG_STATE_HOME") {
        return PathBuf::from(state);
    }
    match std::env::var_os("HOME") {
        Some(home) => PathBuf::from(home).join(".local/state"),
        None => PathBuf::from("/tmp"),
    }
}

/// The environment this process was started with.
fn base_environment() -> Environment {
    let mut environment = Environment::new();
    for (key, value) in std::env::vars() {
        // A descriptor this process hands down is named by a variable that must not be
        // inherited by a child that was not given one. The control variable names a socket
        // only the compositor may read, so no other child may see it either.
        if key == privilege::FD_VARIABLE || key == privilege::CONTROL_VARIABLE || key == report::READY_VARIABLE {
            continue;
        }
        environment.set(key, value);
    }
    environment
}

/// Apply a set of changes to an environment.
fn apply(environment: &mut Environment, changes: &Environment) {
    for (key, value) in &changes.set {
        environment.set(key.clone(), value.clone());
    }
    for key in &changes.unset {
        environment.unset(key.clone());
    }
}

/// A pipe whose write end a child reports on.
///
/// Both ends are close-on-exec: only the one spawn that hands the number to a child clears
/// it, so a descriptor never reaches a process that was not given it.
fn readiness_pipe() -> std::io::Result<(std::fs::File, OwnedFd)> {
    let (reader, writer) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)?;
    Ok((std::fs::File::from(reader), writer))
}

/// Make one descriptor inheritable, and say which number it is.
fn inheritable(fd: &OwnedFd) -> std::io::Result<i32> {
    rustix::io::fcntl_setfd(fd, FdFlags::empty())?;
    Ok(fd.as_raw_fd())
}

/// Put a descriptor back under close-on-exec.
fn restore(fd: &OwnedFd) {
    let _ = rustix::io::fcntl_setfd(fd, FdFlags::CLOEXEC);
}

/// A connected pair of sockets of one kind, both close-on-exec.
///
/// Both ends start close-on-exec so that nothing this process starts later inherits either by
/// accident. Only the spawn that hands an end to a child clears the flag, and only for that
/// spawn, so the descriptor reaches the one process it was made for.
fn socket_pair(kind: rustix::net::SocketType) -> std::io::Result<(OwnedFd, OwnedFd)> {
    Ok(rustix::net::socketpair(
        rustix::net::AddressFamily::UNIX,
        kind,
        rustix::net::SocketFlags::CLOEXEC,
        None,
    )?)
}

/// Read one child's report stream, then reap it.
fn supervise_child(
    reader: std::fs::File,
    mut process: Child,
    child: ChildId,
    generation: u64,
    events: Sender<LoopWake>,
    start: Instant,
) {
    let tick = move || Tick::new(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX));
    let mut lines = std::io::BufRead::lines(std::io::BufReader::new(reader));
    // The block being read: `ready` or `display`, each sent once and then cleared.
    let mut block: Option<report::Line> = None;
    let mut environment: Vec<(String, String)> = Vec::new();
    // The autostart lines of a revision arrive before its `config-accepted`, so they wait here.
    // A rejection, or a line for another revision, discards them.
    let mut pending: Option<(u64, Vec<AutostartEntry>)> = None;
    while let Some(Ok(line)) = lines.next() {
        match report::parse(&line) {
            report::Line::Ready => {
                block = Some(report::Line::Ready);
                environment.clear();
            }
            report::Line::Display => {
                block = Some(report::Line::Display);
                environment.clear();
            }
            report::Line::Environment { key, value } => environment.push((key, value)),
            report::Line::End => {
                let kind = match block.take() {
                    Some(report::Line::Ready) => Some(EventKind::Ready {
                        child,
                        generation,
                        environment: std::mem::take(&mut environment),
                    }),
                    Some(report::Line::Display) => Some(EventKind::DisplayPublished {
                        child,
                        generation,
                        environment: std::mem::take(&mut environment),
                    }),
                    _ => None,
                };
                if let Some(kind) = kind {
                    let _ = events.send(LoopWake::Event(Event::new(tick(), kind)));
                }
            }
            report::Line::Autostart {
                revision,
                name,
                command,
            } => {
                if !matches!(&pending, Some((pending_revision, _)) if *pending_revision == revision) {
                    pending = Some((revision, Vec::new()));
                }
                if let Some((_, entries)) = pending.as_mut() {
                    entries.push(AutostartEntry { name, command });
                }
            }
            report::Line::ConfigAccepted { revision } => {
                let autostart = match pending.take() {
                    Some((pending_revision, entries)) if pending_revision == revision => entries,
                    _ => Vec::new(),
                };
                let _ = events.send(LoopWake::Event(Event::new(
                    tick(),
                    EventKind::ConfigAccepted { revision, autostart },
                )));
            }
            report::Line::ConfigRejected { revision, diagnostic } => {
                pending = None;
                let _ = events.send(LoopWake::Event(Event::new(
                    tick(),
                    EventKind::ConfigRejected { revision, diagnostic },
                )));
            }
            report::Line::X11 { revision, pending } => {
                let _ = events.send(LoopWake::Event(Event::new(
                    tick(),
                    EventKind::X11Settled {
                        child,
                        generation,
                        revision,
                        pending,
                    },
                )));
            }
            report::Line::Unknown => {}
        }
    }
    let status = match process.wait() {
        Ok(status) => match (status.code(), status.signal()) {
            (Some(code), _) => ExitStatus::Exited(code),
            (None, Some(signal)) if signal == SIGTERM => ExitStatus::Signalled(crate::event::Signal::Term),
            (None, Some(_)) => ExitStatus::Signalled(crate::event::Signal::Kill),
            (None, None) => ExitStatus::Exited(1),
        },
        Err(_) => ExitStatus::Exited(1),
    };
    let _ = events.send(LoopWake::Event(Event::new(
        tick(),
        EventKind::Exited {
            child,
            generation,
            status,
        },
    )));
}

/// `SIGTERM`, which a child killed by a graceful stop reports as its signal.
const SIGTERM: i32 = 15;

/// One line on the guardian's log.
///
/// The line goes to the subscriber the binary installed, which writes it to standard error and
/// to the log store. The message already starts with `[guardian]`, per the redaction rule: no
/// environment value, configuration document or script source.
fn log(level: Level, message: &str) {
    match level {
        Level::Debug => log::debug!("{message}"),
        Level::Info => log::info!("{message}"),
        Level::Warning => log::warn!("{message}"),
        Level::Error => log::error!("{message}"),
    }
}

/// Run the guardian role until the session ends.
///
/// Returns the exit status the process should have: zero for an orderly end, one when the
/// compositor was lost or the session never became usable.
///
/// # Errors
///
/// [`SupervisorError`] when the role cannot start at all, which is the case a session manager reports
/// rather than retries.
pub fn run(config: SupervisorConfig) -> Result<u8, SupervisorError> {
    let (raw_sink, raw_receiver, raw_dropped) = raw::RawSink::channel();
    let logger = std::thread::Builder::new()
        .name("gnoblin-raw-log".to_owned())
        .spawn(move || raw::run_logger(&raw_receiver, &raw_dropped))
        .map_err(SupervisorError::Descriptors)?;
    let mut supervisor = Supervisor::new(config, raw_sink);
    watch_signals(&supervisor.sender)?;
    supervisor.report(EventKind::Start);
    loop {
        // The tick interval bounds how long a shutdown request is unnoticed and how often
        // the policy is told time passed; both are this one wait.
        let wake = match supervisor.receiver.recv_timeout(supervisor.config.tick) {
            Ok(wake) => wake,
            Err(RecvTimeoutError::Timeout) => LoopWake::Event(Event::new(supervisor.now(), EventKind::Tick)),
            // The supervisor holds a sender of its own, so this cannot happen; ending is the
            // only safe answer if it did.
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let event = match wake {
            LoopWake::Event(event) => event,
            LoopWake::Signal => Event::new(
                supervisor.now(),
                EventKind::Shutdown {
                    reason: ShutdownReason::Signal,
                },
            ),
        };
        let effects = supervisor.guardian.apply(event);
        supervisor.perform(effects);
        if supervisor.guardian.session() == SessionState::Ended {
            break;
        }
    }
    // Nothing outlives the session. The stop sequence signalled and then killed every child,
    // and this is the belt to that braces: whatever is still alive is killed and its exit is
    // waited for, so the guardian's own exit leaves no process group behind.
    let survivors: Vec<i32> = supervisor.running.values().map(|running| running.pid).collect();
    for pid in &survivors {
        if let Some(group) = Pid::from_raw(*pid) {
            let _ = rustix::process::kill_process_group(group, ProcessSignal::KILL);
        }
    }
    if !survivors.is_empty() {
        let deadline = Instant::now() + Duration::from_millis(supervisor.config.rules.stop_grace.get());
        while !supervisor.running.is_empty() && Instant::now() < deadline {
            match supervisor.receiver.recv_timeout(Duration::from_millis(20)) {
                Ok(LoopWake::Event(Event {
                    kind: EventKind::Exited { child, .. },
                    ..
                })) => {
                    supervisor.running.remove(&child);
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    }
    let reason = supervisor.guardian.stop_reason();
    log(
        Level::Info,
        &format!(
            "[guardian] session ended ({}); every child stopped",
            reason.map_or("unknown", StopReason::as_str)
        ),
    );
    // The logger prints what the children wrote before they died. Dropping the last sender lets
    // it finish, so the guardian's exit does not cut those lines off.
    let Supervisor { raw, .. } = supervisor;
    raw::finish(logger, raw);
    Ok(match reason {
        Some(StopReason::Signal | StopReason::Logout) => 0,
        _ => 1,
    })
}

/// Turn the session manager's signals into one event.
fn watch_signals(events: &Sender<LoopWake>) -> Result<(), SupervisorError> {
    use signal_hook::consts::{SIGINT, SIGTERM as TERM};
    use signal_hook::iterator::Signals;

    let mut signals = Signals::new([TERM, SIGINT]).map_err(SupervisorError::Signals)?;
    let events = events.clone();
    std::thread::Builder::new()
        .name("gnoblin-signals".to_owned())
        .spawn(move || {
            // One signal is enough: the first stop request begins the sequence, and the
            // policy ignores the rest.
            if signals.forever().next().is_some() {
                let _ = events.send(LoopWake::Signal);
            }
        })
        .map_err(SupervisorError::Signals)?;
    Ok(())
}

#[cfg(test)]
mod portal_tests {
    use super::*;

    #[test]
    fn the_portal_is_granted_a_privileged_pair_and_the_other_roles_here_are_not() {
        assert!(privileged_role("portal"));
        assert!(!privileged_role("front"));
        assert!(!privileged_role("guardian"));
    }

    #[test]
    fn the_portal_binary_is_found_in_a_directory_that_holds_it() {
        let dir = std::env::temp_dir().join(format!("gnoblin-portal-found-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        let expected = dir.join(PORTAL_PROGRAM);
        std::fs::write(&expected, b"").expect("a stand-in portal");
        assert_eq!(find_program([dir.clone()], PORTAL_PROGRAM), Some(expected));
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn a_portal_that_is_not_installed_is_skipped_and_not_faked() {
        let dir = std::env::temp_dir().join(format!("gnoblin-portal-missing-{}", std::process::id()));
        // A directory where the binary should be is not a binary.
        std::fs::create_dir_all(dir.join(PORTAL_PROGRAM)).expect("a directory in the binary's place");
        assert_eq!(find_program([dir.clone()], PORTAL_PROGRAM), None);
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }
}

#[cfg(test)]
mod xr_tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::UnixStream;

    const COMPOSITOR: ChildId = ChildId::new(1);
    const XR: ChildId = ChildId::new(2);

    /// A directory of its own that is removed when the test ends, even by a failed assertion.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("gnoblin-xr-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("a temporary directory");
            Self(dir)
        }

        fn program(&self, name: &str, script: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, script).expect("a stand-in program");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("executable");
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A supervisor over a compositor and the `xr` child, which starts `program`.
    fn supervisor(program: PathBuf) -> (Supervisor, std::sync::mpsc::Receiver<raw::RawLine>) {
        let plan = Plan::new(vec![
            ChildSpec::new(COMPOSITOR, ChildKind::Compositor, "compositor"),
            ChildSpec::new(XR, ChildKind::Xr, "xr"),
        ])
        .expect("a valid plan");
        let inherited = InheritedEnvironment {
            prefix: "/usr",
            path: "/usr/bin:/bin",
            library_path: "",
            data_dirs: "/usr/share",
        };
        let config = SupervisorConfig {
            program: PathBuf::from("/nonexistent/gnoblin"),
            portal_program: None,
            xr_program: Some(program),
            shell: ShellPlan::in_process(PathBuf::from("/nonexistent/shell.so")),
            plan,
            rules: Rules::standard(&inherited),
            recovery: Recovery::default(),
            recovery_path: std::env::temp_dir().join(format!("gnoblin-xr-recovery-{}", std::process::id())),
            tick: Duration::from_millis(10),
            raw_services: false,
        };
        let (sink, lines, _dropped) = raw::RawSink::channel();
        (Supervisor::new(config, sink), lines)
    }

    /// The next event the loop was sent that is an exit, within a bound.
    fn next_exit(supervisor: &Supervisor) -> (ChildId, u64, ExitStatus) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let wait = deadline.saturating_duration_since(Instant::now());
            match supervisor.receiver.recv_timeout(wait) {
                Ok(LoopWake::Event(Event {
                    kind:
                        EventKind::Exited {
                            child,
                            generation,
                            status,
                        },
                    ..
                })) => return (child, generation, status),
                Ok(_) => {}
                Err(error) => panic!("no exit was reported: {error}"),
            }
        }
    }

    #[test]
    fn the_compositor_is_started_with_the_shell_and_no_other_role_is() {
        let (mut supervisor, _lines) = supervisor(PathBuf::from("/nonexistent/gnoblin-xr"));
        let arguments = |supervisor: &Supervisor, kind: ChildKind| -> Vec<String> {
            let spec = supervisor
                .guardian
                .plan()
                .children()
                .iter()
                .find(|child| child.kind == kind)
                .expect("the plan has the child")
                .clone();
            supervisor
                .command(&spec)
                .get_args()
                .map(|argument| argument.to_string_lossy().into_owned())
                .collect()
        };
        supervisor.config.shell = ShellPlan::in_process(PathBuf::from("/shells/libshell.so"));
        assert_eq!(
            arguments(&supervisor, ChildKind::Compositor),
            ["--role", "compositor", "/shells/libshell.so"]
        );
        supervisor.config.shell = ShellPlan {
            path: PathBuf::from("/shells/shell.py"),
            language: Some("python".to_owned()),
            watch: true,
            isolate: false,
        };
        assert_eq!(
            arguments(&supervisor, ChildKind::Compositor),
            [
                "--role",
                "compositor",
                "--watch",
                "--language",
                "python",
                "/shells/shell.py"
            ],
            "the flags come before the path"
        );
    }

    #[test]
    fn an_isolated_shell_is_the_shell_childs_and_the_compositor_starts_alone() {
        let inherited = InheritedEnvironment {
            prefix: "/usr",
            path: "/usr/bin:/bin",
            library_path: "",
            data_dirs: "/usr/share",
        };
        let plan = Plan::new(vec![
            ChildSpec::new(COMPOSITOR, ChildKind::Compositor, "compositor"),
            ChildSpec::new(ChildId::new(2), ChildKind::Shell, "shell"),
        ])
        .expect("a valid plan");
        let config = SupervisorConfig {
            program: PathBuf::from("/nonexistent/gnoblin"),
            portal_program: None,
            xr_program: None,
            shell: ShellPlan {
                path: PathBuf::from("/shells/libshell.so"),
                language: None,
                watch: false,
                isolate: true,
            },
            plan,
            rules: Rules::standard(&inherited),
            recovery: Recovery::default(),
            recovery_path: std::env::temp_dir().join(format!("gnoblin-iso-recovery-{}", std::process::id())),
            tick: Duration::from_millis(10),
            raw_services: false,
        };
        let (sink, _lines, _dropped) = raw::RawSink::channel();
        let supervisor = Supervisor::new(config, sink);
        let command = |kind: ChildKind| -> Vec<String> {
            let spec = supervisor
                .guardian
                .plan()
                .children()
                .iter()
                .find(|child| child.kind == kind)
                .expect("the plan has the child")
                .clone();
            supervisor
                .command(&spec)
                .get_args()
                .map(|argument| argument.to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(command(ChildKind::Compositor), ["--role", "compositor"]);
        assert_eq!(command(ChildKind::Shell), ["--role", "shell", "/shells/libshell.so"]);
    }

    #[test]
    fn the_extension_is_off_unless_the_user_opts_in_with_one() {
        let scratch = Scratch::new("off");
        let binary = scratch.program(XR_PROGRAM, "#!/bin/sh\n");
        let dirs = || vec![scratch.0.clone()];
        assert_eq!(choose_xr(None, None, dirs()), XrChoice::Off, "installed is not enough");
        assert_eq!(choose_xr(Some("0"), None, dirs()), XrChoice::Off);
        assert_eq!(choose_xr(Some("true"), None, dirs()), XrChoice::Off, "only 1 opts in");
        assert_eq!(choose_xr(Some(""), None, dirs()), XrChoice::Off);
        assert_eq!(choose_xr(Some("1"), None, dirs()), XrChoice::Found(binary));
    }

    #[test]
    fn an_opt_in_without_the_binary_is_reported_as_missing_and_not_faked() {
        let scratch = Scratch::new("missing");
        assert_eq!(choose_xr(Some("1"), None, [scratch.0.clone()]), XrChoice::Missing);
        // A directory where the binary should be is not a binary.
        std::fs::create_dir_all(scratch.0.join(XR_PROGRAM)).expect("a directory in the binary's place");
        assert_eq!(choose_xr(Some("1"), None, [scratch.0.clone()]), XrChoice::Missing);
    }

    #[test]
    fn an_explicit_program_replaces_the_search_and_must_exist() {
        let scratch = Scratch::new("explicit");
        let installed = scratch.program(XR_PROGRAM, "#!/bin/sh\n");
        let built = scratch.program("built-xr", "#!/bin/sh\n");
        assert_eq!(
            choose_xr(Some("1"), Some(built.clone()), [scratch.0.clone()]),
            XrChoice::Found(built)
        );
        assert_eq!(
            choose_xr(Some("1"), Some(scratch.0.join("absent")), [scratch.0.clone()]),
            XrChoice::Missing,
            "a named binary that is not there is not replaced by the installed one ({installed:?})"
        );
        assert_eq!(choose_xr(None, Some(installed), [scratch.0.clone()]), XrChoice::Off);
    }

    #[test]
    fn the_xr_role_is_the_view_handover_and_a_logged_role() {
        assert_eq!(privilege::VIEW_ROLE, "view");
        assert!(
            !privileged_role("xr"),
            "the extension gets no owner IPC pair from the guardian"
        );
        assert_eq!(raw::policy("xr", false), raw::RawPolicy::Redacted);
    }

    #[test]
    fn the_fast_hook_shortens_the_optional_ladder_and_keeps_its_policy() {
        let plan = Plan::standard(false, false, true, Vec::new()).expect("plan");
        let fast = fast_plan(&plan).expect("fast plan");
        let xr = fast
            .children()
            .iter()
            .find(|child| child.kind == ChildKind::Xr)
            .expect("xr");
        let Restart::Optional(backoff) = xr.restart else {
            panic!("the extension stays optional: {:?}", xr.restart);
        };
        assert_eq!(backoff.max_restarts, 3);
        assert_eq!(backoff.initial, Tick::new(20));
    }

    #[test]
    fn the_xr_child_is_handed_a_live_wayland_socket_and_the_compositor_its_other_end() {
        let scratch = Scratch::new("spawn");
        // Answers on the descriptor it was given: a valid connected socket reads what the
        // compositor's end wrote and writes back, and the dev display variable is not in play.
        // The script runs under bash: dash accepts only a single digit after `<&`, and the
        // descriptor number is whatever is free in a test process that runs its tests in parallel,
        // so under dash this failed with "Bad fd number" whenever the number was ten or more.
        let program = scratch.program(
            "stub-xr",
            "#!/usr/bin/env bash\nread line <&\"$WAYLAND_SOCKET\"\necho \"fd=$WAYLAND_SOCKET got=$line view=${GNOBLIN_VIEW_DISPLAY-unset}\" >&\"$WAYLAND_SOCKET\"\n",
        );
        let (mut supervisor, _lines) = supervisor(program);
        // The compositor's end of the control socket, which the test plays.
        let (guardian_end, compositor_control) =
            socket_pair(rustix::net::SocketType::SEQPACKET).expect("the control socket");
        supervisor.control = Some(guardian_end);
        let control = UnixStream::from(compositor_control);
        control
            .set_read_timeout(Some(Duration::from_secs(20)))
            .expect("a read timeout");

        supervisor.spawn(XR, 1, "xr", &Environment::new());
        assert!(supervisor.running.contains_key(&XR), "the extension was started");

        let handover = privilege::receive_handover(&control)
            .expect("the handover is readable")
            .expect("the control socket is open");
        assert_eq!(
            handover.role,
            privilege::VIEW_ROLE,
            "the compositor serves it as a view"
        );
        let mut connection = UnixStream::from(handover.stream);
        connection
            .set_read_timeout(Some(Duration::from_secs(20)))
            .expect("a read timeout");
        connection
            .write_all(b"hello\n")
            .expect("the extension's end is connected");
        let mut answer = String::new();
        connection
            .read_to_string(&mut answer)
            .expect("the extension answers and exits");
        assert!(answer.contains("got=hello"), "it read from the descriptor: {answer}");
        assert!(answer.contains("view=unset"), "no development display is set: {answer}");
        let number: i32 = answer
            .strip_prefix("fd=")
            .and_then(|rest| rest.split(' ').next())
            .and_then(|number| number.parse().ok())
            .unwrap_or_else(|| panic!("WAYLAND_SOCKET is a descriptor number: {answer}"));
        assert!(number > 2, "a descriptor beyond the standard three: {number}");

        assert_eq!(next_exit(&supervisor), (XR, 1, ExitStatus::Exited(0)));
    }

    #[test]
    fn the_xr_child_is_not_started_without_a_compositor_to_hand_its_connection_to() {
        let scratch = Scratch::new("no-control");
        let marker = scratch.0.join("ran");
        let program = scratch.program("stub-xr", &format!("#!/bin/sh\ntouch {}\n", marker.display()));
        let (mut supervisor, _lines) = supervisor(program);
        assert!(supervisor.control.is_none());

        supervisor.spawn(XR, 1, "xr", &Environment::new());
        assert!(!supervisor.running.contains_key(&XR), "no process was started");
        assert_eq!(
            next_exit(&supervisor),
            (XR, 1, ExitStatus::Exited(70)),
            "the failure goes to the child's restart policy"
        );
        assert!(!marker.exists(), "the program never ran");
    }

    #[test]
    fn a_program_that_cannot_be_executed_is_reported_as_a_failed_start() {
        let scratch = Scratch::new("no-exec");
        let (mut supervisor, _lines) = supervisor(scratch.0.join("absent"));
        let (guardian_end, _compositor_control) =
            socket_pair(rustix::net::SocketType::SEQPACKET).expect("the control socket");
        supervisor.control = Some(guardian_end);

        supervisor.spawn(XR, 1, "xr", &Environment::new());
        assert_eq!(next_exit(&supervisor), (XR, 1, ExitStatus::Exited(70)));
    }

    /// The portal backend changes the permission store on the bus only when told the bus is the session's, and the
    /// guardian tells it exactly when the activation export may change that bus.
    #[test]
    fn the_portal_is_told_the_bus_is_the_sessions_only_when_it_is() {
        let (mut supervisor, _lines) = supervisor(PathBuf::from("/nonexistent/xr"));
        supervisor.config.portal_program = Some(PathBuf::from("/nonexistent/xdg-desktop-portal-gnoblin"));
        let spec = ChildSpec::new(ChildId::new(3), ChildKind::Portal, "portal");
        let arguments = |supervisor: &Supervisor| {
            supervisor
                .command(&spec)
                .get_args()
                .map(|argument| argument.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        supervisor.activation =
            ActivationExport::decided(Ownership::Owned("the session bus was started for this session"));
        assert_eq!(arguments(&supervisor), [crate::activation::PORTAL_BUS_OWNED_ARGUMENT]);
        supervisor.activation =
            ActivationExport::decided(Ownership::Shared("the bus was not started for this session".to_owned()));
        assert!(arguments(&supervisor).is_empty(), "a shared bus is not the portal's");
    }
}

#[cfg(test)]
mod prefix_tests {
    use super::*;

    // The failure this prevents (gnoblin-oa9n): an install under `~/.local/opt/gnoblin` started from its session file got
    // `/usr` as its prefix, so `XDG_DATA_DIRS` lacked the install's `share` and the portal configuration in it.
    #[test]
    fn the_prefix_is_the_directory_above_the_guardians_bin() {
        assert_eq!(
            install_prefix(Path::new("/home/user/.local/opt/gnoblin/bin/gnoblin"), None),
            "/home/user/.local/opt/gnoblin"
        );
        assert_eq!(install_prefix(Path::new("/usr/bin/gnoblin"), None), "/usr");
    }

    #[test]
    fn the_variable_wins_and_a_build_tree_or_the_root_falls_back_to_usr() {
        assert_eq!(
            install_prefix(Path::new("/opt/gnoblin/bin/gnoblin"), Some("/srv/gnoblin".to_owned())),
            "/srv/gnoblin"
        );
        assert_eq!(
            install_prefix(Path::new("/opt/gnoblin/bin/gnoblin"), Some(String::new())),
            "/opt/gnoblin"
        );
        assert_eq!(
            install_prefix(Path::new("/home/user/gnoblin/target/debug/gnoblin"), None),
            "/usr"
        );
        assert_eq!(install_prefix(Path::new("/bin/gnoblin"), None), "/usr");
    }
}
