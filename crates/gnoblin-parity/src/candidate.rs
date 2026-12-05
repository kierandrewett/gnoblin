//! The Rust candidate target: a real headless session, driven the way a user would.
//!
//! [`CandidateTarget::observe`] starts `gnoblin-compositor` on a thread with both of
//! its sockets in a private temporary directory, waits until the IPC socket accepts,
//! then runs the scenario's steps in order against it:
//!
//! - the IPC peer is the `gnoblinctl` library entry point, called the way its binary
//!   calls it, so the observations are what a script would read;
//! - the Wayland peer is a real `wayland-client` connection that creates and maps an
//!   `xdg_toplevel`, and destroys it when the scenario asks.
//!
//! A step's id selects the probe that produces its observation. The probes are a
//! closed set, so a step with an unknown id fails the run instead of being observed as
//! nothing. The session is stopped when the steps are done; the Wayland peer is dropped
//! first, so the session sees its client leave before it stops.

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use gnoblin_compositor::{Compositor, EisGate, SessionConfig, StopHandle};
use gnoblin_input_eis::Caps;
use gnoblinctl::SocketConnection;
use serde_json::{Value, json};

use crate::ei_peer::EisDoor;
use crate::probes::{self, Probes};
use crate::target::{Observations, Target, TargetError};
use crate::wayland_peer::{Toplevel, WaylandPeer};

/// The target name the report prints and the errors name.
const TARGET: &str = "candidate";
/// How long a step waits for the session to reach the state it asks for.
const TIMEOUT: Duration = Duration::from_secs(10);
/// How often a waiting step looks again.
const POLL: Duration = Duration::from_millis(5);
/// The app id and title of the toplevel the window steps create.
const APP_ID: &str = "org.gnoblin.parity";
const WINDOW_TITLE: &str = "parity-window";
/// A window id no session hands out, for the refusal probe.
const UNKNOWN_WINDOW: &str = "9999999";
/// The EIS socket's file name, beside the IPC socket (`crates/gnoblin-compositor/src/eis.rs`).
pub(crate) const EIS_SOCKET: &str = "eis.sock";

/// The candidate's EIS door: its endpoint's own socket, which every connection leaves default deny until the gate
/// approves it. Nothing in a running session approves it, so the parity harness does what the compositor's own EIS
/// tests do and grants every capability, which is the harness playing the user.
pub(crate) struct CandidateDoor {
    socket: PathBuf,
    gate: EisGate,
}

impl CandidateDoor {
    /// A door to `socket`, approved through `gate`.
    pub(crate) fn new(socket: PathBuf, gate: EisGate) -> Self {
        Self { socket, gate }
    }
}

impl EisDoor for CandidateDoor {
    fn open(&mut self) -> Result<UnixStream, TargetError> {
        // The grant is the endpoint's decision for every client that connects after it, so it is made first: a client
        // that connected before it would race the endpoint's accept.
        let deadline = Instant::now() + TIMEOUT;
        while !self.gate.grant(Caps::ALL) {
            if Instant::now() >= deadline {
                return Err(live("the EIS endpoint never started, so nothing could be granted"));
            }
            std::thread::sleep(POLL);
        }
        UnixStream::connect(&self.socket)
            .map_err(|error| live(format!("cannot connect to {}: {error}", self.socket.display())))
    }
}

/// Runs each scenario against a fresh headless Rust compositor.
#[derive(Debug)]
pub struct CandidateTarget;

impl CandidateTarget {
    /// The target itself needs no configuration, so it is a unit.
    pub fn new() -> Self {
        Self
    }
}

impl Default for CandidateTarget {
    fn default() -> Self {
        Self::new()
    }
}

impl Target for CandidateTarget {
    fn name(&self) -> &str {
        TARGET
    }

    fn observe(&self, scenario: &crate::scenario::Scenario) -> Result<Observations, TargetError> {
        let mut session = CandidateSession::start()?;
        let mut observations = Observations::new();
        for step in &scenario.steps {
            let value = session.probe(&step.id)?;
            observations.insert(step.id.clone(), value);
        }
        session.finish()?;
        Ok(observations)
    }
}

/// A `TargetError` for this target.
fn live(detail: impl Into<String>) -> TargetError {
    TargetError::Live {
        target: TARGET.to_owned(),
        detail: detail.into(),
    }
}

/// One running session and the Wayland peer the steps keep between them.
struct CandidateSession {
    peers: Option<Peers>,
    /// The client of the focus, popup and input probes, connected by the first of them.
    shared: Option<Probes>,
    thread: Option<JoinHandle<Result<gnoblin_compositor::SessionEnd, gnoblin_compositor::Error>>>,
    stop: StopHandle,
    /// The consent gate of the session's EIS endpoint, which the input probes grant as the test harness does.
    eis: EisGate,
    ipc: PathBuf,
    wayland: PathBuf,
    /// Kept alive for the session's lifetime: dropping it would unlink both sockets.
    _directory: tempfile::TempDir,
}

