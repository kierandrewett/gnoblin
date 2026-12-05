//! The D-Bus activation environment: what a service the session bus starts on demand inherits.
//!
//! `xdg-desktop-portal` is not a child of the guardian. The bus starts it the first time an application calls a portal,
//! with the bus's activation environment, and that environment is where it reads `XDG_CURRENT_DESKTOP` (which
//! `<desktop>-portals.conf` applies) and `XDG_DATA_DIRS` (where `gnoblin-portals.conf` and `gnoblin.portal` are looked
//! for, see portals.conf(5)). The guardian's rules name the variables ([`crate::EnvironmentRules::activation`]); this
//! module sends them with `org.freedesktop.DBus.UpdateActivationEnvironment`.
//!
//! # Only a bus the session owns
//!
//! The activation environment belongs to the bus, and every service the bus starts after the change inherits it, for
//! every desktop on that bus. A session that changed a bus it shares with another desktop would hand that desktop's
//! next portal Gnoblin's configuration and display. So the environment is sent only when the bus is this session's
//! ([`decide`]):
//!
//! - **The bus was started for this session.** The process that serves the bus (found from the bus socket's peer
//!   credentials) is a child of the guardian, or of the guardian's own parent: `dbus-run-session -- gnoblin` starts the
//!   bus daemon and the guardian side by side. A bus started further up (by a desktop that runs under
//!   `dbus-run-session`, by the user's service manager) is not, however the guardian was started.
//! - **This is a Gnoblin login.** The display manager started the guardian as the session's program: it set
//!   `XDG_SESSION_TYPE=wayland` and `XDG_SESSION_DESKTOP=gnoblin` (from the session file's `DesktopNames`), and the
//!   guardian inherited no display. A guardian started from another desktop's terminal inherits that desktop's
//!   `XDG_SESSION_DESKTOP`, or a display, or both, and is refused whatever backend it drives.
//!
//! Anything else is a shared bus, and the guardian says so in one log line and sends nothing: a nested session on the
//! host's bus uses the host's portals.
//!
//! The portal backend is told the same answer: it is started with [`PORTAL_BUS_OWNED_ARGUMENT`] only on a bus that is
//! this session's, and only then does it change the permission store on that bus (it keeps the screenshot answer of a
//! caller with no app id at `ask`). On a shared bus that store is the other desktop's.
//!
//! # Failure modes first
//!
//! 1. **A shared bus is changed.** [`decide`] refuses every bus it cannot show is this session's:
//!    `a_nested_session_on_an_inherited_bus_leaves_it_alone` and
//!    `a_drm_session_on_another_desktops_bus_leaves_it_alone` in `tests/activation.rs`.
//! 2. **A hung bus stalls the guardian.** The call runs on a worker thread and the guardian waits for it at most
//!    [`EXPORT_TIMEOUT`].
//! 3. **A variable is meant to be removed.** The bus has no call that removes one; a removal is logged and skipped.

use std::collections::HashMap;
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use futures_lite::future::block_on;

use crate::environment::Environment;
use crate::log;

/// How long the guardian waits for the bus to take a change before it carries on without knowing.
pub const EXPORT_TIMEOUT: Duration = Duration::from_secs(3);

/// The argument the portal backend is started with when the bus is this session's: then, and only then, it may change
/// the permission store on the bus (`xdg-desktop-portal-gnoblin`'s `serve::BUS_OWNED_ARGUMENT`, the same word).
pub const PORTAL_BUS_OWNED_ARGUMENT: &str = "--session-bus-owned";

/// What the guardian can see of where it runs, read once at the start.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Signals {
    /// `XDG_SESSION_TYPE` as the guardian inherited it.
    pub session_type: Option<String>,
    /// `XDG_SESSION_DESKTOP` as the guardian inherited it.
    pub session_desktop: Option<String>,
    /// Whether the guardian inherited `WAYLAND_DISPLAY` or `DISPLAY`: a display it runs inside.
    pub inherited_display: bool,
    /// The parent of the process that serves the session bus, when the bus could be reached and asked.
    pub bus_daemon_parent: Option<u32>,
    /// The guardian's own process id.
    pub own_pid: u32,
    /// The guardian's parent's process id.
    pub own_parent: u32,
}

