//! The programs a process of the session starts for the user, and what each of them inherits.
//!
//! A program the desktop starts (the launcher's command, a plugin's `spawn` or `plugin`, a configured shortcut's command)
//! belongs to the session, not to the process that started it. The compositor is started with its host's environment (a
//! nested session's `WAYLAND_DISPLAY` names the parent compositor, and `DISPLAY` may name the host's X server) and with
//! descriptors only it may hold (the guardian's control socket and the report pipe). A program it starts gets neither:
//!
//! - **The display variables are the session's.** Once this process publishes the session's variables ([`publish`]: the
//!   compositor's ready report and, later, the X server's `DISPLAY`), a program gets each published value, and every
//!   [`SESSION_VARIABLES`] entry this process did not publish is removed rather than inherited. These are the variables
//!   the guardian forwards to the children it starts, so a program the compositor starts and one the guardian starts see
//!   the same session. A process that publishes nothing (a role the guardian started, which already has the session's
//!   environment) passes its own on.
//! - **No descriptor of this process's.** The variables that name an inherited descriptor ([`DESCRIPTOR_VARIABLES`]) are
//!   removed, and the descriptors themselves are close-on-exec from the moment this process adopts them (`inherit`), so a
//!   program holds its standard streams and nothing else.
//!
//! [`command`] is the one way a program is started for the user: the plugin host's process table builds its commands here.
//!
//! A program started for the user outlives nothing of the session: once this process says where ([`report_to`], the
//! compositor's guardian report), the plugin host reports each program it starts ([`started`]) and each that ends
//! ([`ended`]), and the guardian stops the ones still running with the session, before the compositor.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::process::Command;
use std::sync::{Mutex, PoisonError};

use gnoblin_proto::{privilege, report};

/// The variables the session's display server owns. The guardian forwards the same ones to every child it starts after the
/// compositor published them.
pub const SESSION_VARIABLES: [&str; 4] = ["WAYLAND_DISPLAY", "DISPLAY", "XAUTHORITY", "GNOBLIN_PRIVILEGED_DISPLAY"];

/// The variables that name a descriptor a parent handed to this process for its own use.
pub const DESCRIPTOR_VARIABLES: [&str; 4] = [
    report::READY_VARIABLE,
    privilege::CONTROL_VARIABLE,
    privilege::FD_VARIABLE,
    "WAYLAND_SOCKET",
];

/// What this process published, or [`None`] while it has published nothing.
static PUBLISHED: Mutex<Option<BTreeMap<String, String>>> = Mutex::new(None);

/// This process serves the session: a program it starts from now on gets `environment`, over anything published before,
/// and no [`SESSION_VARIABLES`] entry it did not publish.
pub fn publish(environment: &[(String, String)]) {
    let mut published = PUBLISHED.lock().unwrap_or_else(PoisonError::into_inner);
    let published = published.get_or_insert_with(BTreeMap::new);
    for (key, value) in environment {
        published.insert(key.clone(), value.clone());
    }
}

/// Withdraws a variable this process published (an X server that stopped takes its `DISPLAY` with it), and returns the
/// value it had.
pub fn withdraw(key: &str) -> Option<String> {
    PUBLISHED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
        .and_then(|published| published.remove(key))
}

/// Where a program's start and end are reported, or [`None`] while this process reports to nobody.
type Report = Box<dyn Fn(&str) + Send>;
static REPORT: Mutex<Option<Report>> = Mutex::new(None);

/// Reports every program started for the user from now on, and its end, as lines `write` sends to the guardian.
pub fn report_to(write: impl Fn(&str) + Send + 'static) {
    *REPORT.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(write));
}

/// A program started for the user, `program`, runs in process group `group` (its pid: it leads a group of its own).
pub fn started(group: u32, program: &str) {
    let Ok(group) = i32::try_from(group) else {
        return;
    };
    if let Some(write) = REPORT.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
        write(&report::process(group, program));
    }
}

/// The program of process group `group`, which [`started`] reported, has ended.
pub fn ended(group: u32) {
    let Ok(group) = i32::try_from(group) else {
        return;
    };
    if let Some(write) = REPORT.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
        write(&report::process_ended(group));
    }
}

/// A command that starts `program` for the user: this process's environment with the session's variables over it and the
/// descriptor variables removed. The caller adds its arguments, its own variables (which win) and its streams.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    let published = PUBLISHED.lock().unwrap_or_else(PoisonError::into_inner);
    apply(&mut command, published.as_ref());
    command
}

/// Gives `command` the session's variables `published`, or, when this process published none, its own; and removes the
/// descriptor variables either way.
fn apply(command: &mut Command, published: Option<&BTreeMap<String, String>>) {
    for variable in DESCRIPTOR_VARIABLES {
        command.env_remove(variable);
    }
    let Some(published) = published else {
        return;
    };
    for variable in SESSION_VARIABLES {
        if !published.contains_key(variable) {
            command.env_remove(variable);
        }
    }
    command.envs(published);
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ffi::OsStr;
    use std::process::Command;

    use super::apply;

    /// What `command` sets (`Some`) or removes (`None`) over the environment it inherits.
    fn changes(command: &Command) -> BTreeMap<String, Option<String>> {
        command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.map(|value| value.to_string_lossy().into_owned()),
                )
            })
            .collect()
    }

    #[test]
    fn a_process_that_published_nothing_passes_its_display_on_and_no_descriptor() {
        let mut command = Command::new("true");
        apply(&mut command, None);
        let changes = changes(&command);
        for variable in [
            "GNOBLIN_READY_FD",
            "GNOBLIN_IPC_CONTROL_FD",
            "GNOBLIN_IPC_FD",
            "WAYLAND_SOCKET",
        ] {
            assert_eq!(changes.get(variable), Some(&None), "{variable} is removed");
        }
        assert!(!changes.contains_key("WAYLAND_DISPLAY"), "{changes:?}");
        assert!(!changes.contains_key("DISPLAY"), "{changes:?}");
    }

    #[test]
    fn the_session_display_replaces_the_hosts_and_an_unpublished_one_is_removed() {
        // The failure this prevents: a compositor nested in a host session starts a terminal with the host's
        // `WAYLAND_DISPLAY`, so the terminal opens on the host, and with the host's `DISPLAY`, so X11 programs do too.
        let published = BTreeMap::from([
            ("WAYLAND_DISPLAY".to_owned(), "gnoblin-wayland.sock".to_owned()),
            (
                "GNOBLIN_IPC_SOCKET".to_owned(),
                "/run/user/1000/gnoblin/ipc.sock".to_owned(),
            ),
        ]);
        let mut command = Command::new("true");
        apply(&mut command, Some(&published));
        let changes = changes(&command);
        assert_eq!(
            changes.get("WAYLAND_DISPLAY"),
            Some(&Some("gnoblin-wayland.sock".to_owned()))
        );
        assert_eq!(
            changes.get("GNOBLIN_IPC_SOCKET"),
            Some(&Some("/run/user/1000/gnoblin/ipc.sock".to_owned()))
        );
        for variable in [
            "DISPLAY",
            "XAUTHORITY",
            "GNOBLIN_PRIVILEGED_DISPLAY",
            "GNOBLIN_IPC_CONTROL_FD",
        ] {
            assert_eq!(changes.get(variable), Some(&None), "{variable} is removed");
        }
        assert_eq!(command.get_program(), OsStr::new("true"));
    }
}