/// The Wayland client and the toplevel it may have mapped.
struct Peers {
    client: WaylandPeer,
    window: Option<Toplevel>,
}

impl CandidateSession {
    /// Starts a session whose sockets are inside a private temporary directory.
    fn start() -> Result<Self, TargetError> {
        let directory = private_directory()?;
        let ipc = directory.path().join("ipc.sock");
        let wayland = directory.path().join("wayland.sock");
        let stop = StopHandle::new();
        let eis = EisGate::default();
        let config = SessionConfig {
            ipc_socket: Some(ipc.clone()),
            stop: Some(stop.clone()),
            eis: eis.clone(),
            wayland: gnoblin_wayland::Config {
                socket_path: Some(wayland.clone()),
                ..gnoblin_wayland::Config::default()
            },
            providers: stock_providers(),
            ..SessionConfig::default()
        };
        let thread = std::thread::Builder::new()
            .name("candidate-compositor".to_owned())
            .spawn(move || Compositor::run(config))
            .map_err(|error| live(format!("cannot start the compositor thread: {error}")))?;
        let mut session = Self {
            peers: None,
            shared: None,
            thread: Some(thread),
            stop,
            eis,
            ipc,
            wayland,
            _directory: directory,
        };
        session.wait_until_listening()?;
        Ok(session)
    }

    /// Waits until the IPC socket accepts, or the compositor stops first.
    fn wait_until_listening(&mut self) -> Result<(), TargetError> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if UnixStream::connect(&self.ipc).is_ok() {
                return Ok(());
            }
            if self.thread.as_ref().is_some_and(JoinHandle::is_finished) {
                let result = self.join();
                return Err(live(format!("the compositor stopped before it listened: {result:?}")));
            }
            if Instant::now() >= deadline {
                return Err(live(format!("the compositor never listened on {}", self.ipc.display())));
            }
            std::thread::sleep(POLL);
        }
    }

    /// Stops the session and reports how the compositor ended.
    fn finish(mut self) -> Result<(), TargetError> {
        self.peers = None;
        self.shared = None;
        self.stop.request();
        self.join()
            .map_err(|error| live(format!("the compositor failed: {error}")))
    }

    fn join(&mut self) -> Result<(), gnoblin_compositor::Error> {
        let Some(thread) = self.thread.take() else {
            return Ok(());
        };
        match thread.join() {
            Ok(result) => result.map(|_| ()),
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    /// Produces the observation for one step id.
    fn probe(&mut self, step: &str) -> Result<Value, TargetError> {
        match step {
            "workspace.list" => self.ctl_json(&["--json", "workspace", "list"]),
            "window.open" => self.open_window(),
            "window.close" => self.close_window(),
            "window.kill.unknown" => Ok(self.kill_unknown_window()),
            shared if probes::handles(shared) => self.shared()?.run(shared),
            other => Err(live(format!("no probe for step `{other}`"))),
        }
    }

    /// The client of the shared focus and popup probes.
    fn shared(&mut self) -> Result<&mut Probes, TargetError> {
        if self.shared.is_none() {
            let door = CandidateDoor::new(self.ipc.with_file_name(EIS_SOCKET), self.eis.clone());
            self.shared = Some(Probes::connect(TARGET, &self.wayland, Some(Box::new(door)))?);
        }
        self.shared
            .as_mut()
            .ok_or_else(|| live("the shared probes are not connected"))
    }

    /// Runs `gnoblinctl` against the session and returns its exit code and output.
    fn ctl(&self, arguments: &[&str]) -> Ctl {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = gnoblinctl::run(
            arguments.iter().map(|argument| OsString::from(*argument)),
            SocketConnection::at(self.ipc.clone()),
            &mut out,
            &mut err,
        );
        Ctl {
            code,
            out: String::from_utf8_lossy(&out).into_owned(),
            err: String::from_utf8_lossy(&err).into_owned(),
        }
    }

    /// Runs `gnoblinctl` and reads its standard output as JSON. A non-zero exit is a
    /// failure of the step, with the message the command printed.
    fn ctl_json(&self, arguments: &[&str]) -> Result<Value, TargetError> {
        let command = arguments.join(" ");
        let ctl = self.ctl(arguments);
        if ctl.code != 0 {
            return Err(live(format!(
                "`gnoblinctl {command}` exited {}: {}",
                ctl.code,
                ctl.err.trim_end()
            )));
        }
        serde_json::from_str(ctl.out.trim_end())
            .map_err(|error| live(format!("`gnoblinctl {command}` printed no JSON: {error}")))
    }

    /// Whether `window list` names the test window, by the quoted title it prints.
    fn window_listed(&self) -> Result<bool, TargetError> {
        let ctl = self.ctl(&["window", "list"]);
        if ctl.code != 0 {
            return Err(live(format!(
                "`gnoblinctl window list` exited {}: {}",
                ctl.code,
                ctl.err.trim_end()
            )));
        }
        Ok(ctl.out.contains(&format!("\"{WINDOW_TITLE}\"")))
    }

    /// Waits until the test window is listed (`present`) or gone.
    fn wait_for_window(&self, present: bool) -> Result<(), TargetError> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if self.window_listed()? == present {
                return Ok(());
            }
            if Instant::now() >= deadline {
                let state = if present { "listed" } else { "unlisted" };
                return Err(live(format!("window `{WINDOW_TITLE}` never became {state}")));
            }
            std::thread::sleep(POLL);
        }
    }

    /// Maps a toplevel through a real Wayland client, then reports what `window list`
    /// shows for it: its title, app id, and whether it has focus.
    fn open_window(&mut self) -> Result<Value, TargetError> {
        let mut client = WaylandPeer::connect(TARGET, &self.wayland)?;
        let window = client.map_toplevel(APP_ID, WINDOW_TITLE)?;
        self.peers = Some(Peers {
            client,
            window: Some(window),
        });
        self.wait_for_window(true)?;
        let ctl = self.ctl(&["window", "list"]);
        Ok(json!({
            "listed": true,
            "app_id_listed": ctl.out.contains(&format!("\"{APP_ID}\"")),
            "focused": ctl.out.contains("focused=true"),
        }))
    }

    /// Destroys the toplevel the way a well-behaved client does, then reports whether
    /// the session still lists it.
    fn close_window(&mut self) -> Result<Value, TargetError> {
        let peers = self
            .peers
            .as_mut()
            .ok_or_else(|| live("`window.close` needs `window.open` first"))?;
        if let Some(window) = peers.window.take() {
            peers.client.destroy_toplevel(window)?;
        }
        self.wait_for_window(false)?;
        let ctl = self.ctl(&["window", "list"]);
        Ok(json!({ "listed": false, "list_empty": ctl.out.is_empty() }))
    }

    /// Asks the session to kill a window that is not there. The refusal is the
    /// observation: the exit code and the message the command printed.
    fn kill_unknown_window(&self) -> Value {
        let ctl = self.ctl(&["window", "call", UNKNOWN_WINDOW, "kill"]);
        json!({ "exit": ctl.code, "stderr": ctl.err.trim_end() })
    }
}