impl Signals {
    /// What this process inherited, and who serves the bus `DBUS_SESSION_BUS_ADDRESS` names (or, when it is unset, the
    /// user's bus at `$XDG_RUNTIME_DIR/bus`, the one a D-Bus library connects to then).
    #[must_use]
    pub fn of_this_process() -> Signals {
        let variable = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        let address = variable("DBUS_SESSION_BUS_ADDRESS").or_else(|| {
            variable("XDG_RUNTIME_DIR")
                .map(|runtime| format!("unix:path={}", Path::new(&runtime).join("bus").display()))
        });
        Signals {
            session_type: variable("XDG_SESSION_TYPE"),
            session_desktop: variable("XDG_SESSION_DESKTOP"),
            inherited_display: variable("WAYLAND_DISPLAY").is_some() || variable("DISPLAY").is_some(),
            bus_daemon_parent: address.as_deref().and_then(bus_daemon_pid).and_then(parent_of),
            own_pid: std::process::id(),
            own_parent: rustix::process::getppid().map_or(0, |pid| pid.as_raw_nonzero().get().unsigned_abs()),
        }
    }
}

/// Whether the session bus is this session's to change, and why.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Ownership {
    /// The bus is this session's: the activation environment is sent.
    Owned(&'static str),
    /// The bus may be another desktop's: nothing is sent.
    Shared(String),
}

/// Decides whether the session bus is this session's (see the module documentation).
#[must_use]
pub fn decide(signals: &Signals) -> Ownership {
    // Pid 1 adopts every daemon that forked away from its parent, and a guardian whose parent is gone has it as its
    // parent too: sharing it says nothing about who started the bus.
    if let Some(parent) = signals.bus_daemon_parent
        && parent > 1
        && (parent == signals.own_pid || parent == signals.own_parent)
    {
        return Ownership::Owned("the session bus was started for this session");
    }
    let wayland = signals.session_type.as_deref() == Some("wayland");
    let gnoblin = signals
        .session_desktop
        .as_deref()
        .is_some_and(|desktop| desktop.eq_ignore_ascii_case("gnoblin"));
    if wayland && gnoblin && !signals.inherited_display {
        return Ownership::Owned("this is a Gnoblin login session");
    }
    let mut why = Vec::new();
    if signals.bus_daemon_parent.is_none() {
        why.push("the bus's daemon could not be found".to_owned());
    } else {
        why.push("the bus was not started for this session".to_owned());
    }
    match signals.session_desktop.as_deref() {
        Some(desktop) if !desktop.eq_ignore_ascii_case("gnoblin") => {
            why.push(format!(
                "the login is another desktop's (XDG_SESSION_DESKTOP={desktop})"
            ));
        }
        None => why.push("no display manager started this session (no XDG_SESSION_DESKTOP)".to_owned()),
        Some(_) => {}
    }
    if !wayland && signals.session_desktop.is_some() {
        why.push(format!(
            "the login is not a Wayland one (XDG_SESSION_TYPE={})",
            signals.session_type.as_deref().unwrap_or("unset")
        ));
    }
    if signals.inherited_display {
        why.push("the session runs inside another display".to_owned());
    }
    Ownership::Shared(why.join(", "))
}

/// The process that serves the bus at a D-Bus `address`: the peer of a fresh connection to its socket. Only `unix:`
/// addresses with a `path` or an `abstract` name are followed; the first one that answers names the daemon.
fn bus_daemon_pid(address: &str) -> Option<u32> {
    address.split(';').find_map(|entry| {
        let keys = entry.strip_prefix("unix:")?;
        keys.split(',').find_map(|pair| {
            let stream = if let Some(path) = pair.strip_prefix("path=") {
                UnixStream::connect(unescape(path)?)
            } else {
                let name = unescape(pair.strip_prefix("abstract=")?)?;
                SocketAddr::from_abstract_name(name.as_bytes()).and_then(|at| UnixStream::connect_addr(&at))
            };
            let credentials = rustix::net::sockopt::socket_peercred(stream.ok()?).ok()?;
            u32::try_from(credentials.pid.as_raw_nonzero().get()).ok()
        })
    })
}

