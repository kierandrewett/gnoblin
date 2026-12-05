//! The portal process: one bus name, one privileged IPC connection, one service loop.
//!
//! The guardian starts this backend as a session child with a privileged connection, for the
//! `portal` role, and with its pid (`--guardian-pid`, [`gnoblin_proto::guardian`]), so the
//! backend ends with the guardian. The bus can also start it on demand, through the
//! `org.freedesktop.impl.portal.desktop.gnoblin` activation file, and then no privileged
//! connection and no pid are passed. This file is the
//! composition root that does the three things such a process must: own
//! `org.freedesktop.impl.portal.desktop.gnoblin`, serve the interfaces, and read the
//! privileged connection for as long as it lives.
//!
//! # The order, and why
//!
//! 1. **The IPC connection first, if there is one.** Every interface can need it, so the
//!    plugin is looked for before the name is taken. Without it the portal still starts:
//!    it serves what needs no prompt and refuses the rest (see the last section).
//! 2. **The objects, then the name.** A caller that resolves the name must find an object
//!    behind it; a name without an object is a method call that never answers.
//! 3. **The loop on its own thread, the bus loop on this one.** The IPC client is a
//!    blocking reader, and the bus connection has its own executor; one thread each keeps
//!    either from stalling the other.
//!
//! # What the connection is, in this build
//!
//! The guardian passes the connection as an inherited descriptor when it starts this
//! process; otherwise the socket at `$GNOBLIN_IPC_SOCKET` (or `$XDG_RUNTIME_DIR/gnoblin/ipc.sock`)
//! is used, which is what a developer session has.
//!
//! # A session with no plugin
//!
//! When neither is reachable, the process logs that once and runs with [`NoPlugin`]: every
//! consent offer is refused naming `portal.ui`, so no capture, input or shortcut can start,
//! and `Settings` still answers from its (empty) table. The bus is then the only thing this
//! process waits on: it exits when the session bus goes away.

use std::process::ExitCode;

use gnoblin_client::{Client, Reporter, UnixTransport, inherited_stream, socket_path};
use gnoblin_types::Version;
use xdg_desktop_portal_gnoblin::serve::{BUS_OWNED_ARGUMENT, CONSENT_LIFETIME, ServeOptions, serve};
use xdg_desktop_portal_gnoblin::{IpcHost, IpcLoop, picture};

gnoblin_log::logger!(log = "portal");

fn main() -> ExitCode {
    // The configuration is read before the log exists, so a problem with it is reported once
    // the log is installed. The defaults apply meanwhile.
    let (logging, problem) = match gnoblin_config::logging_from_environment() {
        Ok(logging) => (logging, None),
        Err(problem) => (gnoblin_config::Logging::default(), Some(problem)),
    };
    let options = log_options(&logging);
    let _log = gnoblin_log::init::init(gnoblin_log::ProcessRole::Portal, &options);
    if let Some(problem) = problem {
        log::warn!(area = "logging", "{problem}; the default logging is used");
    }
    // The guardian's portal ends with it, also when the guardian is killed outright. A portal the bus started is given
    // no pid and ties itself to nothing.
    let tied = gnoblin_proto::guardian::pid_in(std::env::args_os().skip(1))
        .and_then(|guardian| guardian.map_or(Ok(()), gnoblin_proto::guardian::tie));
    if let Err(reason) = tied {
        log::error!("the portal does not start: {reason}");
        return ExitCode::FAILURE;
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            log::error!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// The log settings the `logging` section asks for. An unset field keeps the default the log
/// uses with no configuration.
fn log_settings(logging: &gnoblin_config::Logging) -> gnoblin_log::init::LogSettings {
    let defaults = gnoblin_log::init::LogSettings::default();
    gnoblin_log::init::LogSettings {
        console: match logging.console {
            None | Some(gnoblin_config::LogConsole::Auto) => gnoblin_log::init::Console::Auto,
            Some(gnoblin_config::LogConsole::Pretty) => gnoblin_log::init::Console::Pretty,
            Some(gnoblin_config::LogConsole::Off) => gnoblin_log::init::Console::Off,
        },
        level: logging.level.clone().unwrap_or(defaults.level),
    }
}

/// The log options for this process: the environment over the `logging` section. When the
/// section keeps the log, the log file receives every record. A file that cannot open is a
/// problem the log reports once it is installed, and console logging still works.
fn log_options(logging: &gnoblin_config::Logging) -> gnoblin_log::init::LogOptions {
    let mut options = gnoblin_log::init::LogOptions::from_environment(&log_settings(logging));
    if logging.file.unwrap_or(true) {
        let opened = gnoblin_log::file::open_from_settings(logging.dir.as_deref(), logging.max_size_mb, |key| {
            std::env::var(key).ok()
        });
        match opened {
            Ok(sink) => options.sink = Some(gnoblin_log::record::SinkHandle::new(Box::new(sink))),
            Err(problem) => options.problems.push(problem),
        }
    }
    options
}

/// Connect if a plugin is reachable, then serve until the bus goes.
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let plugin = match ipc() {
        Ok(plugin) => Some(plugin),
        Err(error) => {
            log::warn!("no compositor IPC ({error}); capture, input and shortcuts will be refused");
            None
        }
    };

    // The Secret portal is served only when Gnoblin runs its built-in keyring. A configuration
    // that cannot be read keeps the default, which is on, and the problem is logged.
    let secret_served = match gnoblin_config::keyring_enabled_from_environment() {
        Ok(enabled) => enabled,
        Err(problem) => {
            log::warn!(area = "keyring", "{problem}; the built-in keyring stays on");
            true
        }
    };
    let options = ServeOptions {
        pictures: picture::pictures_dir(|name| std::env::var(name).ok()),
        secret_served,
        consent_lifetime: CONSENT_LIFETIME,
        // Only the guardian says the bus is the session's; a bus activation passes no argument.
        bus_owned: std::env::args().skip(1).any(|argument| argument == BUS_OWNED_ARGUMENT),
    };
    zbus::block_on(async move {
        let connection = zbus::Connection::session().await?;
        // The guardian starts the front and the autostart applications only after this report.
        let mut reporter = Reporter::new(|name| std::env::var(name).ok());
        serve(connection, plugin, options, &mut || reporter.ready(&[])).await
    })
}

/// The privileged connection and its IPC loop, or why there is none.
fn ipc() -> Result<(IpcHost, IpcLoop<UnixTransport>), Box<dyn std::error::Error>> {
    let transport = transport()?;
    let (major, minor, patch) = gnoblin_proto_version();
    let client = Client::connect(transport, Version::new(major, minor, patch))?;
    Ok(IpcHost::pair(client))
}

/// The privileged connection, as an inherited descriptor or the session's socket.
fn transport() -> Result<UnixTransport, Box<dyn std::error::Error>> {
    let environment = |name: &str| std::env::var(name).ok();
    if let Some(stream) = inherited_stream("GNOBLIN_IPC_FD", environment)? {
        return Ok(UnixTransport::from_stream(stream)?);
    }
    let path = socket_path(environment)?;
    Ok(UnixTransport::connect(std::path::Path::new(&path))?)
}

/// The IPC version this build advertises, from the schema both sides are built from.
fn gnoblin_proto_version() -> (u32, u32, u32) {
    gnoblin_proto::IPC_VERSION
}