impl Drop for CandidateSession {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.peers = None;
            self.shared = None;
            self.stop.request();
            let _ = self.join();
        }
    }
}

/// A temporary directory with the mode the IPC socket requires.
///
/// `tempfile` creates its directories `0755`, which the compositor refuses on purpose,
/// so the directory is made private the way `$XDG_RUNTIME_DIR` is.
fn private_directory() -> Result<tempfile::TempDir, TargetError> {
    let directory =
        tempfile::tempdir().map_err(|error| live(format!("cannot create a temporary directory: {error}")))?;
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
        .map_err(|error| live(format!("cannot make the temporary directory private: {error}")))?;
    Ok(directory)
}

/// The result of one `gnoblinctl` run.
struct Ctl {
    code: u8,
    out: String,
    err: String,
}

/// Serves the candidate compositor in this process, with its sockets in `directory`, until the process is killed.
///
/// The stock desktop's window manager, as the core library gets it from `libgnoblin-std`, and a dialog provider in place of the
/// bundled `system-dialogs` plugin (the plain dialogs of `gnoblin-dialog-api`, on a thread of their own): the candidate is measured as
/// the desktop users get, which is not the provider-less core.
fn stock_providers() -> gnoblin_compositor::providers::ProviderSlots {
    let slots = gnoblin_compositor::providers::ProviderSlots::new();
    slots
        .set_window_manager(|| Box::<gnoblin_std_wm::Fallback>::default())
        .expect("the slot is free");
    slots
        .set_ui(gnoblin_compositor::providers::ui_thread(), || {
            Box::new(gnoblin_dialog_api::testing::plain(1280, 800))
        })
        .expect("the slot is free");
    slots
}

/// This is the other half of the performance baseline: the baseline measures the candidate from outside, as it measures
/// the Mutter targets, so the compositor has to be a process of its own. The Wayland socket is named `display` so the
/// launcher contract holds (`<directory>/<display>` is what the session serves), and the EIS gate is granted once the
/// endpoint is up, the way [`CandidateDoor`] does for a session in this process.
pub(crate) fn serve(directory: &std::path::Path, display: &str) -> Result<(), TargetError> {
    let eis = EisGate::default();
    let config = SessionConfig {
        ipc_socket: Some(directory.join("ipc.sock")),
        eis: eis.clone(),
        wayland: gnoblin_wayland::Config {
            socket_path: Some(directory.join(display)),
            ..gnoblin_wayland::Config::default()
        },
        providers: stock_providers(),
        ..SessionConfig::default()
    };
    std::thread::Builder::new()
        .name("candidate-eis-grant".to_owned())
        .spawn(move || {
            let deadline = Instant::now() + TIMEOUT;
            while !eis.grant(Caps::ALL) && Instant::now() < deadline {
                std::thread::sleep(POLL);
            }
        })
        .map_err(|error| live(format!("cannot start the EIS grant thread: {error}")))?;
    Compositor::run(config)
        .map(|_| ())
        .map_err(|error| live(format!("the compositor failed: {error}")))
}