/// A D-Bus address value with its `%XX` escapes undone, or `None` when one is malformed.
fn unescape(value: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(value.len());
    let mut rest = value.bytes();
    while let Some(byte) = rest.next() {
        if byte == b'%' {
            let high = char::from(rest.next()?).to_digit(16)?;
            let low = char::from(rest.next()?).to_digit(16)?;
            bytes.push(u8::try_from(high * 16 + low).ok()?);
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).ok()
}

/// The parent of process `pid`, from `/proc/<pid>/stat` (the field after the parenthesised name and the state).
fn parent_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, after_name) = stat.rsplit_once(')')?;
    after_name.split_whitespace().nth(1)?.parse().ok()
}

/// One change for the worker, and where its answer goes.
type Job = (HashMap<String, String>, Sender<Result<(), String>>);

/// Sends the activation environment to the session bus when the bus is this session's, and nothing otherwise.
pub struct ActivationExport {
    ownership: Ownership,
    /// The worker that holds the bus connection, started with the first change.
    worker: Option<Sender<Job>>,
}

impl ActivationExport {
    /// The export for this process: [`decide`] over [`Signals::of_this_process`], logged once.
    #[must_use]
    pub fn for_this_process() -> ActivationExport {
        let ownership = decide(&Signals::of_this_process());
        match &ownership {
            Ownership::Owned(why) => {
                log::info!(area = "guardian", "the D-Bus activation environment is exported: {why}");
            }
            Ownership::Shared(why) => log::info!(
                area = "guardian",
                "the D-Bus activation environment is left alone, because the bus may be another desktop's: {why}; services the bus starts (xdg-desktop-portal) keep that desktop's"
            ),
        }
        ActivationExport {
            ownership,
            worker: None,
        }
    }

    /// Whether the bus is this session's.
    #[must_use]
    pub fn ownership(&self) -> &Ownership {
        &self.ownership
    }

    /// An export with `ownership` already decided, for a test of what follows from the decision.
    #[cfg(test)]
    pub(crate) fn decided(ownership: Ownership) -> ActivationExport {
        ActivationExport {
            ownership,
            worker: None,
        }
    }

    /// Sends `environment`'s variables to the bus's activation environment, when the bus is this session's, and waits
    /// for the bus at most [`EXPORT_TIMEOUT`]. `Ok(false)` when nothing was sent because the bus is shared.
    ///
    /// # Errors
    ///
    /// The bus could not be reached, refused the change or did not answer in time.
    pub fn export(&mut self, environment: &Environment) -> Result<bool, String> {
        if matches!(self.ownership, Ownership::Shared(_)) {
            return Ok(false);
        }
        for name in &environment.unset {
            log::debug!(
                area = "guardian",
                "{name} cannot be removed from the activation environment; the bus keeps it"
            );
        }
        if environment.set.is_empty() {
            return Ok(true);
        }
        let variables: HashMap<String, String> = environment.set.iter().cloned().collect();
        let (answer, answered) = channel();
        let worker = self.worker.get_or_insert_with(start_worker);
        if worker.send((variables.clone(), answer.clone())).is_err() {
            // The worker ended (it never does on its own): a new one takes the change.
            let fresh = start_worker();
            fresh
                .send((variables, answer))
                .map_err(|_| "the activation worker could not be started".to_owned())?;
            self.worker = Some(fresh);
        }
        match answered.recv_timeout(EXPORT_TIMEOUT) {
            Ok(result) => result.map(|()| true),
            Err(RecvTimeoutError::Timeout) => Err(format!(
                "the session bus did not answer within {} ms",
                EXPORT_TIMEOUT.as_millis()
            )),
            Err(RecvTimeoutError::Disconnected) => Err("the activation worker ended".to_owned()),
        }
    }
}

/// Starts the worker thread, which connects to the session bus on its first change and keeps the connection.
fn start_worker() -> Sender<Job> {
    let (sender, jobs) = channel();
    let spawned = std::thread::Builder::new()
        .name("activation-env".to_owned())
        .spawn(move || run_worker(&jobs));
    if let Err(error) = spawned {
        log::warn!(
            area = "guardian",
            "the activation environment worker could not start: {error}"
        );
    }
    sender
}

fn run_worker(jobs: &Receiver<Job>) {
    let mut connection: Option<zbus::Connection> = None;
    while let Ok((variables, answer)) = jobs.recv() {
        let result = block_on(update(&mut connection, &variables));
        if result.is_err() {
            // A connection that failed once is made again for the next change.
            connection = None;
        }
        let _ = answer.send(result);
    }
}

async fn update(connection: &mut Option<zbus::Connection>, variables: &HashMap<String, String>) -> Result<(), String> {
    let bus = match connection {
        Some(bus) => bus,
        None => connection.insert(
            zbus::connection::Builder::session()
                .method_timeout(EXPORT_TIMEOUT)
                .build()
                .await
                .map_err(|error| format!("the session bus could not be reached: {error}"))?,
        ),
    };
    bus.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "UpdateActivationEnvironment",
        variables,
    )
    .await
    .map(|_| ())
    .map_err(|error| format!("the session bus refused the activation environment: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signals() -> Signals {
        Signals {
            own_pid: 500,
            own_parent: 400,
            ..Signals::default()
        }
    }

    #[test]
    fn a_bus_whose_daemon_is_a_sibling_or_a_child_is_the_sessions() {
        for parent in [400, 500] {
            let signals = Signals {
                bus_daemon_parent: Some(parent),
                inherited_display: true,
                ..signals()
            };
            assert!(matches!(decide(&signals), Ownership::Owned(_)), "{signals:?}");
        }
    }

    #[test]
    fn a_daemon_adopted_by_init_says_nothing_about_who_started_it() {
        let signals = Signals {
            bus_daemon_parent: Some(1),
            own_parent: 1,
            ..signals()
        };
        assert!(matches!(decide(&signals), Ownership::Shared(_)));
    }

    #[test]
    fn a_gnoblin_login_owns_the_users_bus_and_another_desktops_does_not() {
        let login = Signals {
            session_type: Some("wayland".to_owned()),
            session_desktop: Some("gnoblin".to_owned()),
            bus_daemon_parent: Some(3),
            ..signals()
        };
        assert!(matches!(decide(&login), Ownership::Owned(_)));
        let gnome = Signals {
            session_desktop: Some("gnome".to_owned()),
            ..login.clone()
        };
        match decide(&gnome) {
            Ownership::Shared(why) => assert!(why.contains("XDG_SESSION_DESKTOP=gnome"), "{why}"),
            Ownership::Owned(why) => panic!("another desktop's bus was taken: {why}"),
        }
        let nested = Signals {
            inherited_display: true,
            ..login.clone()
        };
        assert!(matches!(decide(&nested), Ownership::Shared(_)));
        let tty = Signals {
            session_type: Some("tty".to_owned()),
            ..login
        };
        assert!(matches!(decide(&tty), Ownership::Shared(_)));
    }

    #[test]
    fn an_escaped_address_value_is_read_back() {
        assert_eq!(unescape("/tmp/dbus%2dA").as_deref(), Some("/tmp/dbus-A"));
        assert_eq!(unescape("/tmp/x%2"), None);
    }

    #[test]
    fn a_process_parent_is_read_from_proc() {
        assert_eq!(
            parent_of(std::process::id()),
            rustix::process::getppid().map(|pid| pid.as_raw_nonzero().get().unsigned_abs())
        );
    }
}
